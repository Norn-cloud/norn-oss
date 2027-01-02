use std::collections::BTreeMap;

use norn_ir::Keyed as _;
use norn_ir::ObjectTypeName;
use norn_ir::entitlement::Entitlement;

#[cfg(feature = "cedar")]
use crate::scope_core::{ScopeDimension, ScopeDimensions, ScopeNamespace, collect_dimensions};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActorKind {
    User,
    Agent,
    System,
    Service,
}

impl ActorKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
            Self::System => "system",
            Self::Service => "service",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "user" => Some(Self::User),
            "agent" => Some(Self::Agent),
            "system" => Some(Self::System),
            "service" => Some(Self::Service),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopeKey {
    pub org: String,
    pub tenant: Option<String>,
    pub workspace: Option<String>,
    pub environment: Option<String>,
    pub business_unit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntitlementInput {
    pub entitlement: Entitlement,
    pub scope: ScopeKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntitlementCatalog {
    pub resource_actions: BTreeMap<ObjectTypeName, Vec<String>>,
}

impl EntitlementCatalog {
    #[cfg(feature = "cedar")]
    #[must_use]
    pub fn from_projection(projection: &norn_projections::CedarSchemaProjection) -> Self {
        let resource_actions = projection
            .object_types
            .iter()
            .filter(|object_type| !object_type.as_str().starts_with("norn."))
            .map(|object_type| {
                let mut action_ids: std::collections::BTreeSet<_> = projection
                    .resource_actions
                    .get(object_type)
                    .into_iter()
                    .flatten()
                    .filter(|action_id| !action_id.starts_with("norn."))
                    .cloned()
                    .collect();
                action_ids.insert("norn.read".to_owned());
                (object_type.clone(), action_ids.into_iter().collect())
            })
            .keyed();
        Self { resource_actions }
    }
}

#[cfg(feature = "cedar")]
impl ScopeKey {
    fn scope_dimensions(&self) -> ScopeDimensions<&str> {
        ScopeDimensions {
            org: self.org.as_str(),
            namespace: ScopeNamespace {
                tenant: self.tenant.as_deref(),
                workspace: self.workspace.as_deref(),
            },
            environment: self.environment.as_deref(),
            business_unit: self.business_unit.as_deref(),
        }
    }

    pub(crate) fn core_dimensions(&self) -> Vec<(ScopeDimension, &str)> {
        collect_dimensions(self.scope_dimensions())
    }

    pub(crate) fn dimensions(&self) -> impl Iterator<Item = (&'static str, &str)> {
        collect_dimensions(self.scope_dimensions())
            .into_iter()
            .map(|(dimension, value)| (ScopeDimension::label(dimension), value))
    }

    #[cfg(test)]
    pub(crate) fn optional_dimensions(&self) -> [(&'static str, Option<&str>); 4] {
        [
            (ScopeDimension::Tenant.label(), self.tenant.as_deref()),
            (ScopeDimension::Workspace.label(), self.workspace.as_deref()),
            (
                ScopeDimension::Environment.label(),
                self.environment.as_deref(),
            ),
            (
                ScopeDimension::BusinessUnit.label(),
                self.business_unit.as_deref(),
            ),
        ]
    }

    pub(crate) fn is_exact(&self) -> bool {
        self.dimensions().all(|(_, value)| is_exact_value(value))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommitBinding {
    pub action_id: String,
    pub resource_kind: String,
    pub resource_id: String,
    pub artifact_version: Option<String>,
    pub policy_id: String,
    pub policy_version: String,
    pub resource_version: String,
    pub authorization_epoch: String,
    pub evaluated_at_logical_time: String,
}

#[cfg(feature = "cedar")]
impl CommitBinding {
    pub(crate) fn required(&self) -> [(&'static str, &str); 8] {
        [
            ("action", self.action_id.as_str()),
            ("resourceKind", self.resource_kind.as_str()),
            ("resourceId", self.resource_id.as_str()),
            ("policyId", self.policy_id.as_str()),
            ("policyVersion", self.policy_version.as_str()),
            ("resourceVersion", self.resource_version.as_str()),
            ("epoch", self.authorization_epoch.as_str()),
            ("evaluatedAt", self.evaluated_at_logical_time.as_str()),
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityGrant {
    pub subject_id: String,
    pub actor_kind: ActorKind,
    pub agent_session_id: Option<String>,
    pub scope: Option<ScopeKey>,
    pub capabilities: Vec<String>,
    pub binding: Option<CommitBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntityRef {
    Actor(String),
    Object { object_type: String, id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrValue {
    Bool(bool),
    Long(i64),
    String(String),
    Entity(EntityRef),
    Set(Vec<AttrValue>),
    Record(BTreeMap<String, AttrValue>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrincipalInput {
    pub subject_id: String,
    pub actor_kind: ActorKind,
    pub agent_session_id: Option<String>,
    pub roles: Vec<String>,
    pub attributes: BTreeMap<String, AttrValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceInput {
    pub object_type: String,
    pub id: String,
    pub scope: ScopeKey,
    pub attributes: BTreeMap<String, AttrValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delegation {
    Direct,
    Biscuit(String),
}

#[doc = r#"```compile_fail,E0451
use norn_authz::{ActorKind, PrincipalInput, VerifiedPrincipal};
let input = PrincipalInput {
    subject_id: "service:key".into(),
    actor_kind: ActorKind::User,
    agent_session_id: None,
    roles: Vec::new(),
    attributes: Default::default(),
};
let _ = VerifiedPrincipal { input };
```"#]
#[doc = r"```compile_fail,E0599
use norn_authz::{PrincipalInput, VerifiedPrincipal};
fn unchecked(input: PrincipalInput) -> VerifiedPrincipal {
    VerifiedPrincipal::from_input(input)
}
```"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPrincipal {
    input: PrincipalInput,
}

impl VerifiedPrincipal {
    #[must_use]
    pub fn verify(input: PrincipalInput) -> Option<Self> {
        if !is_exact_value(&input.subject_id)
            || input
                .agent_session_id
                .as_deref()
                .is_some_and(|session| !is_exact_value(session))
            || !input.roles.iter().all(|role| is_exact_value(role))
            || input.attributes.contains_key("scope")
            || input.attributes.contains_key("entitlement_kinds")
        {
            return None;
        }
        if let Some((prefix, subject)) = input.subject_id.split_once(':')
            && let Some(kind) = ActorKind::parse(prefix)
            && (kind != input.actor_kind || !is_exact_value(subject))
        {
            return None;
        }
        for name in ["id", "subject_id", "verified_subject"] {
            if let Some(value) = input.attributes.get(name)
                && !matches!(value, AttrValue::String(subject) if subject == &input.subject_id)
            {
                return None;
            }
        }
        Some(Self { input })
    }

    #[must_use]
    pub const fn kind(&self) -> ActorKind {
        self.input.actor_kind
    }

    #[must_use]
    pub fn subject(&self) -> &str {
        &self.input.subject_id
    }

    #[must_use]
    pub const fn input(&self) -> &PrincipalInput {
        &self.input
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnboundProfile {
    MarkingDecision,
    HostedRead,
    HostedAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    Bound(Box<CommitBinding>),
    Unbound(UnboundProfile),
}

#[doc = r#"```compile_fail,E0451
use norn_authz::{
    AccessRequest, ActorKind, Binding, Delegation, PrincipalInput, ResourceInput, ScopeKey,
    UnboundProfile,
};
let scope = ScopeKey {
    org: "o".into(),
    tenant: None,
    workspace: None,
    environment: None,
    business_unit: None,
};
let _ = AccessRequest {
    principal: PrincipalInput {
        subject_id: "service:key".into(),
        actor_kind: ActorKind::User,
        agent_session_id: None,
        roles: Vec::new(),
        attributes: Default::default(),
    },
    scope: Some(scope.clone()),
    capability: "norn.read".into(),
    action_id: "norn.read".into(),
    resource: ResourceInput {
        object_type: "a.b.C".into(),
        id: "1".into(),
        scope,
        attributes: Default::default(),
    },
    context: Default::default(),
    binding: Binding::Unbound(UnboundProfile::HostedRead),
    delegation: Delegation::Direct,
};
```"#]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessRequest {
    pub(crate) principal: PrincipalInput,
    pub(crate) scope: Option<ScopeKey>,
    pub(crate) capability: String,
    pub(crate) action_id: String,
    pub(crate) resource: ResourceInput,
    pub(crate) context: BTreeMap<String, AttrValue>,
    pub(crate) binding: Binding,
    pub(crate) delegation: Delegation,
}

impl AccessRequest {
    #[must_use]
    pub fn new(
        principal: &VerifiedPrincipal,
        scope: Option<ScopeKey>,
        capability: impl Into<String>,
        action_id: impl Into<String>,
        resource: ResourceInput,
        context: BTreeMap<String, AttrValue>,
        binding: Binding,
    ) -> Self {
        Self {
            principal: principal.input.clone(),
            scope,
            capability: capability.into(),
            action_id: action_id.into(),
            resource,
            context,
            binding,
            delegation: Delegation::Direct,
        }
    }

    #[must_use]
    pub fn with_delegation(mut self, delegation: Delegation) -> Self {
        self.delegation = delegation;
        self
    }

    #[must_use]
    pub fn with_physical_scope(mut self, scope: ScopeKey) -> Self {
        self.resource.scope = scope.clone();
        self.scope = Some(scope);
        self
    }

    #[must_use]
    pub const fn principal(&self) -> &PrincipalInput {
        &self.principal
    }

    #[must_use]
    pub const fn scope(&self) -> Option<&ScopeKey> {
        self.scope.as_ref()
    }

    #[must_use]
    pub fn capability(&self) -> &str {
        &self.capability
    }

    #[must_use]
    pub fn action_id(&self) -> &str {
        &self.action_id
    }

    #[must_use]
    pub const fn resource(&self) -> &ResourceInput {
        &self.resource
    }

    pub const fn resource_mut(&mut self) -> &mut ResourceInput {
        &mut self.resource
    }

    #[must_use]
    pub const fn context(&self) -> &BTreeMap<String, AttrValue> {
        &self.context
    }

    #[must_use]
    pub fn binding(&self) -> Option<&CommitBinding> {
        match &self.binding {
            Binding::Bound(binding) => Some(binding.as_ref()),
            Binding::Unbound(_) => None,
        }
    }

    #[must_use]
    pub const fn unbound_profile(&self) -> Option<UnboundProfile> {
        match &self.binding {
            Binding::Bound(_) => None,
            Binding::Unbound(profile) => Some(*profile),
        }
    }

    #[must_use]
    pub const fn delegation(&self) -> &Delegation {
        &self.delegation
    }
}

pub(crate) fn is_exact_value(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty() && trimmed != "*"
}
