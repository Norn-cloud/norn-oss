//! Signed short-lived session capabilities minted by `CellActor` and verified by `SessionActor`.
//!
//! Format: `nses1.<base64url(canonical_json(claims))>.<base64url(hmac_sha256)>`.
//!
//! HMAC-SHA256 is computed directly over `sha2::Sha256` with domain separation
//! (`norn-session/capability/v1`) and constant-time digest comparison so zero extra crypto
//! crates are needed in `norn-cell-rivet`'s locked dependency graph.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::frame::{SessionAddress, SessionKind};

/// Wire prefix for signed session capabilities.
pub const CAPABILITY_PREFIX: &str = "nses1";
/// Default lifetime of a newly minted session capability (5 minutes).
pub const DEFAULT_CAPABILITY_LIFETIME_MS: u64 = 300_000;
/// Maximum accepted lifetime of a session capability (15 minutes).
pub const MAX_CAPABILITY_LIFETIME_MS: u64 = 900_000;
/// Minimum required byte length for `NORN_SESSION_KEY`.
pub const MIN_SESSION_KEY_BYTES: usize = 32;
/// Maximum markings carried in a single capability's clearance list.
pub const MAX_MARKING_CLEARANCE: usize = 64;

const CAPABILITY_DOMAIN: &[u8] = b"norn-session/capability/v1\n";
const CONTROL_DOMAIN: &[u8] = b"norn-session/control/v1\n";

/// Access mode granted to a peer on a [`SessionActor`](super::SessionActor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    /// Read-only sync and presence observation; writes and checkpoints refused.
    Read,
    /// Full collaborative edits, ephemeral presence, and semantic checkpoints.
    Write,
    /// Administrative session control (lock, revoke, connector management).
    Admin,
}

impl SessionMode {
    /// Parse a wire mode string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }

    /// Canonical wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Admin => "admin",
        }
    }

    /// Whether this mode permits mutating ops and checkpoints.
    #[must_use]
    pub const fn can_write(self) -> bool {
        matches!(self, Self::Write | Self::Admin)
    }

    /// Whether this mode permits administrative session control.
    #[must_use]
    pub const fn is_admin(self) -> bool {
        matches!(self, Self::Admin)
    }
}

/// Signed capability claims binding a principal to one exact `SessionActor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCapability {
    /// Organization identifier.
    pub org_id: String,
    /// Environment identifier.
    pub environment_id: String,
    /// Authenticated principal subject identifier.
    pub principal: String,
    /// Session plane kind (`crdt`, `presence`, `connector`, `stream`).
    pub kind: SessionKind,
    /// Resource key within the tenant scope.
    pub resource: String,
    /// Granted access mode (`read`, `write`, `admin`).
    pub mode: SessionMode,
    /// Sorted list of IFC marking identifiers this principal is cleared to view/sync.
    #[serde(default)]
    pub marking_clearance: Vec<String>,
    /// Expiration timestamp in Unix milliseconds.
    pub exp_ms: u64,
    /// Unique capability identifier (for auditing/revocation correlation).
    pub jti: String,
}

impl SessionCapability {
    /// Canonical [`SessionAddress`] this capability authorizes.
    ///
    /// # Errors
    /// Returns an error if any address segment is malformed.
    pub fn address(&self) -> Result<SessionAddress, String> {
        SessionAddress::new(
            self.kind,
            self.org_id.clone(),
            self.environment_id.clone(),
            self.resource.clone(),
        )
    }
}

/// Reason a session capability or signed control envelope was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityDenied {
    /// Token format or base64/JSON payload is invalid.
    Malformed,
    /// HMAC signature failed constant-time verification.
    BadSignature,
    /// Capability expired at or before `now_ms`.
    Expired,
    /// Capability claims a lifetime exceeding [`MAX_CAPABILITY_LIFETIME_MS`].
    TooLong,
    /// Capability does not match the target [`SessionAddress`].
    WrongSession,
    /// Capability principal has been actively revoked.
    Revoked,
    /// Host session signing key is not configured (fail closed).
    KeyUnavailable,
}

impl CapabilityDenied {
    /// Stable machine refusal code.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Malformed => "session.capability_malformed",
            Self::BadSignature => "session.capability_bad_signature",
            Self::Expired => "session.capability_expired",
            Self::TooLong => "session.capability_lifetime_exceeded",
            Self::WrongSession => "session.capability_wrong_session",
            Self::Revoked => "session.revoked",
            Self::KeyUnavailable => "session.key_unavailable",
        }
    }

    /// Concise human-readable reason.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Malformed => "malformed session capability",
            Self::BadSignature => "session capability signature invalid",
            Self::Expired => "session capability expired",
            Self::TooLong => "session capability lifetime exceeds maximum",
            Self::WrongSession => "session capability does not match this session",
            Self::Revoked => "principal access to this session was revoked",
            Self::KeyUnavailable => "session capability signing key is not configured",
        }
    }
}

/// Host signer/verifier for `SessionCapability` tokens and `CellActor → SessionActor` control calls.
#[derive(Clone)]
pub struct SessionSigner {
    key: [u8; 32],
}

impl std::fmt::Debug for SessionSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionSigner").finish_non_exhaustive()
    }
}

impl SessionSigner {
    /// Construct a signer from raw key material (at least [`MIN_SESSION_KEY_BYTES`] bytes).
    ///
    /// # Errors
    /// Returns [`CapabilityDenied::KeyUnavailable`] when `secret` is shorter than 32 bytes.
    pub fn from_secret(secret: &str) -> Result<Self, CapabilityDenied> {
        if secret.len() < MIN_SESSION_KEY_BYTES {
            return Err(CapabilityDenied::KeyUnavailable);
        }
        let mut hasher = Sha256::new();
        hasher.update(b"norn-session/master-key/v1\n");
        hasher.update(secret.as_bytes());
        let derived: [u8; 32] = hasher.finalize().into();
        Ok(Self { key: derived })
    }

    /// Resolve a signer from [`crate::config::HostConfig`], failing closed in production
    /// when `NORN_SESSION_KEY` (and fallback `NORN_LINEAGE_KEY`) are absent.
    ///
    /// # Errors
    /// Returns [`CapabilityDenied::KeyUnavailable`] when no valid key is configured.
    pub fn from_config(config: &crate::config::HostConfig) -> Result<Self, CapabilityDenied> {
        if let Some(secret) = config.storage_secrets.session_key.as_deref() {
            return Self::from_secret(secret);
        }
        if let Some(secret) = config.storage_secrets.lineage_key.as_deref() {
            return Self::from_secret(secret);
        }
        if norn_cell_do::fixtures_enabled()
            && config.profile == crate::config::HostProfile::Standard
        {
            return Self::from_secret("norn-local-fixtures-session-key-do-not-use-in-prod");
        }
        Err(CapabilityDenied::KeyUnavailable)
    }

    /// Sign `claims` into a compact `nses1.<payload>.<mac>` token.
    ///
    /// # Errors
    /// Returns an error if claims fail validation or serialization.
    pub fn mint(
        &self,
        mut claims: SessionCapability,
        now_ms: u64,
    ) -> Result<String, CapabilityDenied> {
        if claims.principal.is_empty()
            || claims.jti.is_empty()
            || claims.marking_clearance.len() > MAX_MARKING_CLEARANCE
            || claims.address().is_err()
        {
            return Err(CapabilityDenied::Malformed);
        }
        if claims.exp_ms <= now_ms {
            return Err(CapabilityDenied::Expired);
        }
        if claims.exp_ms.saturating_sub(now_ms) > MAX_CAPABILITY_LIFETIME_MS {
            return Err(CapabilityDenied::TooLong);
        }
        claims.marking_clearance.sort();
        claims.marking_clearance.dedup();
        let json = serde_json::to_string(&claims).map_err(|_err| CapabilityDenied::Malformed)?;
        let payload = URL_SAFE_NO_PAD.encode(json.as_bytes());
        let mac = hmac_sha256(&self.key, CAPABILITY_DOMAIN, payload.as_bytes());
        let sig = URL_SAFE_NO_PAD.encode(mac);
        Ok(format!("{CAPABILITY_PREFIX}.{payload}.{sig}"))
    }

    /// Verify `token` for `expected` session address at `now_ms`.
    ///
    /// # Errors
    /// Returns a specific [`CapabilityDenied`] reason on any verification failure.
    pub fn verify(
        &self,
        token: &str,
        expected: &SessionAddress,
        now_ms: u64,
    ) -> Result<SessionCapability, CapabilityDenied> {
        let mut parts = token.split('.');
        let (Some(CAPABILITY_PREFIX), Some(payload), Some(sig), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(CapabilityDenied::Malformed);
        };
        let decoded_sig = URL_SAFE_NO_PAD
            .decode(sig)
            .map_err(|_err| CapabilityDenied::Malformed)?;
        let expected_mac = hmac_sha256(&self.key, CAPABILITY_DOMAIN, payload.as_bytes());
        if !constant_time_eq(&decoded_sig, &expected_mac) {
            return Err(CapabilityDenied::BadSignature);
        }
        let payload_bytes = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_err| CapabilityDenied::Malformed)?;
        let claims: SessionCapability =
            serde_json::from_slice(&payload_bytes).map_err(|_err| CapabilityDenied::Malformed)?;
        if claims.exp_ms <= now_ms {
            return Err(CapabilityDenied::Expired);
        }
        if claims.exp_ms.saturating_sub(now_ms) > MAX_CAPABILITY_LIFETIME_MS {
            return Err(CapabilityDenied::TooLong);
        }
        let address = claims
            .address()
            .map_err(|_err| CapabilityDenied::Malformed)?;
        if address != *expected {
            return Err(CapabilityDenied::WrongSession);
        }
        Ok(claims)
    }

    /// Sign a `CellActor → SessionActor` control body bound to `actor_key` and `timestamp_ms`.
    #[must_use]
    pub fn sign_control(&self, actor_key: &str, timestamp_ms: u64, body: &[u8]) -> String {
        let mut msg = Vec::with_capacity(
            actor_key
                .len()
                .saturating_add(body.len())
                .saturating_add(24),
        );
        msg.extend_from_slice(actor_key.as_bytes());
        msg.push(b'\n');
        msg.extend_from_slice(&timestamp_ms.to_be_bytes());
        msg.push(b'\n');
        msg.extend_from_slice(body);
        let mac = hmac_sha256(&self.key, CONTROL_DOMAIN, &msg);
        format!("{timestamp_ms}.{}", URL_SAFE_NO_PAD.encode(mac))
    }

    /// Verify a `CellActor → SessionActor` signed control header within a 120-second replay window.
    ///
    /// # Errors
    /// Returns [`CapabilityDenied`] when missing, expired, or invalid.
    pub fn verify_control(
        &self,
        header: &str,
        actor_key: &str,
        body: &[u8],
        now_ms: u64,
    ) -> Result<(), CapabilityDenied> {
        const WINDOW_MS: u64 = 120_000;
        let (ts_raw, sig_raw) = header.split_once('.').ok_or(CapabilityDenied::Malformed)?;
        let ts: u64 = ts_raw.parse().map_err(|_err| CapabilityDenied::Malformed)?;
        let skew = now_ms.abs_diff(ts);
        if skew > WINDOW_MS {
            return Err(CapabilityDenied::Expired);
        }
        let provided = URL_SAFE_NO_PAD
            .decode(sig_raw)
            .map_err(|_err| CapabilityDenied::Malformed)?;
        let mut msg = Vec::with_capacity(
            actor_key
                .len()
                .saturating_add(body.len())
                .saturating_add(24),
        );
        msg.extend_from_slice(actor_key.as_bytes());
        msg.push(b'\n');
        msg.extend_from_slice(&ts.to_be_bytes());
        msg.push(b'\n');
        msg.extend_from_slice(body);
        let expected = hmac_sha256(&self.key, CONTROL_DOMAIN, &msg);
        if !constant_time_eq(&provided, &expected) {
            return Err(CapabilityDenied::BadSignature);
        }
        Ok(())
    }
}

fn hmac_sha256(key: &[u8; 32], domain: &[u8], data: &[u8]) -> [u8; 32] {
    let mut ipad = [0x36_u8; 64];
    let mut opad = [0x5c_u8; 64];
    for (index, &byte) in key.iter().enumerate() {
        if let Some(slot) = ipad.get_mut(index) {
            *slot ^= byte;
        }
        if let Some(slot) = opad.get_mut(index) {
            *slot ^= byte;
        }
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(domain);
    inner.update(data);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    outer.finalize().into()
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}
