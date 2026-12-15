//! HOST-PRINCIPAL: the trusted transport's identity seam.
//!
//! The Studio Worker signs, per request, a short-lived `EdDSA` JWT for the
//! session or API key it has verified. The host checks it against the
//! issuer's published JWKS (signature, `iss`, `aud`, `exp`, `nbf`) and maps
//! it to a Norn principal. The token says who the subject is, which
//! organization the request is scoped to and the subject's membership role
//! there; Norn roles come only from the declared, versioned [`RoleTable`](crate::principal::RoleTable), so an
//! undeclared role grants nothing. A service (API key) can never hold an
//! approving role. Every failure is the same indistinguishable denial, before
//! any data access; authorization itself stays with the kernel PDP.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use http::StatusCode;
use jwt_compact::{Algorithm, AlgorithmExt as _, AlgorithmSignature, UntrustedToken};
use norn_kernel::authz::ActorKind;
pub use norn_kernel::authz::AttrValue;
use serde::Deserialize;

use crate::{
    refusal::{Refusal, codes},
    scope::CellScope,
};

/// Dedicated role reserved for internal timer subjects, never assignable externally.
pub const TIMER_ROLE: &str = "norn.timer";
/// Prefix reserved for internal Norn service subjects.
pub const RESERVED_SERVICE_PREFIX: &str = "service:norn.";
/// Prefix reserved for internal timer idempotency keys.
pub(crate) const TIMER_KEY_PREFIX: &str = "norn.timer/";

/// Whether `subject` names a reserved internal Norn service principal.
#[must_use]
pub fn is_reserved_principal(subject: &str) -> bool {
    subject == "service:norn.timer" || subject.starts_with(RESERVED_SERVICE_PREFIX)
}

/// Seconds of clock skew tolerated on `exp`, `nbf` and `iat`.
pub const LEEWAY_SECONDS: u64 = 30;
/// Longest token lifetime the host admits, whatever the issuer says.
pub const MAX_LIFETIME_SECONDS: u64 = 300;
/// Maximum number of verified domain roles admitted in `norn.domainRoles`.
pub const MAX_DOMAIN_ROLES: usize = 64;
const MAX_DOMAIN_ROLE_LEN: usize = 128;
/// Maximum number of verified custom caller attributes admitted in `norn.attributes`.
pub const MAX_PRINCIPAL_ATTRIBUTES: usize = 32;
const MAX_ATTRIBUTE_KEY_LEN: usize = 64;
const MAX_ATTRIBUTE_STRING_LEN: usize = 256;
const MAX_ATTRIBUTE_SET_LEN: usize = 64;
const RESERVED_PRINCIPAL_ATTRIBUTES: &[&str] = &[
    "id",
    "scope",
    "represents",
    "acted_by",
    "roles",
    "org",
    "entitlement_roles",
    "entitlement_groups",
    "entitlement_kinds",
];
const RESERVED_HOST_ROLES: &[&str] = &[
    "owner",
    "admin",
    "member",
    "viewer",
    "cloud.viewer",
    "cloud.operator",
    "cloud.reconciler",
    "cloud.admin",
];

/// Declared mapping from an organization membership role to Norn roles.
pub struct RoleTable {
    /// Identity of this table; a change of mapping is a new version.
    pub version: &'static str,
    /// Membership role, Norn roles it confers, and whether a service may hold it.
    pub entries: &'static [(&'static str, &'static [&'static str], bool)],
}

/// The hosted Studio's roles (`studio.workspace.access`). API keys are viewers or members only.
pub const STUDIO_ROLES: RoleTable = RoleTable {
    version: "studio-roles/1",
    entries: &[
        ("owner", &["owner"], false),
        ("admin", &["admin"], false),
        ("member", &["member"], true),
        ("viewer", &["viewer"], true),
    ],
};

/// A verified Norn principal for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    /// `user:<id>` or `service:<api key id>`.
    pub subject_id: String,
    /// User or service.
    pub actor_kind: ActorKind,
    /// The organization the request is scoped to; always the cell's.
    pub org_id: String,
    /// Norn roles from the declared table, followed by verified non-escalating domain roles.
    pub roles: Vec<String>,
    /// `password`, `magic_link`, `oauth` or `api_key`.
    pub auth_method: String,
    /// The table version the roles came from.
    pub role_table: &'static str,
    /// AUTH-INDEPENDENT-PERSON: the accountable person the issuer
    /// names for a user (`norn.accountablePerson`); `None` when it names none.
    pub accountable_person: Option<String>,
    /// Verified custom caller attributes from `norn.attributes` (e.g. `branch_code`, `party_id`).
    pub attributes: BTreeMap<String, AttrValue>,
}

/// Whether `name` is a valid, non-reserved custom caller attribute identifier.
#[must_use]
pub fn is_valid_principal_attribute_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    bytes.len() <= MAX_ATTRIBUTE_KEY_LEN
        && (first.is_ascii_alphabetic() || first == b'_')
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        && !RESERVED_PRINCIPAL_ATTRIBUTES.contains(&name)
}

/// Whether a verified custom caller attribute value is within bounds.
#[must_use]
pub fn is_valid_principal_attribute_value(value: &AttrValue) -> bool {
    let valid_str = |text: &str| {
        text.len() <= MAX_ATTRIBUTE_STRING_LEN && !text.bytes().any(|b| b.is_ascii_control())
    };
    match value {
        AttrValue::Bool(_) | AttrValue::Long(_) => true,
        AttrValue::String(text) => valid_str(text),
        AttrValue::Set(items) => {
            items.len() <= MAX_ATTRIBUTE_SET_LEN
                && items
                    .iter()
                    .all(|item| matches!(item, AttrValue::String(s) if valid_str(s)))
        }
        AttrValue::Entity(_) | AttrValue::Record(_) => false,
    }
}

/// Where tokens come from and which keys may sign them.
#[derive(Clone)]
pub struct TokenVerifier {
    issuer: String,
    audience: String,
    keys: BTreeMap<String, VerifyingKey>,
    roles: &'static RoleTable,
}

/// Strict RFC 8032 Ed25519 `jwt-compact` algorithm pinned to `"EdDSA"`.
struct EdDsaStrict;

/// 64-byte Ed25519 signature wrapper implementing [`AlgorithmSignature`].
struct Ed25519Signature(Signature);

impl AlgorithmSignature for Ed25519Signature {
    const LENGTH: Option<NonZeroUsize> = NonZeroUsize::new(64);

    fn try_from_slice(slice: &[u8]) -> anyhow::Result<Self> {
        Signature::from_slice(slice)
            .map(Self)
            .map_err(|error| anyhow::anyhow!("invalid Ed25519 signature: {error}"))
    }

    fn as_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(self.0.to_bytes().to_vec())
    }
}

impl Algorithm for EdDsaStrict {
    type SigningKey = SigningKey;
    type VerifyingKey = VerifyingKey;
    type Signature = Ed25519Signature;

    fn name(&self) -> Cow<'static, str> {
        Cow::Borrowed("EdDSA")
    }

    fn sign(&self, signing_key: &Self::SigningKey, message: &[u8]) -> Self::Signature {
        Ed25519Signature(signing_key.sign(message))
    }

    fn verify_signature(
        &self,
        signature: &Self::Signature,
        verifying_key: &Self::VerifyingKey,
        message: &[u8],
    ) -> bool {
        verifying_key.verify_strict(message, &signature.0).is_ok()
    }
}

/// Extract the unverified `kid` header from a compact JWT without trusting it.
#[must_use]
pub fn unverified_token_kid(token: &str) -> Option<String> {
    UntrustedToken::new(token).ok()?.header().key_id.clone()
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
struct CustomClaims {
    iss: String,
    aud: Audience,
    sub: String,
    norn: NornClaims,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ClaimAttribute {
    Bool(bool),
    Long(i64),
    String(String),
    StringSet(Vec<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NornClaims {
    kind: String,
    org: String,
    role: String,
    amr: String,
    #[serde(default, rename = "accountablePerson")]
    accountable_person: Option<String>,
    #[serde(default, rename = "domainRoles")]
    domain_roles: Vec<String>,
    #[serde(default)]
    attributes: BTreeMap<String, ClaimAttribute>,
}

#[derive(Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}

#[derive(Deserialize)]
struct Jwk {
    kty: String,
    crv: Option<String>,
    x: Option<String>,
    kid: Option<String>,
}

fn denied() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        codes::AUTHZ_DENIED,
        "the request is not authorized",
        "the request carries no valid identity for this cell",
    )
}

fn claims_fresh(exp: u64, iat: u64, nbf: Option<u64>, now: u64) -> bool {
    let late = now.saturating_add(LEEWAY_SECONDS);
    exp.saturating_add(LEEWAY_SECONDS) > now
        && iat <= late
        && nbf.is_none_or(|nbf| nbf <= late)
        && exp.saturating_sub(iat) <= MAX_LIFETIME_SECONDS
}

fn claim_attributes(
    claims: &BTreeMap<String, ClaimAttribute>,
) -> Option<BTreeMap<String, AttrValue>> {
    let mut attributes = BTreeMap::new();
    for (key, raw_value) in claims {
        if !is_valid_principal_attribute_name(key) {
            return None;
        }
        let value = match raw_value {
            ClaimAttribute::Bool(flag) => AttrValue::Bool(*flag),
            ClaimAttribute::Long(num) => AttrValue::Long(*num),
            ClaimAttribute::String(text) => AttrValue::String(text.clone()),
            ClaimAttribute::StringSet(items) => {
                AttrValue::Set(items.iter().cloned().map(AttrValue::String).collect())
            }
        };
        if !is_valid_principal_attribute_value(&value) {
            return None;
        }
        attributes.insert(key.clone(), value);
    }
    Some(attributes)
}

impl TokenVerifier {
    /// Admit the issuer's JWKS document; only Ed25519 keys with a `kid` are kept.
    ///
    /// # Errors
    /// A document that is not a JWKS, or one with no usable key, refuses.
    pub fn from_jwks(
        issuer: &str,
        audience: &str,
        jwks_json: &str,
        roles: &'static RoleTable,
    ) -> Result<Self, Refusal> {
        let jwks: Jwks = serde_json::from_str(jwks_json).map_err(Refusal::host)?;
        let keys: BTreeMap<_, _> = jwks
            .keys
            .into_iter()
            .filter(|key| key.kty == "OKP" && key.crv.as_deref() == Some("Ed25519"))
            .filter_map(|key| {
                let bytes: [u8; 32] = URL_SAFE_NO_PAD.decode(key.x?).ok()?.try_into().ok()?;
                Some((key.kid?, VerifyingKey::from_bytes(&bytes).ok()?))
            })
            .collect();
        if keys.is_empty() {
            return Err(Refusal::host("the issuer publishes no Ed25519 signing key"));
        }
        Ok(Self {
            issuer: issuer.into(),
            audience: audience.into(),
            keys,
            roles,
        })
    }

    /// Verify one bearer token for this cell at `now` (Unix seconds).
    ///
    /// # Errors
    /// Any malformed, forged, expired, foreign-scope or undeclared-role token
    /// returns the same `authz.denied` refusal.
    pub fn principal(&self, token: &str, cell: &CellScope, now: u64) -> Result<Principal, Refusal> {
        self.verify(token, cell, now).ok_or_else(denied)
    }

    fn verify(&self, token: &str, cell: &CellScope, now: u64) -> Option<Principal> {
        let untrusted = UntrustedToken::new(token).ok()?;
        let kid = untrusted.header().key_id.as_deref()?;
        let key = self.keys.get(kid)?;
        let verified = EdDsaStrict
            .validator::<CustomClaims>(key)
            .validate(&untrusted)
            .ok()?;
        let claims = verified.claims();
        let exp = u64::try_from(claims.expiration?.timestamp()).ok()?;
        let iat = u64::try_from(claims.issued_at?.timestamp()).ok()?;
        let nbf = match claims.not_before {
            Some(ts) => Some(u64::try_from(ts.timestamp()).ok()?),
            None => None,
        };
        let custom = &claims.custom;
        let audience_ok = match &custom.aud {
            Audience::One(aud) => *aud == self.audience,
            Audience::Many(auds) => auds.contains(&self.audience),
        };
        let fresh = claims_fresh(exp, iat, nbf, now);
        if custom.iss != self.issuer || !audience_ok || !fresh || custom.sub.trim().is_empty() {
            return None;
        }
        let norn = &custom.norn;
        if norn.org != cell.org_id {
            return None;
        }
        let (actor_kind, prefix) = match norn.kind.as_str() {
            "user" => (ActorKind::User, "user"),
            "service" => (ActorKind::Service, "service"),
            _ => return None,
        };
        let methods: &[&str] = if actor_kind == ActorKind::Service {
            &["api_key"]
        } else {
            &["password", "magic_link", "oauth"]
        };
        if !methods.contains(&norn.amr.as_str()) {
            return None;
        }
        let (_, base_roles, service_may_hold) = self
            .roles
            .entries
            .iter()
            .find(|(role, _, _)| *role == norn.role)?;
        if actor_kind == ActorKind::Service
            && (!service_may_hold || !norn.domain_roles.is_empty() || !norn.attributes.is_empty())
        {
            return None;
        }
        if norn.domain_roles.len() > MAX_DOMAIN_ROLES
            || norn.attributes.len() > MAX_PRINCIPAL_ATTRIBUTES
        {
            return None;
        }
        let roles = self.principal_roles(base_roles, &norn.domain_roles)?;
        let attributes = claim_attributes(&norn.attributes)?;
        let subject_id = format!("{prefix}:{}", custom.sub);
        if is_reserved_principal(&subject_id) {
            return None;
        }
        let accountable_person = match norn.accountable_person.as_deref() {
            Some(_) if actor_kind == ActorKind::Service => return None,
            Some(person) => {
                Some(norn_kernel::validate_accountable_person(Some(person))?.to_owned())
            }
            None => None,
        };
        Some(Principal {
            subject_id,
            actor_kind,
            org_id: norn.org.clone(),
            roles,
            auth_method: norn.amr.clone(),
            role_table: self.roles.version,
            accountable_person,
            attributes,
        })
    }

    fn principal_roles(&self, base_roles: &[&str], domain_roles: &[String]) -> Option<Vec<String>> {
        let mut roles: Vec<String> = base_roles.iter().map(|role| (*role).to_owned()).collect();
        for domain_role in domain_roles {
            if !self.valid_domain_role(domain_role) {
                return None;
            }
            if !roles.contains(domain_role) {
                roles.push(domain_role.clone());
            }
        }
        Some(roles)
    }

    fn valid_domain_role(&self, role: &str) -> bool {
        let bytes = role.as_bytes();
        let Some(&first) = bytes.first() else {
            return false;
        };
        bytes.len() <= MAX_DOMAIN_ROLE_LEN
            && first.is_ascii_alphanumeric()
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
            && !RESERVED_HOST_ROLES.contains(&role)
            && role != TIMER_ROLE
            && !role.starts_with("norn.")
            && !self
                .roles
                .entries
                .iter()
                .any(|(key, mapped, _)| *key == role || mapped.contains(&role))
    }
}

#[cfg(test)]
#[path = "principal_tests.rs"]
mod tests;
