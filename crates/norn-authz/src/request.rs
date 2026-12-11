//! Norn-typed PDP inputs. No `cedar-policy` type crosses the
//! crate boundary: shells and the kernel build these plain values and the PDP
//! lowers them to Cedar entities, context, and requests.

use std::collections::BTreeMap;

use norn_ir::ObjectTypeName;
use norn_ir::entitlement::Entitlement;

#[cfg(feature = "cedar")]
use crate::scope_core::{ScopeDimension, ScopeDimensions, ScopeNamespace, collect_dimensions};

/// The closed set of actor kinds accepted by the authorization boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActorKind {
    /// A human user.
    User,
    /// An AI agent acting for a principal.
    Agent,
    /// The platform itself.
    System,
    /// A deterministic service.
    Service,
}

impl ActorKind {
    /// The wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
            Self::System => "system",
            Self::Service => "service",
        }
    }

    /// Parse the wire string; `None` for anything outside the closed set.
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

/// The kernel's five-dimension scope key. Every value is exact: an absent
/// dimension matches only an absent dimension; empty and `*` are rejected.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopeKey {
    /// Organization; required.
    pub org: String,
    /// Tenant.
    pub tenant: Option<String>,
    /// Workspace.
    pub workspace: Option<String>,
    /// Environment.
    pub environment: Option<String>,
    /// Business unit.
    pub business_unit: Option<String>,
}

/// One entitlement row and the exact physical cell scope in which it was
/// observed. Entitlement metadata itself remains portable in `norn-ir`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntitlementInput {
    /// Canonical entitlement row.
    pub entitlement: Entitlement,
    /// Exact five-dimension Norn scope supplied by the trusted snapshot.
    pub scope: ScopeKey,
}

/// The admitted business catalog against which Core generic rules expand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntitlementCatalog {
    /// Exact eligible action ids grouped by admitted business resource type.
    /// `ActionIR` entries already include each declared target and subtype;
    /// `norn.read` is added for every admitted resource type.
    pub resource_actions: BTreeMap<ObjectTypeName, Vec<String>>,
}

impl EntitlementCatalog {
    /// Build the entitlement catalog from a Cedar projection. Host actions
    /// in the reserved `norn.*` namespace (admin, observation,
    /// definition, delegation, and membership operations) are excluded;
    /// `norn.read` is included explicitly for every business type.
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
    /// `(attribute, value)` for every present dimension, `org` first.
    pub(crate) fn dimensions(&self) -> Vec<(&'static str, &str)> {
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
        .collect()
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

    /// Whether every present value is one exact, non-wildcard value.
    pub(crate) fn is_exact(&self) -> bool {
        is_exact_value(&self.org)
            && self
                .optional_dimensions()
                .iter()
                .all(|(_, value)| value.is_none_or(is_exact_value))
    }
}

/// Commit-time binding of a capability grant to one action on one resource
/// under one policy version, authorization epoch, and logical time. Values
/// compare exactly (numbers are carried as their decimal text).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommitBinding {
    /// Action id; must equal [`AccessRequest::action_id()`].
    pub action_id: String,
    /// Resource kind: the resource's object type; must equal
    /// [`ResourceInput::object_type`].
    pub resource_kind: String,
    /// Resource id; must equal [`ResourceInput::id`].
    pub resource_id: String,
    /// Artifact version of the resource, when it has one.
    pub artifact_version: Option<String>,
    /// Policy identity.
    pub policy_id: String,
    /// Policy version.
    pub policy_version: String,
    /// Resource version.
    pub resource_version: String,
    /// Authorization epoch.
    pub authorization_epoch: String,
    /// Logical time the policy was evaluated at.
    pub evaluated_at_logical_time: String,
}

#[cfg(feature = "cedar")]
impl CommitBinding {
    /// `(attribute, value)` for every required member.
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

/// One scoped capability grant: the capability conjunct of the AND rule.
/// Semantics match `norn-engine`'s `authz_decision` exactly (subject, actor
/// kind, agent session, all five scope dimensions, optional commit binding,
/// capability membership; `None` is never a wildcard).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityGrant {
    /// Exact subject id.
    pub subject_id: String,
    /// Exact actor kind.
    pub actor_kind: ActorKind,
    /// Exact agent session; `None` matches only a session-less request.
    pub agent_session_id: Option<String>,
    /// Exact scope; a grant without a scope never matches.
    pub scope: Option<ScopeKey>,
    /// Granted capabilities; at least one.
    pub capabilities: Vec<String>,
    /// Commit binding; `None` matches only an unbound request.
    pub binding: Option<CommitBinding>,
}

/// A reference to an entity in a Cedar attribute value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntityRef {
    /// A principal (`Norn::Actor`).
    Actor(String),
    /// An object of an `EntityIR` v2 object type (`a.b.C`).
    Object {
        /// The object type name.
        object_type: String,
        /// The object id.
        id: String,
    },
}

/// A typed attribute or context value. A link role with cardinality one is
/// an [`AttrValue::Entity`]; with cardinality many, an [`AttrValue::Set`] of
/// entities (the caller knows the `EntityIR` cardinality; the schema checks
/// it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrValue {
    /// Boolean.
    Bool(bool),
    /// 64-bit integer.
    Long(i64),
    /// String.
    String(String),
    /// Entity reference.
    Entity(EntityRef),
    /// Set.
    Set(Vec<AttrValue>),
    /// Record.
    Record(BTreeMap<String, AttrValue>),
}

/// The acting principal. It is materialized for the request scope: its
/// `scope` attribute is the request scope, so its scope binding comes from
/// the capability conjunct (a grant must match the request scope exactly).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrincipalInput {
    /// Exact subject id.
    pub subject_id: String,
    /// Actor kind.
    pub actor_kind: ActorKind,
    /// Agent session, for agents acting in a session.
    pub agent_session_id: Option<String>,
    /// Role ids the principal holds in the request scope.
    pub roles: Vec<String>,
    /// Further attributes (principal-side link roles); `scope` is reserved.
    pub attributes: BTreeMap<String, AttrValue>,
}

/// The resource acted on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceInput {
    /// `EntityIR` v2 object type (`a.b.C`).
    pub object_type: String,
    /// Object id.
    pub id: String,
    /// The scope the object lives in.
    pub scope: ScopeKey,
    /// Further attributes (link roles, scalars); `scope` is reserved.
    pub attributes: BTreeMap<String, AttrValue>,
}

/// The delegation slot of the AND rule. Until Biscuit lands
/// only a direct principal passes; any
/// presented token denies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delegation {
    /// The principal acts directly (no delegated token).
    Direct,
    /// A Biscuit token was presented. Denied until Biscuit verification exists.
    Biscuit(String),
}

/// A principal the authentication boundary verified (P7, Z7). Its fields are
/// private: a host obtains one only from its token verifier or trusted
/// principal mapper, through [`VerifiedPrincipal::new`], and an
/// [`AccessRequest`] can be built only from one. The actor kind is the
/// token's, never a host default.
///
/// ```compile_fail,E0451
/// // A principal cannot be assembled as a struct literal outside the boundary.
/// use norn_authz::{ActorKind, PrincipalInput, VerifiedPrincipal};
/// let input = PrincipalInput {
///     subject_id: "service:key".into(),
///     actor_kind: ActorKind::User,
///     agent_session_id: None,
///     roles: Vec::new(),
///     attributes: Default::default(),
/// };
/// let _ = VerifiedPrincipal { input };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPrincipal {
    input: PrincipalInput,
}

impl VerifiedPrincipal {
    /// The auth-boundary constructor: the subject, kind, session, roles and
    /// attributes a verifier established for one request.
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

    /// [`Self::new`] from a principal input the boundary already mapped.
    #[must_use]
    pub const fn from_input(input: PrincipalInput) -> Self {
        Self { input }
    }

    /// The actor kind the token carried.
    #[must_use]
    pub const fn kind(&self) -> ActorKind {
        self.input.actor_kind
    }

    /// The exact subject id.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.input.subject_id
    }

    /// The PDP input for this principal.
    #[must_use]
    pub const fn input(&self) -> &PrincipalInput {
        &self.input
    }
}

/// The complete list of decisions made without commit binding (P7).
/// Shrink-only: a new unbound decision kind is a reviewed edit here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnboundProfile {
    /// A marking reveal or declassification decision.
    MarkingDecision,
    /// A hosted read or disclosure decision.
    HostedRead,
    /// A hosted action, run or step decision checked before its commit.
    HostedAction,
}

/// Whether a request is bound to one commit; "no binding" is a decision,
/// never a default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    /// Bound to one commit's action, resource, policy version and epoch.
    Bound(Box<CommitBinding>),
    /// Decided without commit binding, under one declared profile.
    Unbound(UnboundProfile),
}

/// One authorization request. Its fields are private: [`AccessRequest::new`]
/// is the only constructor, and it takes a [`VerifiedPrincipal`] (P7).
///
/// ```compile_fail,E0451
/// // A request cannot be assembled field by field outside `norn-authz`.
/// use norn_authz::{
///     AccessRequest, ActorKind, Binding, Delegation, PrincipalInput, ResourceInput, ScopeKey,
///     UnboundProfile,
/// };
/// let scope = ScopeKey {
///     org: "o".into(),
///     tenant: None,
///     workspace: None,
///     environment: None,
///     business_unit: None,
/// };
/// let _ = AccessRequest {
///     principal: PrincipalInput {
///         subject_id: "service:key".into(),
///         actor_kind: ActorKind::User,
///         agent_session_id: None,
///         roles: Vec::new(),
///         attributes: Default::default(),
///     },
///     scope: Some(scope.clone()),
///     capability: "norn.read".into(),
///     action_id: "norn.read".into(),
///     resource: ResourceInput {
///         object_type: "a.b.C".into(),
///         id: "1".into(),
///         scope,
///         attributes: Default::default(),
///     },
///     context: Default::default(),
///     binding: Binding::Unbound(UnboundProfile::HostedRead),
///     delegation: Delegation::Direct,
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessRequest {
    /// The principal.
    pub(crate) principal: PrincipalInput,
    /// The request scope; `None` denies (absence is never a wildcard).
    pub(crate) scope: Option<ScopeKey>,
    /// The capability the action requires.
    pub(crate) capability: String,
    /// The `ActionIR` id.
    pub(crate) action_id: String,
    /// The resource.
    pub(crate) resource: ResourceInput,
    /// Typed context values (computed outside Cedar); `scope` is reserved.
    pub(crate) context: BTreeMap<String, AttrValue>,
    /// Commit binding, or the declared unbound profile.
    pub(crate) binding: Binding,
    /// Delegation slot.
    pub(crate) delegation: Delegation,
}

impl AccessRequest {
    /// The sole constructor: `principal` acting with `capability` on
    /// `action_id` over `resource` in `scope`, a direct (undelegated) request.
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

    /// This request with a presented delegation (any Biscuit denies).
    #[must_use]
    pub fn with_delegation(mut self, delegation: Delegation) -> Self {
        self.delegation = delegation;
        self
    }

    /// This request pinned to the host's physical `scope`: the request scope
    /// and the resource scope both become it. The principal, action and
    /// binding are unchanged.
    #[must_use]
    pub fn with_physical_scope(mut self, scope: ScopeKey) -> Self {
        self.resource.scope = scope.clone();
        self.scope = Some(scope);
        self
    }

    /// The principal.
    #[must_use]
    pub const fn principal(&self) -> &PrincipalInput {
        &self.principal
    }

    /// The request scope; `None` denies.
    #[must_use]
    pub const fn scope(&self) -> Option<&ScopeKey> {
        self.scope.as_ref()
    }

    /// The capability the action requires.
    #[must_use]
    pub fn capability(&self) -> &str {
        &self.capability
    }

    /// The `ActionIR` id.
    #[must_use]
    pub fn action_id(&self) -> &str {
        &self.action_id
    }

    /// The resource.
    #[must_use]
    pub const fn resource(&self) -> &ResourceInput {
        &self.resource
    }

    /// The resource, for a trusted mapper retargeting one collection request
    /// at each row. Principal, scope, action and binding stay sealed.
    pub const fn resource_mut(&mut self) -> &mut ResourceInput {
        &mut self.resource
    }

    /// Typed context values.
    #[must_use]
    pub const fn context(&self) -> &BTreeMap<String, AttrValue> {
        &self.context
    }

    /// The commit binding, when the request is bound.
    #[must_use]
    pub fn binding(&self) -> Option<&CommitBinding> {
        match &self.binding {
            Binding::Bound(binding) => Some(binding.as_ref()),
            Binding::Unbound(_) => None,
        }
    }

    /// The unbound profile, when the request is not bound.
    #[must_use]
    pub const fn unbound_profile(&self) -> Option<UnboundProfile> {
        match &self.binding {
            Binding::Bound(_) => None,
            Binding::Unbound(profile) => Some(*profile),
        }
    }

    /// The delegation slot.
    #[must_use]
    pub const fn delegation(&self) -> &Delegation {
        &self.delegation
    }
}

/// One exact value: not empty after trimming and not the `*` wildcard (the
/// rule `norn-engine`'s validators apply).
#[cfg(feature = "cedar")]
pub(crate) fn is_exact_value(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty() && trimmed != "*"
}
