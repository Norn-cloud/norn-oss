use std::borrow::Cow;
use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use http::StatusCode;
use jwt_compact::{Algorithm, AlgorithmExt as _, AlgorithmSignature, UntrustedToken};
use norn_kernel::authz::ActorKind;
pub use norn_kernel::authz::AttrValue;
use p256::ecdsa::{Signature as P256Signature, signature::Verifier as _};
use rsa::pkcs1v15::{
    Signature as RsaSignature, SigningKey as RsaSigningKey, VerifyingKey as RsaVerifyingKey,
};
use rsa::signature::SignatureEncoding as _;
use serde::Deserialize;

use crate::{
    guest::{GuestBinding, Session},
    refusal::{Refusal, codes},
    scope::{CellScope, ScopeQuery},
};

pub const TIMER_ROLE: &str = "norn.timer";
pub const RESERVED_SERVICE_PREFIX: &str = "service:norn.";
pub(crate) const TIMER_KEY_PREFIX: &str = "norn.timer/";

#[must_use]
pub fn is_reserved_principal(subject: &str) -> bool {
    subject == "service:norn.timer" || subject.starts_with(RESERVED_SERVICE_PREFIX)
}

pub const LEEWAY_SECONDS: u64 = 30;
pub const MAX_LIFETIME_SECONDS: u64 = 300;
pub const MAX_DOMAIN_ROLES: usize = 64;
const MAX_DOMAIN_ROLE_LEN: usize = 128;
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
    "verified_subject",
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

pub struct RoleTable {
    pub version: &'static str,
    pub entries: &'static [(&'static str, &'static [&'static str], bool)],
}

pub const STUDIO_ROLES: RoleTable = RoleTable {
    version: "studio-roles/1",
    entries: &[
        ("owner", &["owner"], false),
        ("admin", &["admin"], false),
        ("member", &["member"], true),
        ("viewer", &["viewer"], true),
    ],
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    pub subject_id: String,
    pub actor_kind: ActorKind,
    pub org_id: String,
    pub environment_id: Option<String>,
    pub roles: Vec<String>,
    pub auth_method: String,
    pub role_table: &'static str,
    pub accountable_person: Option<String>,
    pub responsible_person: Option<String>,
    pub attributes: BTreeMap<String, AttrValue>,
}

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

const RSA_MIN_MODULUS_BITS: usize = 2048;
const RSA_MAX_MODULUS_BITS: usize = 8192;

#[derive(Clone)]
pub enum VerifyingKeyKind {
    Ed25519(VerifyingKey),
    Es256(p256::ecdsa::VerifyingKey),
    Rs256(Box<RsaVerifyingKey<rsa::sha2::Sha256>>),
}

impl VerifyingKeyKind {
    #[must_use]
    pub const fn expected_alg(&self) -> &'static str {
        match self {
            Self::Ed25519(_) => "EdDSA",
            Self::Es256(_) => "ES256",
            Self::Rs256(_) => "RS256",
        }
    }
}

#[derive(Clone)]
pub struct TokenVerifier {
    issuer: Box<str>,
    audience: Box<str>,
    keys: BTreeMap<String, VerifyingKeyKind>,
    roles: &'static RoleTable,
    require_env: bool,
}

struct EdDsaStrict;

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

struct Es256Alg;

struct Es256Signature(P256Signature);

impl AlgorithmSignature for Es256Signature {
    const LENGTH: Option<NonZeroUsize> = NonZeroUsize::new(64);

    fn try_from_slice(slice: &[u8]) -> anyhow::Result<Self> {
        P256Signature::from_slice(slice)
            .map(Self)
            .map_err(|error| anyhow::anyhow!("invalid ES256 signature: {error}"))
    }

    fn as_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(self.0.to_bytes().to_vec())
    }
}

impl Algorithm for Es256Alg {
    type SigningKey = p256::ecdsa::SigningKey;
    type VerifyingKey = p256::ecdsa::VerifyingKey;
    type Signature = Es256Signature;

    fn name(&self) -> Cow<'static, str> {
        Cow::Borrowed("ES256")
    }

    fn sign(&self, signing_key: &Self::SigningKey, message: &[u8]) -> Self::Signature {
        Es256Signature(signing_key.sign(message))
    }

    fn verify_signature(
        &self,
        signature: &Self::Signature,
        verifying_key: &Self::VerifyingKey,
        message: &[u8],
    ) -> bool {
        verifying_key.verify(message, &signature.0).is_ok()
    }
}

struct Rs256Alg;

struct Rs256Signature(RsaSignature);

impl AlgorithmSignature for Rs256Signature {
    fn try_from_slice(slice: &[u8]) -> anyhow::Result<Self> {
        RsaSignature::try_from(slice)
            .map(Self)
            .map_err(|error| anyhow::anyhow!("invalid RS256 signature: {error}"))
    }

    fn as_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(self.0.to_vec())
    }
}

impl Algorithm for Rs256Alg {
    type SigningKey = RsaSigningKey<rsa::sha2::Sha256>;
    type VerifyingKey = RsaVerifyingKey<rsa::sha2::Sha256>;
    type Signature = Rs256Signature;

    fn name(&self) -> Cow<'static, str> {
        Cow::Borrowed("RS256")
    }

    fn sign(&self, signing_key: &Self::SigningKey, message: &[u8]) -> Self::Signature {
        Rs256Signature(signing_key.sign(message))
    }

    fn verify_signature(
        &self,
        signature: &Self::Signature,
        verifying_key: &Self::VerifyingKey,
        message: &[u8],
    ) -> bool {
        verifying_key.verify(message, &signature.0).is_ok()
    }
}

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
    #[serde(default)]
    env: Option<String>,
    role: String,
    amr: String,
    #[serde(default, rename = "accountablePerson")]
    accountable_person: Option<String>,
    #[serde(default, rename = "responsiblePerson")]
    responsible_person: Option<String>,
    #[serde(default, rename = "domainRoles")]
    domain_roles: Vec<String>,
    #[serde(default)]
    attributes: BTreeMap<String, ClaimAttribute>,
    #[serde(default, deserialize_with = "present_guest")]
    guest: Option<GuestBinding>,
}

fn present_guest<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<GuestBinding>, D::Error> {
    GuestBinding::deserialize(input).map(Some)
}

struct SignedIdentity {
    custom: CustomClaims,
    issued_at: u64,
    expires_at: u64,
    not_before: Option<u64>,
}

pub(crate) struct GuestCredential {
    signed: SignedIdentity,
    customer: Option<Principal>,
}

impl GuestCredential {
    pub(crate) fn binding(&self) -> Option<&GuestBinding> {
        self.signed.custom.norn.guest.as_ref()
    }

    pub(crate) fn customer(&self) -> Option<&Principal> {
        self.customer.as_ref()
    }

    pub(crate) fn subject(&self) -> &str {
        &self.signed.custom.sub
    }

    pub(crate) fn issuer(&self) -> &str {
        &self.signed.custom.iss
    }

    pub(crate) fn issued_at(&self) -> u64 {
        self.signed.issued_at
    }

    pub(crate) fn expires_at(&self) -> u64 {
        self.signed.expires_at
    }

    pub(crate) fn session<'a>(
        &'a self,
        scope: &'a CellScope,
        query: &'a ScopeQuery,
        now: u64,
    ) -> Session<'a> {
        let norn = &self.signed.custom.norn;
        Session {
            org: &scope.org_id,
            environment: &scope.environment_id,
            signed_org: &norn.org,
            signed_environment: norn.env.as_deref(),
            requested_org: query.org_id.as_deref(),
            requested_environment: query.environment_id.as_deref(),
            role: &norn.role,
            guest: self.binding().map(GuestBinding::version),
            accountable: norn.accountable_person.as_deref(),
            issued_at: self.issued_at(),
            now,
            expires_at: self.expires_at(),
        }
    }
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
    y: Option<String>,
    n: Option<String>,
    e: Option<String>,
    alg: Option<String>,
    #[serde(rename = "use")]
    key_use: Option<String>,
    kid: Option<String>,
}

fn parse_jwk(key: Jwk) -> Option<(String, VerifyingKeyKind)> {
    if key.key_use.as_deref().is_some_and(|u| u != "sig") {
        return None;
    }
    let kid = key.kid.filter(|id| !id.trim().is_empty())?;
    let parsed = match key.kty.as_str() {
        "OKP" => {
            if key.crv.as_deref() != Some("Ed25519") {
                return None;
            }
            let bytes: [u8; 32] = URL_SAFE_NO_PAD.decode(key.x?).ok()?.try_into().ok()?;
            VerifyingKeyKind::Ed25519(VerifyingKey::from_bytes(&bytes).ok()?)
        }
        "EC" => {
            if key.crv.as_deref() != Some("P-256") {
                return None;
            }
            let x: [u8; 32] = URL_SAFE_NO_PAD.decode(key.x?).ok()?.try_into().ok()?;
            let y: [u8; 32] = URL_SAFE_NO_PAD.decode(key.y?).ok()?.try_into().ok()?;
            let mut sec1 = [0_u8; 65];
            *sec1.first_mut()? = 0x04;
            sec1.get_mut(1..33)?.copy_from_slice(&x);
            sec1.get_mut(33..65)?.copy_from_slice(&y);
            VerifyingKeyKind::Es256(p256::ecdsa::VerifyingKey::from_sec1_bytes(&sec1).ok()?)
        }
        "RSA" => {
            let n_bytes = URL_SAFE_NO_PAD.decode(key.n?).ok()?;
            let e_bytes = URL_SAFE_NO_PAD.decode(key.e?).ok()?;
            if n_bytes.is_empty() || e_bytes.is_empty() {
                return None;
            }
            let n = rsa::BoxedUint::from_be_slice_vartime(&n_bytes);
            let e = rsa::BoxedUint::from_be_slice_vartime(&e_bytes);
            let public_key = rsa::PublicKey::new_with_size_limits(
                n,
                e,
                RSA_MIN_MODULUS_BITS..=RSA_MAX_MODULUS_BITS,
            )
            .ok()?;
            VerifyingKeyKind::Rs256(Box::new(RsaVerifyingKey::<rsa::sha2::Sha256>::new(
                public_key,
            )))
        }
        _ => return None,
    };
    if let Some(alg) = key.alg.as_deref()
        && alg != parsed.expected_alg()
    {
        return None;
    }
    Some((kid, parsed))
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
    pub fn from_jwks(
        issuer: &str,
        audience: &str,
        jwks_json: &str,
        roles: &'static RoleTable,
    ) -> Result<Self, Refusal> {
        let jwks: Jwks = serde_json::from_str(jwks_json).map_err(Refusal::host)?;
        let keys: BTreeMap<_, _> = jwks.keys.into_iter().filter_map(parse_jwk).collect();
        if keys.is_empty() {
            return Err(Refusal::host(
                "the issuer publishes no supported signing key (EdDSA, ES256, or RS256)",
            ));
        }
        Ok(Self {
            issuer: issuer.into(),
            audience: audience.into(),
            keys,
            roles,
            require_env: false,
        })
    }

    #[must_use]
    pub const fn with_environment_scope(mut self) -> Self {
        self.require_env = true;
        self
    }

    pub fn principal(&self, token: &str, cell: &CellScope, now: u64) -> Result<Principal, Refusal> {
        let signed = self.verify(token, cell, now).ok_or_else(denied)?;
        self.principal_from_claims(&signed.custom)
            .ok_or_else(denied)
    }

    pub(crate) fn guest_credential(
        &self,
        token: &str,
        cell: &CellScope,
        now: u64,
    ) -> Option<GuestCredential> {
        let signed = self.verify(token, cell, now)?;
        let custom = &signed.custom;
        let norn = &custom.norn;
        if signed.issued_at > now
            || signed.expires_at <= now
            || signed.not_before.is_some_and(|at| at > now)
            || norn.env.is_none()
            || norn.kind != "user"
            || !matches!(norn.amr.as_str(), "password" | "magic_link" | "oauth")
            || !crate::guest::valid_subject(&custom.sub)
        {
            return None;
        }
        let customer = match &norn.guest {
            Some(binding)
                if norn.role == "guest"
                    && norn.domain_roles.is_empty()
                    && norn.attributes.is_empty()
                    && norn.accountable_person.is_none()
                    && norn.responsible_person.is_none()
                    && binding.generation > 0
                    && binding.revision > 0
                    && crate::guest::valid_id(&binding.grant_id) =>
            {
                None
            }
            Some(_) => return None,
            None => Some(self.principal_from_claims(custom)?),
        };
        Some(GuestCredential { signed, customer })
    }

    fn verify(&self, token: &str, cell: &CellScope, now: u64) -> Option<SignedIdentity> {
        let untrusted = UntrustedToken::new(token).ok()?;
        let header_alg = untrusted.algorithm();
        if header_alg.eq_ignore_ascii_case("none") {
            return None;
        }
        let kid = untrusted.header().key_id.as_deref()?;
        let key = self.keys.get(kid)?;
        if header_alg != key.expected_alg() {
            return None;
        }
        let verified = match (key, header_alg) {
            (VerifyingKeyKind::Ed25519(vk), "EdDSA") => EdDsaStrict
                .validator::<CustomClaims>(vk)
                .validate(&untrusted)
                .ok()?,
            (VerifyingKeyKind::Es256(vk), "ES256") => Es256Alg
                .validator::<CustomClaims>(vk)
                .validate(&untrusted)
                .ok()?,
            (VerifyingKeyKind::Rs256(vk), "RS256") => Rs256Alg
                .validator::<CustomClaims>(vk)
                .validate(&untrusted)
                .ok()?,
            _ => return None,
        };
        let claims = verified.claims();
        let exp = u64::try_from(claims.expiration?.timestamp()).ok()?;
        let iat = u64::try_from(claims.issued_at?.timestamp()).ok()?;
        let nbf = match claims.not_before {
            Some(ts) => Some(u64::try_from(ts.timestamp()).ok()?),
            None => None,
        };
        if !claims_fresh(exp, iat, nbf, now) {
            return None;
        }
        let (_, claims) = verified.into_parts();
        let custom = claims.custom;
        let audience_ok = match &custom.aud {
            Audience::One(aud) => aud.as_str() == self.audience.as_ref(),
            Audience::Many(auds) => auds
                .iter()
                .any(|aud| aud.as_str() == self.audience.as_ref()),
        };
        if custom.iss.as_str() != self.issuer.as_ref()
            || !audience_ok
            || custom.sub.trim().is_empty()
        {
            return None;
        }
        let norn = &custom.norn;
        if norn.org != cell.org_id {
            return None;
        }
        match norn.env.as_deref() {
            Some(env) if env != cell.environment_id => return None,
            None if self.require_env => return None,
            Some(_) | None => {}
        }
        Some(SignedIdentity {
            custom,
            issued_at: iat,
            expires_at: exp,
            not_before: nbf,
        })
    }

    fn principal_from_claims(&self, custom: &CustomClaims) -> Option<Principal> {
        let norn = &custom.norn;
        if norn.guest.is_some() {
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
        let responsible_person = match norn.responsible_person.as_deref() {
            Some(_) if actor_kind == ActorKind::User => return None,
            Some(person) => Some(format!(
                "user:{}",
                norn_kernel::validate_accountable_person(Some(person))?
            )),
            None => None,
        };
        Some(Principal {
            subject_id,
            actor_kind,
            org_id: norn.org.clone(),
            environment_id: norn.env.clone(),
            roles,
            auth_method: norn.amr.clone(),
            role_table: self.roles.version,
            accountable_person,
            responsible_person,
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

#[cfg(all(feature = "scenario-harness", not(target_arch = "wasm32")))]
pub struct TestHostIssuer {
    key: SigningKey,
    kid: String,
}

#[cfg(all(feature = "scenario-harness", not(target_arch = "wasm32")))]
impl TestHostIssuer {
    #[must_use]
    pub fn from_seed(seed: [u8; 32], kid: impl Into<String>) -> Self {
        Self {
            key: SigningKey::from_bytes(&seed),
            kid: kid.into(),
        }
    }

    #[must_use]
    pub fn jwks_json(&self) -> String {
        let x = URL_SAFE_NO_PAD.encode(self.key.verifying_key().as_bytes());
        serde_json::json!({
            "keys": [{
                "kty": "OKP",
                "crv": "Ed25519",
                "alg": "EdDSA",
                "kid": self.kid,
                "x": x,
            }]
        })
        .to_string()
    }

    #[must_use]
    pub fn sign_jwt(&self, claims: &serde_json::Value) -> String {
        self.sign_jwt_with_kid(&self.kid, claims)
    }

    #[must_use]
    pub fn sign_jwt_with_kid(&self, kid: &str, claims: &serde_json::Value) -> String {
        let head =
            URL_SAFE_NO_PAD.encode(serde_json::json!({ "alg": "EdDSA", "kid": kid }).to_string());
        let body = URL_SAFE_NO_PAD.encode(claims.to_string());
        let sig = self.key.sign(format!("{head}.{body}").as_bytes());
        format!("{head}.{body}.{}", URL_SAFE_NO_PAD.encode(sig.to_bytes()))
    }
}

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub(crate) mod enterprise;

#[cfg(test)]
#[path = "principal_tests.rs"]
mod tests;
