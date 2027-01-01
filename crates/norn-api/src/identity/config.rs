use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, RwLock};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use norn_ir::MarkingId;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

use super::directory::{DirectoryRoleMapping, IdentityDirectory};
use super::scim::{SCIM_GROUP_SCHEMA, SCIM_USER_SCHEMA, ScimGroup, ScimGroupMember, ScimUser};
use super::scim_auth::{BreakGlassRecoveryPolicy, MIN_SCIM_TOKEN_BYTES, ScimBearerGate};
use crate::principal::MAX_LIFETIME_SECONDS;
use crate::principal::registry::{
    IdentityProviderConfig, IdentityProviderRegistry, IdentityProviderSpec, JwksSource,
    MAX_OIDC_TOKEN_TTL_SECS, ProviderError, RoleAuthority, validate_sovereign_https_url,
};
use crate::principal::service::{
    ServiceAuthMethod, ServiceCapabilityGrant, ServiceCapabilityRegistry, ServiceCapabilitySpec,
    ServiceGrantError, ServiceRolePolicy,
};
use crate::scope::CellScope;

pub const MAX_IDENTITY_CONFIG_BYTES: u64 = 1024 * 1024;
pub const MIN_HMAC_KEY_BYTES: usize = MIN_SCIM_TOKEN_BYTES;
const MAX_HMAC_KEY_BYTES: usize = 512;
const MAX_CLEARANCE_LEN: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityConfigError {
    StrictJson(String),
    InvalidSchema(String),
    EmptyProviders,
    Provider(ProviderError),
    UnknownProvider(String),
    InvalidClearance(String),
    WeakHmacKey(String),
    InvalidScimConfig(String),
    InvalidBreakGlassConfig(String),
    InvalidDirectoryMapping(String),
    InvalidBootstrapRecord(String),
    EmptyServiceAllowedActions(String),
    InvalidServiceScope(String),
    InvalidServiceIssuer(String),
    InvalidServiceAuthMethod(String),
    ServiceGrant(ServiceGrantError),
    NoActiveOwner,
    LockPoisoned,
}

impl fmt::Display for IdentityConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StrictJson(msg)
            | Self::InvalidSchema(msg)
            | Self::WeakHmacKey(msg)
            | Self::InvalidScimConfig(msg)
            | Self::InvalidBreakGlassConfig(msg)
            | Self::InvalidDirectoryMapping(msg)
            | Self::InvalidBootstrapRecord(msg)
            | Self::InvalidServiceScope(msg)
            | Self::InvalidServiceIssuer(msg)
            | Self::InvalidServiceAuthMethod(msg) => f.write_str(msg),
            Self::EmptyProviders => {
                f.write_str("identity config requires at least one OIDC provider")
            }
            Self::Provider(err) => write!(f, "identity provider config error: {err}"),
            Self::UnknownProvider(id) => {
                write!(f, "identity config references unknown provider `{id}`")
            }
            Self::InvalidClearance(id) => {
                write!(f, "invalid clearance marking id `{id}` in identity config")
            }
            Self::EmptyServiceAllowedActions(subject) => write!(
                f,
                "service grant `{subject}` must declare at least one allowed action"
            ),
            Self::ServiceGrant(err) => write!(f, "service capability grant error: {err}"),
            Self::NoActiveOwner => {
                f.write_str("identity config requires at least one active owner in the directory")
            }
            Self::LockPoisoned => f.write_str("identity provider registry lock poisoned"),
        }
    }
}

impl std::error::Error for IdentityConfigError {}

const fn default_true() -> bool {
    true
}

const fn default_provider_ttl_secs() -> u64 {
    MAX_OIDC_TOKEN_TTL_SECS
}

const fn default_service_ttl_secs() -> u64 {
    MAX_LIFETIME_SECONDS
}

#[cfg(not(target_arch = "wasm32"))]
fn zeroize_string(text: &mut String) {
    use zeroize::Zeroize as _;
    text.zeroize();
}

#[cfg(target_arch = "wasm32")]
fn zeroize_string(text: &mut String) {
    text.clear();
}

#[cfg(not(target_arch = "wasm32"))]
fn zeroize_bytes(bytes: &mut [u8]) {
    use zeroize::Zeroize as _;
    bytes.zeroize();
}

#[cfg(target_arch = "wasm32")]
fn zeroize_bytes(bytes: &mut [u8]) {
    bytes.fill(0);
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SovereignIdentityConfig {
    pub providers: Vec<ProviderConfigWire>,
    #[serde(default)]
    pub group_role_mappings: Vec<GroupRoleMappingWire>,
    #[serde(default)]
    pub scim: Option<ScimConfigWire>,
    #[serde(default)]
    pub break_glass: Option<BreakGlassConfigWire>,
    #[serde(default)]
    pub bootstrap_users: Vec<BootstrapUserWire>,
    #[serde(default)]
    pub bootstrap_groups: Vec<BootstrapGroupWire>,
    #[serde(default)]
    pub service_grants: Vec<ServiceGrantWire>,
    #[serde(default = "default_true")]
    pub strict_directory_users: bool,
    #[serde(default)]
    pub require_active_owner: bool,
}

impl SovereignIdentityConfig {
    #[must_use]
    pub const fn has_secrets(&self) -> bool {
        self.scim.is_some() || self.break_glass.is_some()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProviderConfigWire {
    pub provider_id: String,
    pub issuer: String,
    pub audience: String,
    pub jwks: JwksSourceWire,
    #[serde(default)]
    pub role_authority: RoleAuthorityWire,
    #[serde(default = "default_provider_ttl_secs")]
    pub max_token_ttl_secs: u64,
    pub allowed_amr: Vec<String>,
    #[serde(default = "default_true")]
    pub require_env: bool,
}

#[derive(Deserialize)]
#[serde(tag = "mode", deny_unknown_fields, rename_all = "camelCase")]
pub enum JwksSourceWire {
    OidcDiscovery {
        #[serde(rename = "discoveryUrl")]
        discovery_url: String,
    },
    StaticJwks {
        #[serde(rename = "jwksJson")]
        jwks_json: String,
    },
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub enum RoleAuthorityWire {
    #[default]
    CellDirectoryMapped,
    BrokerAssertedLegacy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GroupRoleMappingWire {
    pub provider_id: String,
    pub external_group_id: String,
    pub norn_group_key: String,
    pub roles: Vec<String>,
    #[serde(default)]
    pub clearances: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ScimConfigWire {
    pub provider_id: String,
    pub hmac_key: String,
    pub primary_key: ScimKeyWire,
    #[serde(default)]
    pub secondary_key: Option<ScimKeyWire>,
}

impl Drop for ScimConfigWire {
    fn drop(&mut self) {
        zeroize_string(&mut self.hmac_key);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ScimKeyWire {
    pub key_id: String,
    pub bearer_token: String,
    #[serde(default)]
    pub expires_at_secs: Option<u64>,
}

impl Drop for ScimKeyWire {
    fn drop(&mut self) {
        zeroize_string(&mut self.bearer_token);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BreakGlassConfigWire {
    pub hmac_key: String,
    pub recovery_secret: String,
    #[serde(default = "default_true")]
    pub require_active_owner: bool,
}

impl Drop for BreakGlassConfigWire {
    fn drop(&mut self) {
        zeroize_string(&mut self.hmac_key);
        zeroize_string(&mut self.recovery_secret);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BootstrapUserWire {
    pub provider_id: String,
    pub external_id: String,
    pub user_name: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default = "default_true")]
    pub active: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BootstrapGroupWire {
    pub provider_id: String,
    pub external_id: String,
    pub display_name: String,
    #[serde(default)]
    pub member_external_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ServiceGrantWire {
    pub subject: String,
    #[serde(default)]
    pub issuer: Option<String>,
    #[serde(default)]
    pub org_id: Option<String>,
    #[serde(default)]
    pub environment_id: Option<String>,
    pub allowed_roles: Vec<String>,
    pub allowed_actions: Vec<String>,
    pub allowed_auth_methods: Vec<String>,
    #[serde(default = "default_service_ttl_secs")]
    pub max_token_ttl_secs: u64,
}

#[derive(Clone)]
pub struct ConfiguredScimEndpoint {
    provider_id: String,
    gate: Arc<RwLock<ScimBearerGate>>,
}

impl ConfiguredScimEndpoint {
    #[must_use]
    pub fn provider_id(&self) -> &str {
        &self.provider_id
    }

    #[must_use]
    pub fn gate(&self) -> Arc<RwLock<ScimBearerGate>> {
        Arc::clone(&self.gate)
    }
}

#[derive(Clone)]
pub struct LoadedSovereignIdentity {
    registry: Arc<RwLock<IdentityProviderRegistry>>,
    directory: Arc<RwLock<IdentityDirectory>>,
    scim: Option<ConfiguredScimEndpoint>,
    service_registry: Arc<RwLock<ServiceCapabilityRegistry>>,
    service_policy: ServiceRolePolicy,
    strict_directory_users: bool,
    discovery_provider_ids: Vec<String>,
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte.saturating_sub(b'0')),
        b'a'..=b'f' => Some(byte.saturating_sub(b'a').saturating_add(10)),
        b'A'..=b'F' => Some(byte.saturating_sub(b'A').saturating_add(10)),
        _ => None,
    }
}

fn decode_hex_bytes(hex_str: &str) -> Option<Vec<u8>> {
    let bytes = hex_str.as_bytes();
    let (pairs, remainder) = bytes.as_chunks::<2>();
    if pairs.is_empty() || !remainder.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(pairs.len());
    for &[hi_byte, lo_byte] in pairs {
        let hi = hex_nibble(hi_byte)?;
        let lo = hex_nibble(lo_byte)?;
        out.push(hi.saturating_mul(16).saturating_add(lo));
    }
    Some(out)
}

fn finalize_hmac_key(mut raw: Vec<u8>, field: &str) -> Result<[u8; 32], IdentityConfigError> {
    if raw.len() < MIN_HMAC_KEY_BYTES || raw.len() > MAX_HMAC_KEY_BYTES {
        zeroize_bytes(&mut raw);
        return Err(IdentityConfigError::WeakHmacKey(format!(
            "{field} must decode to {MIN_HMAC_KEY_BYTES}..={MAX_HMAC_KEY_BYTES} bytes"
        )));
    }
    if raw.iter().all(|byte| *byte == 0) || raw.iter().all(|byte| *byte == b'0') {
        zeroize_bytes(&mut raw);
        return Err(IdentityConfigError::WeakHmacKey(format!(
            "{field} must not be all zeros"
        )));
    }
    let key = if raw.len() == 32 {
        let mut exact = [0_u8; 32];
        exact.copy_from_slice(&raw);
        exact
    } else {
        let digest = Sha256::digest(&raw);
        let mut derived = [0_u8; 32];
        derived.copy_from_slice(&digest);
        derived
    };
    zeroize_bytes(&mut raw);
    Ok(key)
}

fn decode_hmac_key_32(raw: &str, field: &str) -> Result<[u8; 32], IdentityConfigError> {
    if raw.is_empty()
        || raw.trim() != raw
        || raw
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(IdentityConfigError::WeakHmacKey(format!(
            "{field} must be a non-empty printable key of at least {MIN_HMAC_KEY_BYTES} bytes"
        )));
    }
    if let Some(hex_body) = raw.strip_prefix("hex:") {
        let decoded = decode_hex_bytes(hex_body).ok_or_else(|| {
            IdentityConfigError::WeakHmacKey(format!("{field} contains invalid hex encoding"))
        })?;
        return finalize_hmac_key(decoded, field);
    }
    if let Some(b64_body) = raw.strip_prefix("base64url:") {
        let decoded = URL_SAFE_NO_PAD.decode(b64_body).map_err(|_err| {
            IdentityConfigError::WeakHmacKey(format!("{field} contains invalid base64url encoding"))
        })?;
        return finalize_hmac_key(decoded, field);
    }
    finalize_hmac_key(raw.as_bytes().to_vec(), field)
}

fn valid_marking_id(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_CLEARANCE_LEN {
        return false;
    }
    id.split('.').all(|segment| {
        let bytes = segment.as_bytes();
        bytes.first().is_some_and(u8::is_ascii_lowercase)
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
    })
}

fn build_service_registry(
    grants: &[ServiceGrantWire],
    scope: &CellScope,
) -> Result<(Arc<RwLock<ServiceCapabilityRegistry>>, ServiceRolePolicy), IdentityConfigError> {
    let mut registry = ServiceCapabilityRegistry::new();
    for grant_wire in grants {
        if grant_wire.allowed_actions.is_empty() {
            return Err(IdentityConfigError::EmptyServiceAllowedActions(
                grant_wire.subject.clone(),
            ));
        }
        let org_id = match grant_wire.org_id.as_deref() {
            Some(org) if org != scope.org_id => {
                return Err(IdentityConfigError::InvalidServiceScope(format!(
                    "service grant `{}` orgId `{org}` does not match cell org `{}`",
                    grant_wire.subject, scope.org_id
                )));
            }
            Some(org) => org.to_owned(),
            None => scope.org_id.clone(),
        };
        if let Some(env) = grant_wire.environment_id.as_deref()
            && env != scope.environment_id
        {
            return Err(IdentityConfigError::InvalidServiceScope(format!(
                "service grant `{}` environmentId `{env}` does not match cell environment `{}`",
                grant_wire.subject, scope.environment_id
            )));
        }
        if let Some(issuer) = grant_wire.issuer.as_deref() {
            let _validated = validate_sovereign_https_url(issuer).map_err(|_err| {
                IdentityConfigError::InvalidServiceIssuer(format!(
                    "service grant `{}` issuer must be a public https:// URL",
                    grant_wire.subject
                ))
            })?;
        }
        let mut allowed_auth_methods = BTreeSet::new();
        for raw_method in &grant_wire.allowed_auth_methods {
            let method = ServiceAuthMethod::parse(raw_method).ok_or_else(|| {
                IdentityConfigError::InvalidServiceAuthMethod(format!(
                    "unsupported service auth method `{raw_method}` for `{}`",
                    grant_wire.subject
                ))
            })?;
            allowed_auth_methods.insert(method);
        }
        let grant = ServiceCapabilityGrant::admit(ServiceCapabilitySpec {
            subject: grant_wire.subject.clone(),
            issuer: grant_wire.issuer.clone(),
            org_id,
            environment_id: grant_wire.environment_id.clone(),
            allowed_roles: grant_wire.allowed_roles.iter().cloned().collect(),
            allowed_actions: grant_wire.allowed_actions.iter().cloned().collect(),
            allowed_auth_methods,
            max_token_ttl_secs: grant_wire.max_token_ttl_secs,
        })
        .map_err(IdentityConfigError::ServiceGrant)?;
        registry
            .admit(grant)
            .map_err(IdentityConfigError::ServiceGrant)?;
    }
    let has_grants = !grants.is_empty();
    let shared = registry.into_shared();
    let policy = if has_grants {
        ServiceRolePolicy::Allowlisted(Arc::clone(&shared))
    } else {
        ServiceRolePolicy::DenyAll
    };
    Ok((shared, policy))
}

fn build_provider_registry(
    providers: &[ProviderConfigWire],
    service_policy: &ServiceRolePolicy,
) -> Result<(IdentityProviderRegistry, Vec<String>), IdentityConfigError> {
    if providers.is_empty() {
        return Err(IdentityConfigError::EmptyProviders);
    }
    let mut registry = IdentityProviderRegistry::new();
    let mut discovery_ids = Vec::new();
    for provider in providers {
        let jwks_source = match &provider.jwks {
            JwksSourceWire::OidcDiscovery { discovery_url } => {
                discovery_ids.push(provider.provider_id.clone());
                JwksSource::OidcDiscovery {
                    discovery_url: discovery_url.clone(),
                }
            }
            JwksSourceWire::StaticJwks { jwks_json } => JwksSource::StaticJwks {
                jwks_json: jwks_json.clone(),
            },
        };
        let role_authority = match provider.role_authority {
            RoleAuthorityWire::CellDirectoryMapped => RoleAuthority::CellDirectoryMapped,
            RoleAuthorityWire::BrokerAssertedLegacy => RoleAuthority::BrokerAssertedLegacy,
        };
        let provider_service_policy = match role_authority {
            RoleAuthority::CellDirectoryMapped => ServiceRolePolicy::DenyAll,
            RoleAuthority::BrokerAssertedLegacy => service_policy.clone(),
        };
        let spec = IdentityProviderSpec::admit(IdentityProviderConfig {
            provider_id: provider.provider_id.clone(),
            issuer: provider.issuer.clone(),
            audience: provider.audience.clone(),
            jwks_source,
            role_authority,
            max_token_ttl_secs: provider.max_token_ttl_secs,
            allowed_amr: provider.allowed_amr.iter().cloned().collect(),
            require_env: provider.require_env,
            service_policy: provider_service_policy,
        })
        .map_err(IdentityConfigError::Provider)?;
        registry
            .register(spec)
            .map_err(IdentityConfigError::Provider)?;
    }
    Ok((registry, discovery_ids))
}

fn build_directory(
    cfg: &SovereignIdentityConfig,
    providers: &IdentityProviderRegistry,
    now_secs: u64,
    now_ms: u64,
) -> Result<IdentityDirectory, IdentityConfigError> {
    let mut role_mapping = DirectoryRoleMapping::new();
    for mapping in &cfg.group_role_mappings {
        if providers.provider(&mapping.provider_id).is_none() {
            return Err(IdentityConfigError::UnknownProvider(
                mapping.provider_id.clone(),
            ));
        }
        let mut clearances = BTreeSet::new();
        for raw_clearance in &mapping.clearances {
            if !valid_marking_id(raw_clearance) {
                return Err(IdentityConfigError::InvalidClearance(raw_clearance.clone()));
            }
            clearances.insert(MarkingId(raw_clearance.clone()));
        }
        role_mapping
            .admit_group_mapping(
                &mapping.provider_id,
                &mapping.external_group_id,
                &mapping.norn_group_key,
                mapping.roles.iter().cloned().collect(),
                clearances,
            )
            .map_err(|err| IdentityConfigError::InvalidDirectoryMapping(err.explanation))?;
    }
    let mut directory = IdentityDirectory::new(role_mapping);
    if let Some(bg) = &cfg.break_glass {
        let pepper = decode_hmac_key_32(&bg.hmac_key, "breakGlass.hmacKey")?;
        let policy = BreakGlassRecoveryPolicy::from_secret(pepper, &bg.recovery_secret)
            .map_err(|err| IdentityConfigError::InvalidBreakGlassConfig(err.explanation))?;
        directory.set_break_glass_policy(policy);
    }
    for user in &cfg.bootstrap_users {
        if providers.provider(&user.provider_id).is_none() {
            return Err(IdentityConfigError::UnknownProvider(
                user.provider_id.clone(),
            ));
        }
        let scim_user = ScimUser {
            schemas: vec![SCIM_USER_SCHEMA.to_owned()],
            id: None,
            external_id: user.external_id.clone(),
            user_name: user.user_name.clone(),
            display_name: user.display_name.clone(),
            name: None,
            emails: Vec::new(),
            active: user.active,
            meta: None,
        };
        let _created = directory
            .create_user_for_provider(&user.provider_id, &scim_user, now_secs, now_ms)
            .map_err(|err| IdentityConfigError::InvalidBootstrapRecord(err.explanation))?;
    }
    for group in &cfg.bootstrap_groups {
        if providers.provider(&group.provider_id).is_none() {
            return Err(IdentityConfigError::UnknownProvider(
                group.provider_id.clone(),
            ));
        }
        let scim_group = ScimGroup {
            schemas: vec![SCIM_GROUP_SCHEMA.to_owned()],
            id: None,
            external_id: group.external_id.clone(),
            display_name: group.display_name.clone(),
            members: group
                .member_external_ids
                .iter()
                .map(|member| ScimGroupMember {
                    value: member.clone(),
                    display: None,
                    member_type: Some("User".to_owned()),
                })
                .collect(),
            meta: None,
        };
        let _created = directory
            .create_group_for_provider(&group.provider_id, &scim_group)
            .map_err(|err| IdentityConfigError::InvalidBootstrapRecord(err.explanation))?;
    }
    let requires_owner = cfg.require_active_owner
        || cfg
            .break_glass
            .as_ref()
            .is_some_and(|bg| bg.require_active_owner);
    if requires_owner && directory.active_owner_count() == 0 {
        return Err(IdentityConfigError::NoActiveOwner);
    }
    Ok(directory)
}

fn build_scim_endpoint(
    scim: &ScimConfigWire,
    providers: &IdentityProviderRegistry,
) -> Result<ConfiguredScimEndpoint, IdentityConfigError> {
    if providers.provider(&scim.provider_id).is_none() {
        return Err(IdentityConfigError::UnknownProvider(
            scim.provider_id.clone(),
        ));
    }
    let pepper = decode_hmac_key_32(&scim.hmac_key, "scim.hmacKey")?;
    let gate = if let Some(secondary) = &scim.secondary_key {
        let mut gate = ScimBearerGate::new(
            scim.provider_id.clone(),
            pepper,
            secondary.key_id.clone(),
            &secondary.bearer_token,
            secondary.expires_at_secs,
        )
        .map_err(|err| IdentityConfigError::InvalidScimConfig(err.explanation))?;
        gate.rotate(
            scim.primary_key.key_id.clone(),
            &scim.primary_key.bearer_token,
            scim.primary_key.expires_at_secs,
        )
        .map_err(|err| IdentityConfigError::InvalidScimConfig(err.explanation))?;
        gate
    } else {
        ScimBearerGate::new(
            scim.provider_id.clone(),
            pepper,
            scim.primary_key.key_id.clone(),
            &scim.primary_key.bearer_token,
            scim.primary_key.expires_at_secs,
        )
        .map_err(|err| IdentityConfigError::InvalidScimConfig(err.explanation))?
    };
    Ok(ConfiguredScimEndpoint {
        provider_id: scim.provider_id.clone(),
        gate: Arc::new(RwLock::new(gate)),
    })
}

impl LoadedSovereignIdentity {
    pub fn from_config(
        cfg: &SovereignIdentityConfig,
        scope: &CellScope,
        now_secs: u64,
        now_ms: u64,
    ) -> Result<Self, IdentityConfigError> {
        let (service_registry, service_policy) =
            build_service_registry(&cfg.service_grants, scope)?;
        let (providers, discovery_provider_ids) =
            build_provider_registry(&cfg.providers, &service_policy)?;
        let directory = build_directory(cfg, &providers, now_secs, now_ms)?;
        let scim = cfg
            .scim
            .as_ref()
            .map(|scim_cfg| build_scim_endpoint(scim_cfg, &providers))
            .transpose()?;
        Ok(Self {
            registry: Arc::new(RwLock::new(providers)),
            directory: Arc::new(RwLock::new(directory)),
            scim,
            service_registry,
            service_policy,
            strict_directory_users: cfg.strict_directory_users,
            discovery_provider_ids,
        })
    }

    pub fn from_json_str(
        raw: &str,
        scope: &CellScope,
        now_secs: u64,
        now_ms: u64,
    ) -> Result<Self, IdentityConfigError> {
        let cfg = parse_sovereign_identity_config(raw)?;
        Self::from_config(&cfg, scope, now_secs, now_ms)
    }

    #[must_use]
    pub fn registry(&self) -> Arc<RwLock<IdentityProviderRegistry>> {
        Arc::clone(&self.registry)
    }

    #[must_use]
    pub fn directory(&self) -> Arc<RwLock<IdentityDirectory>> {
        Arc::clone(&self.directory)
    }

    #[must_use]
    pub const fn scim(&self) -> Option<&ConfiguredScimEndpoint> {
        self.scim.as_ref()
    }

    #[must_use]
    pub fn service_registry(&self) -> Arc<RwLock<ServiceCapabilityRegistry>> {
        Arc::clone(&self.service_registry)
    }

    #[must_use]
    pub fn service_policy(&self) -> ServiceRolePolicy {
        self.service_policy.clone()
    }

    #[must_use]
    pub const fn strict_directory_users(&self) -> bool {
        self.strict_directory_users
    }

    #[must_use]
    pub fn has_oidc_discovery(&self) -> bool {
        !self.discovery_provider_ids.is_empty()
    }

    #[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
    pub fn fetch_discovered_jwks(&self) -> Result<(), IdentityConfigError> {
        let mut reg = self
            .registry
            .write()
            .map_err(|_poisoned| IdentityConfigError::LockPoisoned)?;
        for provider_id in &self.discovery_provider_ids {
            let _jwks_uri = reg
                .fetch_and_load_discovered_jwks(provider_id)
                .map_err(IdentityConfigError::Provider)?;
        }
        Ok(())
    }

    #[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
    #[must_use]
    pub fn principal_resolver(&self) -> crate::http_server::PrincipalResolver {
        crate::http_server::PrincipalResolver::sovereign(self.registry(), self.directory())
    }
}

pub fn parse_sovereign_identity_config(
    raw: &str,
) -> Result<SovereignIdentityConfig, IdentityConfigError> {
    norn_ir::canonical::parse_json_verbatim(raw.as_bytes()).map_err(|err| {
        IdentityConfigError::StrictJson(format!("identity config must be strict JSON: {err}"))
    })?;
    serde_json::from_str(raw).map_err(|err| {
        IdentityConfigError::InvalidSchema(format!(
            "invalid identity config at line {}, column {}: {err}",
            err.line(),
            err.column()
        ))
    })
}

pub fn parse_sovereign_identity_config_and_zeroize(
    mut raw: String,
) -> Result<SovereignIdentityConfig, IdentityConfigError> {
    let parsed = parse_sovereign_identity_config(&raw);
    zeroize_string(&mut raw);
    parsed
}
