//! OLAP-CRED-1: the per-cell credential a cell presents to
//! `norn-olapd`, the tenant analytics engine.
//!
//! A credential names exactly one tenant (the cell's own database), an
//! expiry and the SHA-256 of the exact body its call sends
//! ([`body_digest`]), signed with Ed25519 by the host's signing key:
//!
//! ```text
//! nolap2.<kid>.<tenant>.<expires_ms>.<body digest, hex>.<signature, base64url>
//! ```
//!
//! The signature also covers the one operation the call performs, which
//! the engine reads from the request's path; it does not travel in the
//! credential. So a credential captured from one call cannot be presented
//! for another operation (a read's credential never authorizes a write) or
//! with another body. because the body's digest travels signed in the
//! credential, the engine verifies the whole credential from the request's
//! head ([`Keyring::verify_head`]) before it reads or allocates a single body
//! byte, then checks the body it reads against the digest it already
//! verified ([`Verified::body`]). What remains is replaying the same
//! request, byte for byte, within its life; the transport to the engine must
//! therefore be protected (TLS or a private network), as the deploy docs
//! require.
//!
//! The cell mints one for every engine call, for its own tenant only, with
//! [`CREDENTIAL_LIFETIME_MS`] to live. The engine holds only public keys
//! (a [`Keyring`]), so it cannot mint, and it serves a call only when the
//! credential verifies for that operation and body, has not expired, and
//! names the tenant the request reads or writes. Key rotation is an overlap: add the new public key to
//! the engine's keyring, move the host to the new signing key, and remove
//! the old public key once [`MAX_CREDENTIAL_LIFETIME_MS`] has passed.
//! There is no shared token and no fallback to one.

use std::collections::BTreeMap;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use norn_cell::analytics::TenantId;

/// The credential format's prefix.
const PREFIX: &str = "nolap2";
/// Domain separation for the signed bytes.
const DOMAIN: &[u8] = b"norn-olapd/credential/v2";
/// The length of a [`body_digest`]: lowercase hex SHA-256.
const DIGEST_HEX: usize = 64;
/// How long a minted credential lives, in milliseconds.
pub const CREDENTIAL_LIFETIME_MS: u64 = 120_000;
/// The longest remaining life the engine accepts, in milliseconds: the
/// minted lifetime plus room for clock skew between host and engine. A
/// credential claiming more is refused, so none outlives a key rotation's
/// overlap window.
pub const MAX_CREDENTIAL_LIFETIME_MS: u64 = 600_000;
/// The longest key id.
const MAX_KID_BYTES: usize = 64;
/// The most keys a keyring holds.
const MAX_KEYS: usize = 16;

/// Why a credential was refused. The engine answers every one of these the
/// same way; the variant is for its operator log only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    /// Not a credential of this format.
    Malformed,
    /// Signed by a key the keyring does not hold (never added, or rotated out).
    UnknownKey,
    /// The signature does not verify.
    BadSignature,
    /// Past its expiry.
    Expired,
    /// Claims to live longer than [`MAX_CREDENTIAL_LIFETIME_MS`].
    TooLong,
    /// Valid, but for another tenant than the request names.
    OtherTenant,
    /// Valid, but the request's body names no tenant.
    Unscoped,
    /// valid for the body digest it declares, but the body received
    /// has another digest.
    BodyMismatch,
}

impl Denied {
    /// A stable label for the operator log.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::UnknownKey => "unknown_key",
            Self::BadSignature => "bad_signature",
            Self::Expired => "expired",
            Self::TooLong => "too_long",
            Self::OtherTenant => "other_tenant",
            Self::Unscoped => "unscoped",
            Self::BodyMismatch => "body_mismatch",
        }
    }
}

fn valid_kid(kid: &str) -> bool {
    !kid.is_empty()
        && kid.len() <= MAX_KID_BYTES
        && kid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Split `<kid>:<base64url 32 bytes>`.
fn key_spec(spec: &str) -> Result<(String, [u8; 32]), String> {
    let (kid, key) = spec
        .trim()
        .split_once(':')
        .ok_or("a key is <kid>:<base64url of 32 bytes>")?;
    if !valid_kid(kid) {
        return Err(format!("a key id is 1 to {MAX_KID_BYTES} of [A-Za-z0-9_-]"));
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(key.trim())
        .map_err(|_e| "a key is base64url without padding".to_owned())?;
    let bytes: [u8; 32] = bytes
        .try_into()
        .map_err(|_e| "a key is exactly 32 bytes".to_owned())?;
    Ok((kid.to_owned(), bytes))
}

/// The digest a credential binds a call's body by: lowercase hex SHA-256
/// of the exact bytes sent.
#[must_use]
pub fn body_digest(body: &[u8]) -> String {
    crate::uploads::sha256_hex(body)
}

/// What a credential's signature covers. Every part is length-prefixed, so
/// no choice of operation or body digest can shift the boundaries.
fn signed_bytes(kid: &str, tenant: &str, expires_ms: u64, op: &str, digest: &str) -> Vec<u8> {
    let mut bytes = DOMAIN.to_vec();
    for part in [kid, tenant, &expires_ms.to_string(), op, digest] {
        let length = u64::try_from(part.len()).unwrap_or(u64::MAX);
        bytes.extend_from_slice(&length.to_be_bytes());
        bytes.extend_from_slice(part.as_bytes());
    }
    bytes
}

/// The host's signing key: what a cell mints its credentials with.
pub struct Issuer {
    kid: String,
    key: SigningKey,
}

impl std::fmt::Debug for Issuer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Issuer")
            .field("kid", &self.kid)
            .finish_non_exhaustive()
    }
}

impl Issuer {
    /// Read `<kid>:<base64url of the 32-byte Ed25519 seed>`
    /// (`NORN_OLAP_SIGNING_KEY`).
    ///
    /// # Errors
    /// A malformed key id or key.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let (kid, seed) = key_spec(spec)?;
        Ok(Self {
            kid,
            key: SigningKey::from_bytes(&seed),
        })
    }

    /// The keyring line that verifies this issuer's credentials:
    /// `<kid>:<base64url public key>`.
    #[must_use]
    pub fn public_spec(&self) -> String {
        format!(
            "{}:{}",
            self.kid,
            URL_SAFE_NO_PAD.encode(self.key.verifying_key().as_bytes())
        )
    }

    /// A credential for `tenant` alone, for the call `op` with exactly
    /// `body`, living [`CREDENTIAL_LIFETIME_MS`] from `now_ms`.
    #[must_use]
    pub fn mint(&self, tenant: &TenantId, op: &str, body: &[u8], now_ms: u64) -> String {
        self.mint_until(
            tenant,
            op,
            body,
            now_ms.saturating_add(CREDENTIAL_LIFETIME_MS),
        )
    }

    /// A credential for `tenant` alone, for the call `op` with exactly
    /// `body`, that expires at `expires_ms`.
    #[must_use]
    pub fn mint_until(&self, tenant: &TenantId, op: &str, body: &[u8], expires_ms: u64) -> String {
        let digest = body_digest(body);
        let signature = self.key.sign(&signed_bytes(
            &self.kid,
            tenant.as_str(),
            expires_ms,
            op,
            &digest,
        ));
        format!(
            "{PREFIX}.{}.{}.{expires_ms}.{digest}.{}",
            self.kid,
            tenant.as_str(),
            URL_SAFE_NO_PAD.encode(signature.to_bytes())
        )
    }
}

/// The public keys the engine accepts credentials from, by key id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keyring {
    keys: BTreeMap<String, VerifyingKey>,
}

impl Keyring {
    /// Read one `<kid>:<base64url public key>` per line; blank lines and
    /// lines starting with `#` are skipped. During a rotation the keyring
    /// holds both the outgoing and the incoming key.
    ///
    /// # Errors
    /// No key, too many keys, a repeated key id, or a malformed line.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut keys = BTreeMap::new();
        for (number, line) in (1_usize..).zip(text.lines()) {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (kid, bytes) = key_spec(line).map_err(|e| format!("line {number}: {e}"))?;
            let key = VerifyingKey::from_bytes(&bytes)
                .map_err(|_e| format!("line {number}: not an Ed25519 public key"))?;
            if keys.insert(kid.clone(), key).is_some() {
                return Err(format!("line {number}: key id {kid} is repeated"));
            }
        }
        if keys.is_empty() {
            return Err("the keyring holds no key".to_owned());
        }
        if keys.len() > MAX_KEYS {
            return Err(format!("the keyring holds more than {MAX_KEYS} keys"));
        }
        Ok(Self { keys })
    }

    /// the tenant `credential` was minted for, and the body digest
    /// it declares, when it verifies under a key of this keyring for the
    /// call `op` and is live at `now_ms`. This needs only the request's
    /// head: the declared digest is part of what was signed, so a forged,
    /// rotated-out, expired or other-operation credential is refused before
    /// any body is read. The body itself must then match ([`Verified::body`]).
    ///
    /// # Errors
    /// Why the credential is refused.
    pub fn verify_head(&self, credential: &str, op: &str, now_ms: u64) -> Result<Verified, Denied> {
        let claims = Claims::parse(credential)?;
        let key = self.keys.get(claims.kid).ok_or(Denied::UnknownKey)?;
        claims.live_at(now_ms)?;
        key.verify_strict(
            &signed_bytes(
                claims.kid,
                claims.tenant.as_str(),
                claims.expires_ms,
                op,
                claims.digest,
            ),
            &Signature::from_bytes(&claims.signature),
        )
        .map_err(|_e| Denied::BadSignature)?;
        Ok(Verified {
            tenant: claims.tenant,
            digest: claims.digest.to_owned(),
        })
    }

    /// The tenant `credential` was minted for, when it verifies under a key
    /// of this keyring for the call `op` whose body has the [`body_digest`]
    /// `digest`, and is live at `now_ms`: [`Keyring::verify_head`] and
    /// [`Verified::digest_is`]. A credential minted for another operation
    /// does not verify ([`Denied::BadSignature`]); one minted for another
    /// body is [`Denied::BodyMismatch`].
    ///
    /// # Errors
    /// Why the credential is refused.
    pub fn verify(
        &self,
        credential: &str,
        op: &str,
        digest: &str,
        now_ms: u64,
    ) -> Result<TenantId, Denied> {
        self.verify_head(credential, op, now_ms)?.digest_is(digest)
    }
}

/// a credential verified from a request's head: its tenant, and the
/// body digest its signature covers. It admits the call only once the body
/// received is shown to have that digest.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "a verified head admits nothing until its body matches"]
pub struct Verified {
    tenant: TenantId,
    digest: String,
}

impl Verified {
    /// The credential's tenant, when `body` is the exact body it was minted for.
    ///
    /// # Errors
    /// [`Denied::BodyMismatch`] for any other body.
    pub fn body(self, body: &[u8]) -> Result<TenantId, Denied> {
        let digest = body_digest(body);
        self.digest_is(&digest)
    }

    /// The credential's tenant, when `digest` is the body digest it was minted for.
    ///
    /// # Errors
    /// [`Denied::BodyMismatch`] for any other digest.
    pub fn digest_is(self, digest: &str) -> Result<TenantId, Denied> {
        if self.digest == digest {
            Ok(self.tenant)
        } else {
            Err(Denied::BodyMismatch)
        }
    }
}

/// The parts of a credential, parsed but not verified.
struct Claims<'a> {
    kid: &'a str,
    tenant: TenantId,
    expires_ms: u64,
    digest: &'a str,
    signature: [u8; 64],
}

impl<'a> Claims<'a> {
    fn parse(credential: &'a str) -> Result<Self, Denied> {
        let mut parts = credential.split('.');
        let (
            Some(PREFIX),
            Some(kid),
            Some(tenant),
            Some(expires),
            Some(digest),
            Some(signature),
            None,
        ) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        )
        else {
            return Err(Denied::Malformed);
        };
        if digest.len() != DIGEST_HEX
            || !digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Denied::Malformed);
        }
        let tenant = TenantId::try_from(tenant.to_owned()).map_err(|_e| Denied::Malformed)?;
        let expires_ms: u64 = expires.parse().map_err(|_e| Denied::Malformed)?;
        if expires_ms.to_string() != expires {
            return Err(Denied::Malformed);
        }
        let signature: [u8; 64] = URL_SAFE_NO_PAD
            .decode(signature)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or(Denied::Malformed)?;
        Ok(Self {
            kid,
            tenant,
            expires_ms,
            digest,
            signature,
        })
    }

    /// Live at `now_ms`, and claiming no longer a life than the engine accepts.
    fn live_at(&self, now_ms: u64) -> Result<(), Denied> {
        if self.expires_ms <= now_ms {
            return Err(Denied::Expired);
        }
        if self.expires_ms.saturating_sub(now_ms) > MAX_CREDENTIAL_LIFETIME_MS {
            return Err(Denied::TooLong);
        }
        Ok(())
    }
}
