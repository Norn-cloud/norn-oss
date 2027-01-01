use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jwt_compact::{AlgorithmExt as _, UntrustedToken};
use norn_ir::MarkingId;
use norn_kernel::authz::ActorKind;
use serde::Deserialize;
use serde_json::Value;

use super::service::{
    SERVICE_AUTH_METHODS, ServiceAuthMethod, ServiceRolePolicy, ServiceTokenAuth,
    ServiceTokenContext, is_forbidden_service_role,
};
use super::{
    Audience, CustomClaims, EdDsaStrict, Es256Alg, JwksParseError, LEEWAY_SECONDS,
    MAX_DOMAIN_ROLES, MAX_PRINCIPAL_ATTRIBUTES, Principal, RESERVED_HOST_ROLES, RoleTable,
    Rs256Alg, STUDIO_ROLES, TIMER_ROLE, VerifyingKeyKind, claim_attributes, denied,
    is_reserved_principal, parse_jwks_keys,
};
use crate::identity::IdentityDirectory;
use crate::policy::{LEGACY_STATIC_KEY_AUTH_METHOD, LocalActor, SessionBinding};
use crate::refusal::Refusal;
use crate::scope::CellScope;

pub const MAX_OIDC_TOKEN_TTL_SECS: u64 = 5400;
const MAX_TOKEN_LEN: usize = 32_768;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JwksSource {
    OidcDiscovery { discovery_url: String },
    StaticJwks { jwks_json: String },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RoleAuthority {
    #[default]
    CellDirectoryMapped,
    BrokerAssertedLegacy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    InvalidProviderId,
    InvalidIssuer,
    UnsafeEndpointUrl,
    InvalidAudience,
    InvalidTtl,
    EmptyAllowedAmr,
    InvalidAmr,
    DuplicateProviderId,
    DuplicateIssuer,
    UnknownProvider,
    InvalidJwks,
    DuplicateKeyId,
    WeakKey,
    AlgNone,
    InvalidDiscoveryDocument,
    DiscoveryIssuerMismatch,
    DiscoveryUnsafeJwksUri,
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidProviderId => f.write_str("invalid identity provider id"),
            Self::InvalidIssuer => f.write_str("invalid identity provider issuer URL"),
            Self::UnsafeEndpointUrl => {
                f.write_str("identity endpoint must be a public https:// URL")
            }
            Self::InvalidAudience => f.write_str("invalid identity provider audience"),
            Self::InvalidTtl => f.write_str("max_token_ttl_secs out of bounds"),
            Self::EmptyAllowedAmr => f.write_str("allowed_amr must not be empty"),
            Self::InvalidAmr => f.write_str("invalid amr entry"),
            Self::DuplicateProviderId => f.write_str("duplicate identity provider id"),
            Self::DuplicateIssuer => f.write_str("duplicate identity provider issuer"),
            Self::UnknownProvider => f.write_str("unknown identity provider id"),
            Self::InvalidJwks => f.write_str("invalid or empty JWKS document"),
            Self::DuplicateKeyId => f.write_str("JWKS contains duplicate kid values"),
            Self::WeakKey => f.write_str("JWKS contains a weak cryptographic key"),
            Self::AlgNone => f.write_str("JWKS contains forbidden alg:none key"),
            Self::InvalidDiscoveryDocument => f.write_str("invalid OIDC discovery document"),
            Self::DiscoveryIssuerMismatch => {
                f.write_str("OIDC discovery issuer does not match configured issuer")
            }
            Self::DiscoveryUnsafeJwksUri => {
                f.write_str("OIDC discovery jwks_uri failed HTTPS/SSRF validation")
            }
        }
    }
}

impl std::error::Error for ProviderError {}

#[must_use]
pub fn is_valid_provider_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    bytes.len() <= 64
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.iter().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
}

pub fn validate_sovereign_https_url(raw: &str) -> Result<url::Url, ProviderError> {
    if raw.is_empty()
        || raw.len() > 2048
        || raw.trim() != raw
        || raw
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(ProviderError::UnsafeEndpointUrl);
    }
    let parsed = url::Url::parse(raw).map_err(|_err| ProviderError::UnsafeEndpointUrl)?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.as_str().contains('?')
        || parsed.fragment().is_some()
    {
        return Err(ProviderError::UnsafeEndpointUrl);
    }
    let Some(host) = parsed.host() else {
        return Err(ProviderError::UnsafeEndpointUrl);
    };
    if crate::net::internal_host(&host) {
        return Err(ProviderError::UnsafeEndpointUrl);
    }
    Ok(parsed)
}

#[derive(Deserialize)]
struct OidcDiscoveryDocument {
    issuer: String,
    jwks_uri: String,
}

pub fn validate_oidc_discovery(
    expected_issuer: &str,
    discovery_json: &str,
) -> Result<String, ProviderError> {
    if norn_ir::canonical::parse_json_verbatim(discovery_json.as_bytes()).is_err() {
        return Err(ProviderError::InvalidDiscoveryDocument);
    }
    let doc: OidcDiscoveryDocument = serde_json::from_str(discovery_json)
        .map_err(|_err| ProviderError::InvalidDiscoveryDocument)?;
    if doc.issuer != expected_issuer {
        return Err(ProviderError::DiscoveryIssuerMismatch);
    }
    let _validated = validate_sovereign_https_url(&doc.jwks_uri)
        .map_err(|_err| ProviderError::DiscoveryUnsafeJwksUri)?;
    Ok(doc.jwks_uri)
}

fn map_jwks_error(err: JwksParseError) -> ProviderError {
    match err {
        JwksParseError::DuplicateKeyId => ProviderError::DuplicateKeyId,
        JwksParseError::WeakRsaKey => ProviderError::WeakKey,
        JwksParseError::AlgNone => ProviderError::AlgNone,
        JwksParseError::Malformed | JwksParseError::EmptyKeySet => ProviderError::InvalidJwks,
    }
}

fn valid_amr_value(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

#[derive(Debug, Clone)]
pub struct IdentityProviderConfig {
    pub provider_id: String,
    pub issuer: String,
    pub audience: String,
    pub jwks_source: JwksSource,
    pub role_authority: RoleAuthority,
    pub max_token_ttl_secs: u64,
    pub allowed_amr: BTreeSet<String>,
    pub require_env: bool,
    pub service_policy: ServiceRolePolicy,
}

#[derive(Debug, Clone)]
pub struct IdentityProviderSpec {
    provider_id: String,
    issuer: String,
    audience: String,
    jwks_source: JwksSource,
    role_authority: RoleAuthority,
    max_token_ttl_secs: u64,
    allowed_amr: BTreeSet<String>,
    require_env: bool,
    service_policy: ServiceRolePolicy,
}

impl IdentityProviderSpec {
    pub fn admit(config: IdentityProviderConfig) -> Result<Self, ProviderError> {
        if !is_valid_provider_id(&config.provider_id) {
            return Err(ProviderError::InvalidProviderId);
        }
        let _issuer = validate_sovereign_https_url(&config.issuer)
            .map_err(|_err| ProviderError::InvalidIssuer)?;
        if config.audience.is_empty()
            || config.audience.len() > 256
            || config.audience.trim() != config.audience
            || config.audience == "*"
            || config
                .audience
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        {
            return Err(ProviderError::InvalidAudience);
        }
        match &config.jwks_source {
            JwksSource::OidcDiscovery { discovery_url } => {
                let _url = validate_sovereign_https_url(discovery_url)?;
            }
            JwksSource::StaticJwks { jwks_json } => {
                let _keys = parse_jwks_keys(jwks_json, true).map_err(map_jwks_error)?;
            }
        }
        if config.max_token_ttl_secs == 0 || config.max_token_ttl_secs > MAX_OIDC_TOKEN_TTL_SECS {
            return Err(ProviderError::InvalidTtl);
        }
        if config.allowed_amr.is_empty() {
            return Err(ProviderError::EmptyAllowedAmr);
        }
        if !config.allowed_amr.iter().all(|amr| valid_amr_value(amr)) {
            return Err(ProviderError::InvalidAmr);
        }
        if config.role_authority == RoleAuthority::CellDirectoryMapped
            && config.allowed_amr.iter().any(|amr| is_service_amr(amr))
        {
            return Err(ProviderError::InvalidAmr);
        }
        Ok(Self {
            provider_id: config.provider_id,
            issuer: config.issuer,
            audience: config.audience,
            jwks_source: config.jwks_source,
            role_authority: config.role_authority,
            max_token_ttl_secs: config.max_token_ttl_secs,
            allowed_amr: config.allowed_amr,
            require_env: config.require_env,
            service_policy: config.service_policy,
        })
    }

    #[must_use]
    pub fn provider_id(&self) -> &str {
        &self.provider_id
    }

    #[must_use]
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    #[must_use]
    pub fn audience(&self) -> &str {
        &self.audience
    }

    #[must_use]
    pub const fn jwks_source(&self) -> &JwksSource {
        &self.jwks_source
    }

    #[must_use]
    pub const fn role_authority(&self) -> RoleAuthority {
        self.role_authority
    }

    #[must_use]
    pub const fn max_token_ttl_secs(&self) -> u64 {
        self.max_token_ttl_secs
    }

    #[must_use]
    pub const fn allowed_amr(&self) -> &BTreeSet<String> {
        &self.allowed_amr
    }

    #[must_use]
    pub const fn require_env(&self) -> bool {
        self.require_env
    }

    #[must_use]
    pub const fn service_policy(&self) -> &ServiceRolePolicy {
        &self.service_policy
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedTokenIdentity {
    provider_id: String,
    issuer: String,
    principal: Principal,
    revocation_epoch: u64,
    issued_at: u64,
    expires_at: u64,
    clearances: BTreeSet<MarkingId>,
    session_binding: Option<SessionBinding>,
}

impl VerifiedTokenIdentity {
    pub(crate) const fn new(
        provider_id: String,
        issuer: String,
        principal: Principal,
        revocation_epoch: u64,
        times: (u64, u64),
        clearances: BTreeSet<MarkingId>,
        session_binding: Option<SessionBinding>,
    ) -> Self {
        Self {
            provider_id,
            issuer,
            principal,
            revocation_epoch,
            issued_at: times.0,
            expires_at: times.1,
            clearances,
            session_binding,
        }
    }

    #[must_use]
    pub fn to_local_actor(&self) -> LocalActor {
        let actor = LocalActor::from_principal(&self.principal);
        match &self.session_binding {
            Some(binding) => actor.with_session_binding(binding.clone()),
            None => actor,
        }
    }

    #[must_use]
    pub fn provider_id(&self) -> &str {
        &self.provider_id
    }

    #[must_use]
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    #[must_use]
    pub const fn principal(&self) -> &Principal {
        &self.principal
    }

    #[must_use]
    pub const fn revocation_epoch(&self) -> u64 {
        self.revocation_epoch
    }

    #[must_use]
    pub const fn issued_at(&self) -> u64 {
        self.issued_at
    }

    #[must_use]
    pub const fn expires_at(&self) -> u64 {
        self.expires_at
    }

    #[must_use]
    pub const fn clearances(&self) -> &BTreeSet<MarkingId> {
        &self.clearances
    }
}

#[derive(Clone)]
struct RegisteredProvider {
    spec: IdentityProviderSpec,
    keys: Option<BTreeMap<String, VerifyingKeyKind>>,
    roles: &'static RoleTable,
}

#[derive(Clone, Default)]
pub struct IdentityProviderRegistry {
    by_issuer: BTreeMap<String, RegisteredProvider>,
    issuer_by_id: BTreeMap<String, String>,
}

fn strict_segment_json(segment: &str) -> Option<Value> {
    let bytes = URL_SAFE_NO_PAD.decode(segment).ok()?;
    norn_ir::canonical::parse_json_verbatim(&bytes).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn claims_fresh_with_ttl(
    exp: u64,
    iat: u64,
    nbf: Option<u64>,
    now: u64,
    max_ttl_secs: u64,
) -> bool {
    let late = now.saturating_add(LEEWAY_SECONDS);
    let Some(ttl) = exp.checked_sub(iat) else {
        return false;
    };
    exp.saturating_add(LEEWAY_SECONDS) > now
        && iat <= late
        && nbf.is_none_or(|ts| ts <= late)
        && ttl <= max_ttl_secs
}

fn extract_amr_candidates(payload: &Value) -> Option<Vec<String>> {
    if let Some(raw) = payload.get("amr") {
        return match raw {
            Value::String(single) if valid_amr_value(single) => Some(vec![single.clone()]),
            Value::Array(items) if !items.is_empty() && items.len() <= 16 => {
                let mut methods = Vec::with_capacity(items.len());
                for item in items {
                    let text = item.as_str()?;
                    if !valid_amr_value(text) {
                        return None;
                    }
                    methods.push(text.to_owned());
                }
                Some(methods)
            }
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_) => None,
        };
    }
    let nested = payload.pointer("/norn/amr")?.as_str()?;
    valid_amr_value(nested).then(|| vec![nested.to_owned()])
}

fn has_untrusted_role_assertion(payload: &Value) -> bool {
    if payload.get("role").is_some() || payload.get("roles").is_some() {
        return true;
    }
    if let Some(norn) = payload.get("norn").and_then(Value::as_object)
        && (norn.contains_key("role")
            || norn.contains_key("roles")
            || norn.contains_key("domainRoles"))
    {
        return true;
    }
    false
}

fn audience_matches(value: &Value, expected: &str) -> bool {
    match value {
        Value::String(single) => single == expected,
        Value::Array(many) => many.iter().any(|item| item.as_str() == Some(expected)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => false,
    }
}

fn valid_domain_role_for_table(roles: &RoleTable, role: &str) -> bool {
    let bytes = role.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    bytes.len() <= 128
        && first.is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        && !RESERVED_HOST_ROLES.contains(&role)
        && role != TIMER_ROLE
        && !role.starts_with("norn.")
        && !roles
            .entries
            .iter()
            .any(|(key, mapped, _)| *key == role || mapped.contains(&role))
}

impl IdentityProviderRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, spec: IdentityProviderSpec) -> Result<(), ProviderError> {
        self.register_with_roles(spec, &STUDIO_ROLES)
    }

    pub fn register_with_roles(
        &mut self,
        spec: IdentityProviderSpec,
        roles: &'static RoleTable,
    ) -> Result<(), ProviderError> {
        if self.issuer_by_id.contains_key(&spec.provider_id) {
            return Err(ProviderError::DuplicateProviderId);
        }
        if self.by_issuer.contains_key(&spec.issuer) {
            return Err(ProviderError::DuplicateIssuer);
        }
        let keys = match &spec.jwks_source {
            JwksSource::StaticJwks { jwks_json } => {
                Some(parse_jwks_keys(jwks_json, true).map_err(map_jwks_error)?)
            }
            JwksSource::OidcDiscovery { .. } => None,
        };
        let provider_id = spec.provider_id.clone();
        let issuer = spec.issuer.clone();
        self.issuer_by_id.insert(provider_id, issuer.clone());
        self.by_issuer
            .insert(issuer, RegisteredProvider { spec, keys, roles });
        Ok(())
    }

    pub fn load_discovered_jwks(
        &mut self,
        provider_id: &str,
        discovery_json: &str,
        jwks_json: &str,
    ) -> Result<String, ProviderError> {
        let Some(issuer) = self.issuer_by_id.get(provider_id).cloned() else {
            return Err(ProviderError::UnknownProvider);
        };
        let jwks_uri = validate_oidc_discovery(&issuer, discovery_json)?;
        let keys = parse_jwks_keys(jwks_json, true).map_err(map_jwks_error)?;
        let Some(entry) = self.by_issuer.get_mut(&issuer) else {
            return Err(ProviderError::UnknownProvider);
        };
        entry.keys = Some(keys);
        Ok(jwks_uri)
    }

    pub fn replace_jwks(
        &mut self,
        provider_id: &str,
        jwks_json: &str,
    ) -> Result<(), ProviderError> {
        let Some(issuer) = self.issuer_by_id.get(provider_id).cloned() else {
            return Err(ProviderError::UnknownProvider);
        };
        let keys = parse_jwks_keys(jwks_json, true).map_err(map_jwks_error)?;
        let Some(entry) = self.by_issuer.get_mut(&issuer) else {
            return Err(ProviderError::UnknownProvider);
        };
        entry.keys = Some(keys);
        Ok(())
    }

    #[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
    pub fn fetch_and_load_discovered_jwks(
        &mut self,
        provider_id: &str,
    ) -> Result<String, ProviderError> {
        let Some(issuer) = self.issuer_by_id.get(provider_id).cloned() else {
            return Err(ProviderError::UnknownProvider);
        };
        let discovery_url = {
            let Some(entry) = self.by_issuer.get(&issuer) else {
                return Err(ProviderError::UnknownProvider);
            };
            match &entry.spec.jwks_source {
                JwksSource::OidcDiscovery { discovery_url } => discovery_url.clone(),
                JwksSource::StaticJwks { .. } => {
                    return Err(ProviderError::InvalidDiscoveryDocument);
                }
            }
        };
        let discovery_json = fetch_ssrf_checked_https_text(&discovery_url, 64 * 1024)?;
        let jwks_uri = validate_oidc_discovery(&issuer, &discovery_json)?;
        let jwks_json = fetch_ssrf_checked_https_text(&jwks_uri, 256 * 1024)?;
        self.load_discovered_jwks(provider_id, &discovery_json, &jwks_json)
    }

    #[must_use]
    pub fn provider(&self, provider_id: &str) -> Option<&IdentityProviderSpec> {
        let issuer = self.issuer_by_id.get(provider_id)?;
        self.by_issuer.get(issuer).map(|entry| &entry.spec)
    }

    #[must_use]
    pub fn provider_by_issuer(&self, issuer: &str) -> Option<&IdentityProviderSpec> {
        self.by_issuer.get(issuer).map(|entry| &entry.spec)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.by_issuer.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_issuer.is_empty()
    }

    pub fn verify_token(
        &self,
        token: &str,
        cell: &CellScope,
        now_secs: u64,
        directory: Option<&IdentityDirectory>,
    ) -> Result<VerifiedTokenIdentity, Refusal> {
        self.verify_inner(token, cell, now_secs, directory)
            .ok_or_else(denied)
    }

    fn verify_inner(
        &self,
        token: &str,
        cell: &CellScope,
        now_secs: u64,
        directory: Option<&IdentityDirectory>,
    ) -> Option<VerifiedTokenIdentity> {
        if token.len() > MAX_TOKEN_LEN {
            return None;
        }
        let mut parts = token.split('.');
        let raw_header = parts.next()?;
        let raw_payload = parts.next()?;
        let _raw_sig = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        let header_json = strict_segment_json(raw_header)?;
        let untrusted_payload = strict_segment_json(raw_payload)?;
        if header_json.get("crit").is_some() || header_json.get("b64").is_some() {
            return None;
        }
        let untrusted = UntrustedToken::new(token).ok()?;
        let header_alg = untrusted.algorithm();
        if header_alg.eq_ignore_ascii_case("none") {
            return None;
        }
        let kid = untrusted
            .header()
            .key_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())?;
        let candidate_issuer = untrusted_payload.get("iss")?.as_str()?;
        let provider = self.by_issuer.get(candidate_issuer)?;
        let keys = provider.keys.as_ref()?;
        let key = keys.get(kid)?;
        if header_alg != key.expected_alg() {
            return None;
        }
        let verified = match (key, header_alg) {
            (VerifyingKeyKind::Ed25519(vk), "EdDSA") => EdDsaStrict
                .validator::<Value>(vk)
                .validate(&untrusted)
                .ok()?,
            (VerifyingKeyKind::Es256(vk), "ES256") => {
                Es256Alg.validator::<Value>(vk).validate(&untrusted).ok()?
            }
            (VerifyingKeyKind::Rs256(vk), "RS256") => {
                Rs256Alg.validator::<Value>(vk).validate(&untrusted).ok()?
            }
            _ => return None,
        };
        let claims = verified.claims();
        let exp = u64::try_from(claims.expiration?.timestamp()).ok()?;
        let iat = u64::try_from(claims.issued_at?.timestamp()).ok()?;
        let nbf = match claims.not_before {
            Some(ts) => Some(u64::try_from(ts.timestamp()).ok()?),
            None => None,
        };
        if !claims_fresh_with_ttl(exp, iat, nbf, now_secs, provider.spec.max_token_ttl_secs) {
            return None;
        }
        let payload = claims.custom.clone();
        let verified_issuer = payload.get("iss")?.as_str()?;
        let verified_sub = payload.get("sub")?.as_str()?;
        let verified_aud = payload.get("aud")?;
        if verified_issuer != provider.spec.issuer
            || !audience_matches(verified_aud, &provider.spec.audience)
            || verified_sub.trim().is_empty()
            || verified_sub.trim() != verified_sub
            || verified_sub == "*"
            || verified_sub.contains(':')
            || verified_sub.bytes().any(|byte| byte.is_ascii_control())
        {
            return None;
        }
        match provider.spec.role_authority {
            RoleAuthority::CellDirectoryMapped => Self::verify_directory_mapped(
                provider,
                &payload,
                verified_sub,
                iat,
                exp,
                cell,
                directory?,
            ),
            RoleAuthority::BrokerAssertedLegacy => {
                Self::verify_broker_legacy(provider, &payload, iat, exp, cell, directory)
            }
        }
    }

    fn verify_directory_mapped(
        provider: &RegisteredProvider,
        payload: &Value,
        sub: &str,
        iat: u64,
        exp: u64,
        cell: &CellScope,
        directory: &IdentityDirectory,
    ) -> Option<VerifiedTokenIdentity> {
        if has_untrusted_role_assertion(payload) || has_non_user_actor_claim(payload) {
            return None;
        }
        let org_claim = payload
            .pointer("/norn/org")
            .or_else(|| payload.get("org"))
            .and_then(Value::as_str);
        if org_claim.is_some_and(|org| org != cell.org_id) {
            return None;
        }
        let env_claim = payload
            .pointer("/norn/env")
            .or_else(|| payload.get("env"))
            .and_then(Value::as_str);
        match env_claim {
            Some(env) if env != cell.environment_id => return None,
            None if provider.spec.require_env => return None,
            Some(_) | None => {}
        }
        let amr_list = extract_amr_candidates(payload)?;
        if amr_list.iter().any(|method| is_service_amr(method)) {
            return None;
        }
        let matched_amr = amr_list
            .iter()
            .find(|method| provider.spec.allowed_amr.contains(method.as_str()))?
            .clone();
        let resolved = directory
            .resolve_oidc_principal(
                &provider.spec.provider_id,
                sub,
                iat,
                &matched_amr,
                cell,
                env_claim.map(str::to_owned),
            )
            .ok()?;
        let binding = SessionBinding::directory(resolved.revocation_epoch, iat);
        Some(VerifiedTokenIdentity::new(
            provider.spec.provider_id.clone(),
            provider.spec.issuer.clone(),
            resolved.principal,
            resolved.revocation_epoch,
            (iat, exp),
            resolved.clearances,
            Some(binding),
        ))
    }

    fn verify_broker_legacy(
        provider: &RegisteredProvider,
        payload: &Value,
        iat: u64,
        exp: u64,
        cell: &CellScope,
        directory: Option<&IdentityDirectory>,
    ) -> Option<VerifiedTokenIdentity> {
        let custom: CustomClaims = serde_json::from_value(payload.clone()).ok()?;
        let norn = &custom.norn;
        if norn.org != cell.org_id || !provider.spec.allowed_amr.contains(&norn.amr) {
            return None;
        }
        match norn.env.as_deref() {
            Some(env) if env != cell.environment_id => return None,
            None if provider.spec.require_env => return None,
            Some(_) | None => {}
        }
        let audience_ok = match &custom.aud {
            Audience::One(aud) => aud == &provider.spec.audience,
            Audience::Many(auds) => auds.iter().any(|aud| aud == &provider.spec.audience),
        };
        if custom.iss != provider.spec.issuer || !audience_ok {
            return None;
        }
        let (principal, mut session_binding) =
            Self::principal_from_broker_claims(provider, &custom, iat, exp, cell)?;
        let revocation_epoch = if let Some(dir) = directory {
            if !dir.check_principal_active(&principal.subject_id, iat) {
                return None;
            }
            let epoch = dir
                .principal_revocation_epoch(&principal.subject_id)
                .unwrap_or(0);
            if principal.actor_kind == ActorKind::User
                && dir.user_by_principal(&principal.subject_id).is_some()
            {
                session_binding = Some(SessionBinding::directory(epoch, iat));
            }
            epoch
        } else {
            0
        };
        Some(VerifiedTokenIdentity::new(
            provider.spec.provider_id.clone(),
            provider.spec.issuer.clone(),
            principal,
            revocation_epoch,
            (iat, exp),
            BTreeSet::new(),
            session_binding,
        ))
    }

    fn principal_from_broker_claims(
        provider: &RegisteredProvider,
        custom: &CustomClaims,
        iat: u64,
        exp: u64,
        cell: &CellScope,
    ) -> Option<(Principal, Option<SessionBinding>)> {
        let norn = &custom.norn;
        let (actor_kind, prefix) = match norn.kind.as_str() {
            "user" => (ActorKind::User, "user"),
            "service" => (ActorKind::Service, "service"),
            _ => return None,
        };
        let (_, base_roles, service_may_hold) = provider
            .roles
            .entries
            .iter()
            .find(|(role, _, _)| *role == norn.role)?;
        let mut session_binding = None;
        if actor_kind == ActorKind::Service {
            let method = ServiceAuthMethod::parse(&norn.amr)?;
            if !service_may_hold || !norn.attributes.is_empty() {
                return None;
            }
            match provider
                .spec
                .service_policy
                .authorize_service_binding(&ServiceTokenContext {
                    issuer: &custom.iss,
                    subject: &custom.sub,
                    scope: cell,
                    method,
                    domain_roles: &norn.domain_roles,
                    iat,
                    exp,
                }) {
                ServiceTokenAuth::Denied => return None,
                ServiceTokenAuth::Unbound => {}
                ServiceTokenAuth::Bound(binding) => session_binding = Some(binding),
            }
            if norn
                .domain_roles
                .iter()
                .any(|role| is_forbidden_service_role(role))
            {
                return None;
            }
        } else if !["password", "magic_link", "oauth"].contains(&norn.amr.as_str()) {
            return None;
        }
        if norn.domain_roles.len() > MAX_DOMAIN_ROLES
            || norn.attributes.len() > MAX_PRINCIPAL_ATTRIBUTES
        {
            return None;
        }
        let mut roles: Vec<String> = base_roles.iter().map(|role| (*role).to_owned()).collect();
        for domain_role in &norn.domain_roles {
            if !valid_domain_role_for_table(provider.roles, domain_role) {
                return None;
            }
            if !roles.contains(domain_role) {
                roles.push(domain_role.clone());
            }
        }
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
        Some((
            Principal {
                subject_id,
                actor_kind,
                org_id: norn.org.clone(),
                environment_id: norn.env.clone(),
                roles,
                auth_method: norn.amr.clone(),
                role_table: provider.roles.version,
                accountable_person,
                responsible_person,
                attributes,
            },
            session_binding,
        ))
    }
}

fn is_service_amr(method: &str) -> bool {
    SERVICE_AUTH_METHODS
        .iter()
        .any(|candidate| method.eq_ignore_ascii_case(candidate))
        || method.eq_ignore_ascii_case(LEGACY_STATIC_KEY_AUTH_METHOD)
}

fn has_non_user_actor_claim(payload: &Value) -> bool {
    if let Some(kind) = payload.pointer("/norn/kind")
        && kind.as_str() != Some("user")
    {
        return true;
    }
    if let Some(kind) = payload.get("kind").or_else(|| payload.get("actor_kind"))
        && kind.as_str() != Some("user")
    {
        return true;
    }
    payload.pointer("/norn/responsiblePerson").is_some()
        || payload.get("responsiblePerson").is_some()
}

#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
#[derive(Debug)]
pub(crate) struct PinnedHttpsResolver {
    expected_host: String,
    expected_port: u16,
    pinned_addrs: Vec<std::net::SocketAddr>,
}

#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
impl PinnedHttpsResolver {
    pub(crate) fn new(
        expected_host: &str,
        expected_port: u16,
        candidate_addrs: Vec<std::net::SocketAddr>,
    ) -> Result<Self, ProviderError> {
        if candidate_addrs.is_empty()
            || candidate_addrs
                .iter()
                .any(|addr| crate::net::internal_ip(addr.ip()))
        {
            return Err(ProviderError::UnsafeEndpointUrl);
        }
        Ok(Self {
            expected_host: expected_host.to_owned(),
            expected_port,
            pinned_addrs: candidate_addrs,
        })
    }
}

#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
impl ureq::unversioned::resolver::Resolver for PinnedHttpsResolver {
    fn resolve(
        &self,
        uri: &http::Uri,
        _config: &ureq::config::Config,
        _timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        if uri.scheme_str() != Some("https") {
            return Err(ureq::Error::HostNotFound);
        }
        let host = uri.host().ok_or(ureq::Error::HostNotFound)?;
        let port = uri.port_u16().unwrap_or(443);
        if !host.eq_ignore_ascii_case(&self.expected_host) || port != self.expected_port {
            return Err(ureq::Error::HostNotFound);
        }
        let mut out = self.empty();
        for addr in self.pinned_addrs.iter().take(16) {
            if crate::net::internal_ip(addr.ip()) {
                return Err(ureq::Error::HostNotFound);
            }
            out.push(*addr);
        }
        if out.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(out)
    }
}

#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
fn fetch_ssrf_checked_https_text(raw_url: &str, max_bytes: u64) -> Result<String, ProviderError> {
    use std::io::Read as _;
    use std::net::ToSocketAddrs as _;
    use std::time::Duration;

    let parsed = validate_sovereign_https_url(raw_url)?;
    let host = parsed.host_str().ok_or(ProviderError::UnsafeEndpointUrl)?;
    let port = parsed.port_or_known_default().unwrap_or(443);
    let candidate_addrs: Vec<std::net::SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|_err| ProviderError::UnsafeEndpointUrl)?
        .collect();
    let resolver = PinnedHttpsResolver::new(host, port, candidate_addrs)?;
    let config = ureq::config::Config::builder()
        .tls_config(crate::http_server::post_quantum_tls_config())
        .timeout_global(Some(Duration::from_secs(10)))
        .max_redirects(0)
        .proxy(None)
        .build();
    let agent = ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        resolver,
    );
    let mut response = agent
        .get(parsed.as_str())
        .call()
        .map_err(|_err| ProviderError::InvalidDiscoveryDocument)?;
    let mut buf = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_err| ProviderError::InvalidDiscoveryDocument)?;
    if u64::try_from(buf.len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(ProviderError::InvalidDiscoveryDocument);
    }
    String::from_utf8(buf).map_err(|_err| ProviderError::InvalidDiscoveryDocument)
}
