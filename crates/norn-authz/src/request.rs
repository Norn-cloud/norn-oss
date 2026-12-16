#![doc = " Norn-typed PDP inputs. No `cedar-policy` type crosses the"]
#![doc = " crate boundary: shells and the kernel build these plain values and the PDP"]
#![doc = " lowers them to Cedar entities, context, and requests."]

use std::collections::BTreeMap;

use norn_ir::ObjectTypeName;
use norn_ir::entitlement::Entitlement;

#[cfg(feature = "cedar")]
use crate::scope_core::{ScopeDimension, ScopeDimensions, ScopeNamespace, collect_dimensions};

#[doc = " The closed set of actor kinds."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActorKind {
    #[doc = " A human user."]
    User,
    #[doc = " An AI agent acting for a principal."]
    Agent,
    #[doc = " The platform itself."]
    System,
    #[doc = " A deterministic service."]
    Service,
}

impl ActorKind {
    #[doc = " The wire string."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
            Self::System => "system",
            Self::Service => "service",
        }
    }

    #[doc = " Parse the wire string; `None` for anything outside the closed set."]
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

#[doc = " The kernel's five-dimension scope key. Every value is exact: an absent"]
#[doc = " dimension matches only an absent dimension; empty and `*` are rejected."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopeKey {
    #[doc = " Organization; required."]
    pub org: String,
    #[doc = " Tenant."]
    pub tenant: Option<String>,
    #[doc = " Workspace."]
    pub workspace: Option<String>,
    #[doc = " Environment."]
    pub environment: Option<String>,
    #[doc = " Business unit."]
    pub business_unit: Option<String>,
}

#[doc = " One entitlement row and the exact physical cell scope in which it was"]
#[doc = " observed. Entitlement metadata itself remains portable in `norn-ir`."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntitlementInput {
    #[doc = " Canonical entitlement row."]
    pub entitlement: Entitlement,
    #[doc = " Exact five-dimension Norn scope supplied by the trusted snapshot."]
    pub scope: ScopeKey,
}

#[doc = " The admitted business catalog against which Core generic rules expand."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntitlementCatalog {
    #[doc = " Exact eligible action ids grouped by admitted business resource type."]
    #[doc = " `ActionIR` entries already include each declared target and subtype;"]
    #[doc = " `norn.read` is added for every admitted resource type."]
    pub resource_actions: BTreeMap<ObjectTypeName, Vec<String>>,
}

impl EntitlementCatalog {
    #[doc = " Build the entitlement catalog from a Cedar projection. Host actions"]
    #[doc = " in the reserved `norn.*` namespace (admin, observation,"]
    #[doc = " definition, delegation, and membership operations) are excluded;"]
    #[doc = " `norn.read` is included explicitly for every business type."]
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
            .collect();
        Self { resource_actions }
    }
}

#[cfg(feature = "cedar")]
impl ScopeKey {
    #[doc = " `(attribute, value)` for every present dimension, `org` first."]
    pub(crate) fn dimensions(&self) -> impl Iterator<Item = (&'static str, &str)> {
        collect_dimensions(ScopeDimensions {
            org: self.org.as_str(),
            namespace: ScopeNamespace {
                tenant: self.tenant.as_deref(),
                workspace: self.workspace.as_deref(),
            },
            environment: self.environment.as_deref(),
            business_unit: self.business_unit.as_deref(),
        })
        .into_iter()
        .map(|(dimension, value)| (dimension.label(), value))
    }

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

    #[doc = " Whether every present value is one exact, non-wildcard value."]
    pub(crate) fn is_exact(&self) -> bool {
        is_exact_value(&self.org)
            && self
                .optional_dimensions()
                .iter()
                .all(|(_, value)| value.is_none_or(is_exact_value))
    }
}

#[doc = " Commit-time binding of a capability grant to one action on one resource"]
#[doc = " under one policy version, authorization epoch, and logical time. Values"]
#[doc = " compare exactly (numbers are carried as their decimal text)."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommitBinding {
    #[doc = " Action id; must equal [`AccessRequest::action_id()`]."]
    pub action_id: String,
    #[doc = " Resource kind: the resource's object type; must equal"]
    #[doc = " [`ResourceInput::object_type`]."]
    pub resource_kind: String,
    #[doc = " Resource id; must equal [`ResourceInput::id`]."]
    pub resource_id: String,
    #[doc = " Artifact version of the resource, when it has one."]
    pub artifact_version: Option<String>,
    #[doc = " Policy identity."]
    pub policy_id: String,
    #[doc = " Policy version."]
    pub policy_version: String,
    #[doc = " Resource version."]
    pub resource_version: String,
    #[doc = " Authorization epoch."]
    pub authorization_epoch: String,
    #[doc = " Logical time the policy was evaluated at."]
    pub evaluated_at_logical_time: String,
}

#[cfg(feature = "cedar")]
impl CommitBinding {
    #[doc = " `(attribute, value)` for every required member."]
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

#[doc = " One scoped capability grant: the capability conjunct of the AND rule."]
#[doc = " Grants require exact matches (subject, actor"]
#[doc = " kind, agent session, all five scope dimensions, optional commit binding,"]
#[doc = " capability membership; `None` is never a wildcard)."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityGrant {
    #[doc = " Exact subject id."]
    pub subject_id: String,
    #[doc = " Exact actor kind."]
    pub actor_kind: ActorKind,
    #[doc = " Exact agent session; `None` matches only a session-less request."]
    pub agent_session_id: Option<String>,
    #[doc = " Exact scope; a grant without a scope never matches."]
    pub scope: Option<ScopeKey>,
    #[doc = " Granted capabilities; at least one."]
    pub capabilities: Vec<String>,
    #[doc = " Commit binding; `None` matches only an unbound request."]
    pub binding: Option<CommitBinding>,
}

#[doc = " A reference to an entity in a Cedar attribute value."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntityRef {
    #[doc = " A principal (`Norn::Actor`)."]
    Actor(String),
    #[doc = " An object of an `EntityIR` v2 object type (`a.b.C`)."]
    Object {
        #[doc = " The object type name."]
        object_type: String,
        #[doc = " The object id."]
        id: String,
    },
}

#[doc = " A typed attribute or context value. A link role with cardinality one is"]
#[doc = " an [`AttrValue::Entity`]; with cardinality many, an [`AttrValue::Set`] of"]
#[doc = " entities (the caller knows the `EntityIR` cardinality; the schema checks"]
#[doc = " it)."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrValue {
    #[doc = " Boolean."]
    Bool(bool),
    #[doc = " 64-bit integer."]
    Long(i64),
    #[doc = " String."]
    String(String),
    #[doc = " Entity reference."]
    Entity(EntityRef),
    #[doc = " Set."]
    Set(Vec<AttrValue>),
    #[doc = " Record."]
    Record(BTreeMap<String, AttrValue>),
}

#[doc = " The acting principal. It is materialized for the request scope: its"]
#[doc = " `scope` attribute is the request scope, so its scope binding comes from"]
#[doc = " the capability conjunct (a grant must match the request scope exactly)."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrincipalInput {
    #[doc = " Exact subject id."]
    pub subject_id: String,
    #[doc = " Actor kind."]
    pub actor_kind: ActorKind,
    #[doc = " Agent session, for agents acting in a session."]
    pub agent_session_id: Option<String>,
    #[doc = " Role ids the principal holds in the request scope."]
    pub roles: Vec<String>,
    #[doc = " Further attributes (principal-side link roles); `scope` is reserved."]
    pub attributes: BTreeMap<String, AttrValue>,
}

#[doc = " The resource acted on."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceInput {
    #[doc = " `EntityIR` v2 object type (`a.b.C`)."]
    pub object_type: String,
    #[doc = " Object id."]
    pub id: String,
    #[doc = " The scope the object lives in."]
    pub scope: ScopeKey,
    #[doc = " Further attributes (link roles, scalars); `scope` is reserved."]
    pub attributes: BTreeMap<String, AttrValue>,
}

#[doc = " The delegation slot of the AND rule. Until Biscuit lands"]
#[doc = " only a direct principal passes; any"]
#[doc = " presented token denies."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delegation {
    #[doc = " The principal acts directly (no delegated token)."]
    Direct,
    #[doc = " A Biscuit token was presented. Denied until Biscuit verification exists."]
    Biscuit(String),
}

#[doc = " A principal the authentication boundary verified (P7, Z7). Its fields are"]
#[doc = " private: a host obtains one only from its token verifier or trusted"]
#[doc = " principal mapper, through [`VerifiedPrincipal::new`], and an"]
#[doc = " [`AccessRequest`] can be built only from one. The actor kind is the"]
#[doc = " token's, never a host default."]
#[doc = ""]
#[doc = " ```compile_fail,E0451"]
#[doc = " // A principal cannot be assembled as a struct literal outside the boundary."]
#[doc = " use norn_authz::{ActorKind, PrincipalInput, VerifiedPrincipal};"]
#[doc = " let input = PrincipalInput {"]
#[doc = "     subject_id: \"service:key\".into(),"]
#[doc = "     actor_kind: ActorKind::User,"]
#[doc = "     agent_session_id: None,"]
#[doc = "     roles: Vec::new(),"]
#[doc = "     attributes: Default::default(),"]
#[doc = " };"]
#[doc = " let _ = VerifiedPrincipal { input };"]
#[doc = " ```"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPrincipal {
    input: PrincipalInput,
}

impl VerifiedPrincipal {
    #[doc = " The auth-boundary constructor: the subject, kind, session, roles and"]
    #[doc = " attributes a verifier established for one request."]
    #[must_use]
    pub fn new(
        subject_id: impl Into<String>,
        actor_kind: ActorKind,
        agent_session_id: Option<String>,
        roles: Vec<String>,
        attributes: BTreeMap<String, AttrValue>,
    ) -> Self {
        Self::from_input(PrincipalInput {
            subject_id: subject_id.into(),
            actor_kind,
            agent_session_id,
            roles,
            attributes,
        })
    }

    #[doc = " [`Self::new`] from a principal input the boundary already mapped."]
    #[must_use]
    pub const fn from_input(input: PrincipalInput) -> Self {
        Self { input }
    }

    #[doc = " The actor kind the token carried."]
    #[must_use]
    pub const fn kind(&self) -> ActorKind {
        self.input.actor_kind
    }

    #[doc = " The exact subject id."]
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.input.subject_id
    }

    #[doc = " The PDP input for this principal."]
    #[must_use]
    pub const fn input(&self) -> &PrincipalInput {
        &self.input
    }
}

#[doc = " The complete list of decisions made without commit binding (P7)."]
#[doc = " Shrink-only: a new unbound decision kind is a reviewed edit here."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnboundProfile {
    #[doc = " A marking reveal or declassification decision."]
    MarkingDecision,
    #[doc = " A hosted read or disclosure decision."]
    HostedRead,
    #[doc = " A hosted action, run or step decision checked before its commit."]
    HostedAction,
}

#[doc = " Whether a request is bound to one commit; \"no binding\" is a decision,"]
#[doc = " never a default."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    #[doc = " Bound to one commit's action, resource, policy version and epoch."]
    Bound(Box<CommitBinding>),
    #[doc = " Decided without commit binding, under one declared profile."]
    Unbound(UnboundProfile),
}

#[doc = " One authorization request. Its fields are private: [`AccessRequest::new`]"]
#[doc = " is the only constructor, and it takes a [`VerifiedPrincipal`] (P7)."]
#[doc = ""]
#[doc = " ```compile_fail,E0451"]
#[doc = " // A request cannot be assembled field by field outside `norn-authz`."]
#[doc = " use norn_authz::{"]
#[doc = "     AccessRequest, ActorKind, Binding, Delegation, PrincipalInput, ResourceInput, ScopeKey,"]
#[doc = "     UnboundProfile,"]
#[doc = " };"]
#[doc = " let scope = ScopeKey {"]
#[doc = "     org: \"o\".into(),"]
#[doc = "     tenant: None,"]
#[doc = "     workspace: None,"]
#[doc = "     environment: None,"]
#[doc = "     business_unit: None,"]
#[doc = " };"]
#[doc = " let _ = AccessRequest {"]
#[doc = "     principal: PrincipalInput {"]
#[doc = "         subject_id: \"service:key\".into(),"]
#[doc = "         actor_kind: ActorKind::User,"]
#[doc = "         agent_session_id: None,"]
#[doc = "         roles: Vec::new(),"]
#[doc = "         attributes: Default::default(),"]
#[doc = "     },"]
#[doc = "     scope: Some(scope.clone()),"]
#[doc = "     capability: \"norn.read\".into(),"]
#[doc = "     action_id: \"norn.read\".into(),"]
#[doc = "     resource: ResourceInput {"]
#[doc = "         object_type: \"a.b.C\".into(),"]
#[doc = "         id: \"1\".into(),"]
#[doc = "         scope,"]
#[doc = "         attributes: Default::default(),"]
#[doc = "     },"]
#[doc = "     context: Default::default(),"]
#[doc = "     binding: Binding::Unbound(UnboundProfile::HostedRead),"]
#[doc = "     delegation: Delegation::Direct,"]
#[doc = " };"]
#[doc = " ```"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessRequest {
    #[doc = " The principal."]
    pub(crate) principal: PrincipalInput,
    #[doc = " The request scope; `None` denies (absence is never a wildcard)."]
    pub(crate) scope: Option<ScopeKey>,
    #[doc = " The capability the action requires."]
    pub(crate) capability: String,
    #[doc = " The `ActionIR` id."]
    pub(crate) action_id: String,
    #[doc = " The resource."]
    pub(crate) resource: ResourceInput,
    #[doc = " Typed context values (computed outside Cedar); `scope` is reserved."]
    pub(crate) context: BTreeMap<String, AttrValue>,
    #[doc = " Commit binding, or the declared unbound profile."]
    pub(crate) binding: Binding,
    #[doc = " Delegation slot."]
    pub(crate) delegation: Delegation,
}

impl AccessRequest {
    #[doc = " The sole constructor: `principal` acting with `capability` on"]
    #[doc = " `action_id` over `resource` in `scope`, a direct (undelegated) request."]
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

    #[doc = " This request with a presented delegation (any Biscuit denies)."]
    #[must_use]
    pub fn with_delegation(mut self, delegation: Delegation) -> Self {
        self.delegation = delegation;
        self
    }

    #[doc = " This request pinned to the host's physical `scope`: the request scope"]
    #[doc = " and the resource scope both become it. The principal, action and"]
    #[doc = " binding are unchanged."]
    #[must_use]
    pub fn with_physical_scope(mut self, scope: ScopeKey) -> Self {
        self.resource.scope = scope.clone();
        self.scope = Some(scope);
        self
    }

    #[doc = " The principal."]
    #[must_use]
    pub const fn principal(&self) -> &PrincipalInput {
        &self.principal
    }

    #[doc = " The request scope; `None` denies."]
    #[must_use]
    pub const fn scope(&self) -> Option<&ScopeKey> {
        self.scope.as_ref()
    }

    #[doc = " The capability the action requires."]
    #[must_use]
    pub fn capability(&self) -> &str {
        &self.capability
    }

    #[doc = " The `ActionIR` id."]
    #[must_use]
    pub fn action_id(&self) -> &str {
        &self.action_id
    }

    #[doc = " The resource."]
    #[must_use]
    pub const fn resource(&self) -> &ResourceInput {
        &self.resource
    }

    #[doc = " The resource, for a trusted mapper retargeting one collection request"]
    #[doc = " at each row. Principal, scope, action and binding stay sealed."]
    pub const fn resource_mut(&mut self) -> &mut ResourceInput {
        &mut self.resource
    }

    #[doc = " Typed context values."]
    #[must_use]
    pub const fn context(&self) -> &BTreeMap<String, AttrValue> {
        &self.context
    }

    #[doc = " The commit binding, when the request is bound."]
    #[must_use]
    pub fn binding(&self) -> Option<&CommitBinding> {
        match &self.binding {
            Binding::Bound(binding) => Some(binding.as_ref()),
            Binding::Unbound(_) => None,
        }
    }

    #[doc = " The unbound profile, when the request is not bound."]
    #[must_use]
    pub const fn unbound_profile(&self) -> Option<UnboundProfile> {
        match &self.binding {
            Binding::Bound(_) => None,
            Binding::Unbound(profile) => Some(*profile),
        }
    }

    #[doc = " The delegation slot."]
    #[must_use]
    pub const fn delegation(&self) -> &Delegation {
        &self.delegation
    }
}

#[doc = " One exact value, neither empty after trimming nor the `*` wildcard."]
#[cfg(feature = "cedar")]
pub(crate) fn is_exact_value(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty() && trimmed != "*"
}
