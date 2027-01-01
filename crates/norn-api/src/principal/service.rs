use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, RwLock};

use norn_kernel::authz::ActorKind;

use crate::policy::{LocalActor, SessionBinding};
use crate::principal::{
    MAX_DOMAIN_ROLES, MAX_LIFETIME_SECONDS, RESERVED_HOST_ROLES, TIMER_ROLE, is_reserved_principal,
};
use crate::scope::CellScope;

pub const SERVICE_AUTH_METHODS: &[&str] = &["api_key", "workload_oidc", "client_credentials"];

const FORBIDDEN_SERVICE_ROLE_SEGMENTS: &[&str] = &[
    "owner",
    "admin",
    "approver",
    "approve",
    "approval",
    "keeper",
    "reviewer",
    "superuser",
    "root",
    "human",
];

const FORBIDDEN_SERVICE_ACTION_SEGMENTS: &[&str] = &[
    "approve",
    "approver",
    "approval",
    "accept-review",
    "accept_review",
    "decide",
    "promote",
    "merge",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ServiceAuthMethod {
    ApiKey,
    WorkloadOidc,
    ClientCredentials,
}

impl ServiceAuthMethod {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ApiKey => "api_key",
            Self::WorkloadOidc => "workload_oidc",
            Self::ClientCredentials => "client_credentials",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "api_key" => Some(Self::ApiKey),
            "workload_oidc" => Some(Self::WorkloadOidc),
            "client_credentials" => Some(Self::ClientCredentials),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceGrantStatus {
    Active,
    Revoked { revoked_at_secs: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceGrantError {
    InvalidSubject,
    ReservedPrincipal,
    InvalidScope,
    InvalidIssuer,
    EmptyRoles,
    TooManyRoles,
    InvalidRole(String),
    ForbiddenServiceRole(String),
    ForbiddenApprovalAction(String),
    EmptyAuthMethods,
    InvalidTtl,
    DuplicateGrant,
}

impl fmt::Display for ServiceGrantError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSubject => f.write_str("invalid service subject"),
            Self::ReservedPrincipal => f.write_str("reserved service principal cannot be granted"),
            Self::InvalidScope => f.write_str("invalid org or environment scope"),
            Self::InvalidIssuer => f.write_str("invalid service issuer"),
            Self::EmptyRoles => f.write_str("service grant must allow at least one machine role"),
            Self::TooManyRoles => f.write_str("service grant exceeds maximum role count"),
            Self::InvalidRole(role) => write!(f, "invalid service domain role `{role}`"),
            Self::ForbiddenServiceRole(role) => {
                write!(f, "role `{role}` is forbidden for service principals")
            }
            Self::ForbiddenApprovalAction(action) => {
                write!(f, "action `{action}` is forbidden for service principals")
            }
            Self::EmptyAuthMethods => {
                f.write_str("service grant must allow at least one authentication method")
            }
            Self::InvalidTtl => f.write_str("service grant TTL out of bounds"),
            Self::DuplicateGrant => f.write_str("duplicate service capability grant"),
        }
    }
}

impl std::error::Error for ServiceGrantError {}

#[must_use]
pub fn is_valid_service_role_syntax(role: &str) -> bool {
    let bytes = role.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    bytes.len() <= 128
        && first.is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[must_use]
pub fn is_forbidden_service_role(role: &str) -> bool {
    let lowered = role.to_ascii_lowercase();
    if RESERVED_HOST_ROLES.contains(&lowered.as_str())
        || lowered == TIMER_ROLE
        || lowered == "guest"
        || lowered.starts_with("norn.")
    {
        return true;
    }
    lowered
        .split(['.', '_', '-'])
        .any(|segment| FORBIDDEN_SERVICE_ROLE_SEGMENTS.contains(&segment))
}

#[must_use]
pub fn is_forbidden_service_action(action_id: &str) -> bool {
    let trimmed = action_id.trim();
    if trimmed.is_empty()
        || trimmed != action_id
        || trimmed.contains('*')
        || trimmed.bytes().any(|byte| byte.is_ascii_control())
    {
        return true;
    }
    let lowered = trimmed.to_ascii_lowercase();
    if lowered.starts_with("norn.") {
        return true;
    }
    lowered.split(['.', '/']).any(|segment| {
        FORBIDDEN_SERVICE_ACTION_SEGMENTS.contains(&segment)
            || segment
                .split(['_', '-'])
                .any(|part| FORBIDDEN_SERVICE_ACTION_SEGMENTS.contains(&part))
    })
}

fn valid_exact_identifier(value: &str, max_len: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && value.trim() == value
        && value != "*"
        && !value
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceCapabilitySpec {
    pub subject: String,
    pub issuer: Option<String>,
    pub org_id: String,
    pub environment_id: Option<String>,
    pub allowed_roles: BTreeSet<String>,
    pub allowed_actions: BTreeSet<String>,
    pub allowed_auth_methods: BTreeSet<ServiceAuthMethod>,
    pub max_token_ttl_secs: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ServiceCapabilityGrant {
    subject: String,
    issuer: Option<String>,
    org_id: String,
    environment_id: Option<String>,
    allowed_roles: BTreeSet<String>,
    allowed_actions: BTreeSet<String>,
    allowed_auth_methods: BTreeSet<ServiceAuthMethod>,
    max_token_ttl_secs: u64,
    status: ServiceGrantStatus,
    revocation_epoch: u64,
    min_token_iat_secs: u64,
}

impl ServiceCapabilityGrant {
    pub fn admit(spec: ServiceCapabilitySpec) -> Result<Self, ServiceGrantError> {
        let bare_subject = spec
            .subject
            .strip_prefix("service:")
            .unwrap_or(spec.subject.as_str());
        if !valid_exact_identifier(bare_subject, 128) || bare_subject.contains(':') {
            return Err(ServiceGrantError::InvalidSubject);
        }
        let canonical = format!("service:{bare_subject}");
        if is_reserved_principal(&canonical) {
            return Err(ServiceGrantError::ReservedPrincipal);
        }
        if !valid_exact_identifier(&spec.org_id, 128) {
            return Err(ServiceGrantError::InvalidScope);
        }
        if let Some(env) = spec.environment_id.as_deref()
            && !valid_exact_identifier(env, 64)
        {
            return Err(ServiceGrantError::InvalidScope);
        }
        if let Some(issuer) = spec.issuer.as_deref()
            && !valid_exact_identifier(issuer, 512)
        {
            return Err(ServiceGrantError::InvalidIssuer);
        }
        if spec.allowed_roles.is_empty() {
            return Err(ServiceGrantError::EmptyRoles);
        }
        if spec.allowed_roles.len() > MAX_DOMAIN_ROLES {
            return Err(ServiceGrantError::TooManyRoles);
        }
        for role in &spec.allowed_roles {
            if !is_valid_service_role_syntax(role) {
                return Err(ServiceGrantError::InvalidRole(role.clone()));
            }
            if is_forbidden_service_role(role) {
                return Err(ServiceGrantError::ForbiddenServiceRole(role.clone()));
            }
        }
        for action in &spec.allowed_actions {
            if is_forbidden_service_action(action) {
                return Err(ServiceGrantError::ForbiddenApprovalAction(action.clone()));
            }
        }
        if spec.allowed_auth_methods.is_empty() {
            return Err(ServiceGrantError::EmptyAuthMethods);
        }
        if spec.max_token_ttl_secs == 0 || spec.max_token_ttl_secs > MAX_LIFETIME_SECONDS {
            return Err(ServiceGrantError::InvalidTtl);
        }
        Ok(Self {
            subject: bare_subject.to_owned(),
            issuer: spec.issuer,
            org_id: spec.org_id,
            environment_id: spec.environment_id,
            allowed_roles: spec.allowed_roles,
            allowed_actions: spec.allowed_actions,
            allowed_auth_methods: spec.allowed_auth_methods,
            max_token_ttl_secs: spec.max_token_ttl_secs,
            status: ServiceGrantStatus::Active,
            revocation_epoch: 0,
            min_token_iat_secs: 0,
        })
    }

    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    #[must_use]
    pub fn canonical_subject(&self) -> String {
        format!("service:{}", self.subject)
    }

    #[must_use]
    pub fn issuer(&self) -> Option<&str> {
        self.issuer.as_deref()
    }

    #[must_use]
    pub fn org_id(&self) -> &str {
        &self.org_id
    }

    #[must_use]
    pub fn environment_id(&self) -> Option<&str> {
        self.environment_id.as_deref()
    }

    #[must_use]
    pub const fn allowed_roles(&self) -> &BTreeSet<String> {
        &self.allowed_roles
    }

    #[must_use]
    pub const fn allowed_actions(&self) -> &BTreeSet<String> {
        &self.allowed_actions
    }

    #[must_use]
    pub const fn allowed_auth_methods(&self) -> &BTreeSet<ServiceAuthMethod> {
        &self.allowed_auth_methods
    }

    #[must_use]
    pub const fn max_token_ttl_secs(&self) -> u64 {
        self.max_token_ttl_secs
    }

    #[must_use]
    pub const fn status(&self) -> ServiceGrantStatus {
        self.status
    }

    #[must_use]
    pub const fn revocation_epoch(&self) -> u64 {
        self.revocation_epoch
    }

    #[must_use]
    pub const fn min_token_iat_secs(&self) -> u64 {
        self.min_token_iat_secs
    }

    pub fn revoke(&mut self, at_secs: u64) {
        self.status = ServiceGrantStatus::Revoked {
            revoked_at_secs: at_secs,
        };
        self.revocation_epoch = self.revocation_epoch.saturating_add(1);
        self.min_token_iat_secs = self.min_token_iat_secs.max(at_secs.saturating_add(1));
    }

    #[must_use]
    pub fn permits_action(&self, action_id: &str) -> bool {
        self.status == ServiceGrantStatus::Active
            && !is_forbidden_service_action(action_id)
            && !self.allowed_actions.is_empty()
            && self.allowed_actions.contains(action_id)
    }

    #[must_use]
    pub(crate) fn authorizes_token(
        &self,
        issuer: &str,
        scope: &CellScope,
        method: ServiceAuthMethod,
        domain_roles: &[String],
        iat: u64,
        exp: u64,
    ) -> bool {
        if self.status != ServiceGrantStatus::Active {
            return false;
        }
        if iat < self.min_token_iat_secs {
            return false;
        }
        let Some(ttl) = exp.checked_sub(iat) else {
            return false;
        };
        if ttl > self.max_token_ttl_secs {
            return false;
        }
        if self
            .issuer
            .as_deref()
            .is_some_and(|expected| expected != issuer)
        {
            return false;
        }
        if self.org_id != scope.org_id {
            return false;
        }
        if self
            .environment_id
            .as_deref()
            .is_some_and(|expected| expected != scope.environment_id)
        {
            return false;
        }
        if !self.allowed_auth_methods.contains(&method) {
            return false;
        }
        domain_roles
            .iter()
            .all(|role| self.allowed_roles.contains(role) && !is_forbidden_service_role(role))
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ServiceCapabilityRegistry {
    grants: BTreeMap<(Option<String>, String), ServiceCapabilityGrant>,
    revoked_subjects: BTreeMap<String, u64>,
}

impl ServiceCapabilityRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn into_shared(self) -> Arc<RwLock<Self>> {
        Arc::new(RwLock::new(self))
    }

    pub fn admit(&mut self, grant: ServiceCapabilityGrant) -> Result<(), ServiceGrantError> {
        let key = (grant.issuer.clone(), grant.subject.clone());
        if self.grants.contains_key(&key) {
            return Err(ServiceGrantError::DuplicateGrant);
        }
        self.grants.insert(key, grant);
        Ok(())
    }

    pub fn revoke_subject(&mut self, subject: &str, at_secs: u64) {
        let bare = subject.strip_prefix("service:").unwrap_or(subject);
        let entry = self
            .revoked_subjects
            .entry(bare.to_owned())
            .or_insert(at_secs);
        *entry = (*entry).max(at_secs);
        for ((_, grant_subject), grant) in &mut self.grants {
            if grant_subject == bare {
                grant.revoke(at_secs);
            }
        }
    }

    #[must_use]
    pub fn is_subject_revoked(&self, subject: &str) -> bool {
        let bare = subject.strip_prefix("service:").unwrap_or(subject);
        self.revoked_subjects.contains_key(bare)
    }

    #[must_use]
    pub fn find_grant(&self, issuer: &str, subject: &str) -> Option<&ServiceCapabilityGrant> {
        let bare = subject.strip_prefix("service:").unwrap_or(subject);
        self.grants
            .get(&(Some(issuer.to_owned()), bare.to_owned()))
            .or_else(|| self.grants.get(&(None, bare.to_owned())))
    }

    fn unique_grant_for_subject(&self, subject: &str) -> Option<&ServiceCapabilityGrant> {
        let bare = subject.strip_prefix("service:").unwrap_or(subject);
        let mut iter = self
            .grants
            .iter()
            .filter(|((_, grant_subject), _)| grant_subject == bare)
            .map(|(_, grant)| grant);
        let first = iter.next()?;
        if iter.next().is_some() {
            return None;
        }
        Some(first)
    }

    #[must_use]
    pub fn permits_live_session(&self, actor: &LocalActor) -> bool {
        if actor.actor_kind != ActorKind::Service {
            return true;
        }
        if self.is_subject_revoked(&actor.user_id) {
            return false;
        }
        if let Some(binding) = actor.session_binding() {
            let Some(issuer) = binding.issuer() else {
                return false;
            };
            let Some(grant) = self.find_grant(issuer, &actor.user_id) else {
                return false;
            };
            return grant.status == ServiceGrantStatus::Active
                && grant.revocation_epoch == binding.revocation_epoch()
                && binding.token_iat_secs() >= grant.min_token_iat_secs;
        }
        let bare = actor
            .user_id
            .strip_prefix("service:")
            .unwrap_or(&actor.user_id);
        let mut found = false;
        for ((_, grant_subject), grant) in &self.grants {
            if grant_subject == bare {
                found = true;
                if grant.status != ServiceGrantStatus::Active {
                    return false;
                }
            }
        }
        found || actor.auth_method.as_deref() == Some("api_key")
    }

    #[must_use]
    pub fn permits_live_action(&self, actor: &LocalActor, action_id: &str) -> bool {
        if actor.actor_kind != ActorKind::Service {
            return true;
        }
        if is_forbidden_service_action(action_id) || self.is_subject_revoked(&actor.user_id) {
            return false;
        }
        if let Some(binding) = actor.session_binding() {
            let Some(issuer) = binding.issuer() else {
                return false;
            };
            let Some(grant) = self.find_grant(issuer, &actor.user_id) else {
                return false;
            };
            return grant.status == ServiceGrantStatus::Active
                && grant.revocation_epoch == binding.revocation_epoch()
                && binding.token_iat_secs() >= grant.min_token_iat_secs
                && grant.permits_action(action_id);
        }
        self.unique_grant_for_subject(&actor.user_id)
            .is_some_and(|grant| grant.permits_action(action_id))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ServiceTokenContext<'a> {
    pub issuer: &'a str,
    pub subject: &'a str,
    pub scope: &'a CellScope,
    pub method: ServiceAuthMethod,
    pub domain_roles: &'a [String],
    pub iat: u64,
    pub exp: u64,
}

#[derive(Clone, Default)]
pub enum ServiceRolePolicy {
    #[default]
    DenyAll,
    Allowlisted(Arc<RwLock<ServiceCapabilityRegistry>>),
}

impl fmt::Debug for ServiceRolePolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DenyAll => f.write_str("ServiceRolePolicy::DenyAll"),
            Self::Allowlisted(_) => f.write_str("ServiceRolePolicy::Allowlisted(..)"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ServiceTokenAuth {
    Denied,
    Unbound,
    Bound(SessionBinding),
}

impl ServiceRolePolicy {
    #[must_use]
    pub const fn allowlisted(registry: Arc<RwLock<ServiceCapabilityRegistry>>) -> Self {
        Self::Allowlisted(registry)
    }

    #[must_use]
    pub fn authorizes_service(&self, ctx: &ServiceTokenContext<'_>) -> bool {
        !matches!(
            self.authorize_service_binding(ctx),
            ServiceTokenAuth::Denied
        )
    }

    #[must_use]
    pub(crate) fn authorize_service_binding(
        &self,
        ctx: &ServiceTokenContext<'_>,
    ) -> ServiceTokenAuth {
        match self {
            Self::DenyAll => {
                if ctx.method == ServiceAuthMethod::ApiKey && ctx.domain_roles.is_empty() {
                    ServiceTokenAuth::Unbound
                } else {
                    ServiceTokenAuth::Denied
                }
            }
            Self::Allowlisted(shared) => {
                let Ok(registry) = shared.read() else {
                    return ServiceTokenAuth::Denied;
                };
                if registry.is_subject_revoked(ctx.subject) {
                    return ServiceTokenAuth::Denied;
                }
                if let Some(grant) = registry.find_grant(ctx.issuer, ctx.subject) {
                    if grant.authorizes_token(
                        ctx.issuer,
                        ctx.scope,
                        ctx.method,
                        ctx.domain_roles,
                        ctx.iat,
                        ctx.exp,
                    ) {
                        ServiceTokenAuth::Bound(SessionBinding::service(
                            ctx.issuer.to_owned(),
                            grant.revocation_epoch(),
                            ctx.iat,
                        ))
                    } else {
                        ServiceTokenAuth::Denied
                    }
                } else if ctx.method == ServiceAuthMethod::ApiKey && ctx.domain_roles.is_empty() {
                    ServiceTokenAuth::Unbound
                } else {
                    ServiceTokenAuth::Denied
                }
            }
        }
    }

    #[must_use]
    pub fn permits_live_session(&self, actor: &LocalActor) -> bool {
        if actor.actor_kind != ActorKind::Service {
            return true;
        }
        match self {
            Self::DenyAll => true,
            Self::Allowlisted(shared) => shared
                .read()
                .is_ok_and(|registry| registry.permits_live_session(actor)),
        }
    }

    #[must_use]
    pub fn permits_live_action(&self, actor: &LocalActor, action_id: &str) -> bool {
        if actor.actor_kind != ActorKind::Service {
            return true;
        }
        if is_forbidden_service_action(action_id) {
            return false;
        }
        match self {
            Self::DenyAll => false,
            Self::Allowlisted(shared) => shared
                .read()
                .is_ok_and(|registry| registry.permits_live_action(actor, action_id)),
        }
    }
}
