//! HOST-READ-1 server policy for the demo cells, decided by the kernel PDP.
//!
//! Data reads (Population, Values, Sources) are decided by the kernel's Cedar
//! PDP under its AND rule. The policy is an `AccessIR` read rule per object
//! type, compiled against the Cedar schema projected from the cell's own
//! model. A request's capability grant comes from the declared, versioned
//! [`GrantTable`] applied to the roles of the principal verified for that
//! request ([`CallerSlot`]); no client claim becomes a grant, and an
//! undeclared role grants nothing. Each capability has its own grant name, and
//! the policy checks that the trusted request mapping asked for the capability
//! being decided. Definition reads remain the host operation
//! [`Operation::ReadDefinitions`], granted to any principal the table grants
//! (every granted role holds Population). Definition writes (admit, install,
//! retire) are [`Operation::WriteDefinitions`], granted only to the table's
//! declared writer roles. Starting a flow run is [`Operation::StartRun`],
//! granted only to the declared starter roles of [`RUN_STARTERS`] that also
//! hold the Values grant (a starter can read the run it starts). Deciding a
//! decision is [`Operation::Decide`], granted to a caller holding one of the
//! decision's declared roles. Creating a cell is [`Operation::ProvisionCell`],
//! granted only to the table's declared provisioner roles: a scope with no
//! cell has no definitions, so this one authority is the host's
//! ([`Provisioners`] decides it before a cell exists, [`ReadPolicy`] after).
//! A refusal's full detail (law, subject, values) is disclosed only under the
//! declared [`REFUSAL_DISCLOSERS`] policy, decided by the same PDP; a scope
//! with no cell has no governed action, so [`Provisioners`] discloses nothing.

use std::sync::{Arc, RwLock};

use norn_api::authz::{
    AccessRequest, Authorizer, DenyAll, Operation, ReadCapability, ReadRequest,
    RefusalDetailRequest,
};
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;
use norn_ir::access::{
    AccessCondition, AccessIr, AccessRule, AccessScope, DISCLOSE_REFUSAL_DETAIL_ACTION,
    REFUSAL_DETAIL_RESOURCE, RoleCondition, ScopeDimension,
};
use norn_ir::{IrVersion01, ObjectTypeDef, ObjectTypeName};
use norn_kernel::authz::{
    self, ActorKind, AttrValue, AuthzSchema, Binding, Delegation, Pdp, ResourceInput, ScopeKey,
    UnboundProfile, VerifiedPrincipal,
};
use norn_kernel::{
    ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest,
};

use crate::actions::{ActionPolicy, collection_access_key, collection_access_key_for};
pub use crate::caller::{Caller, CallerSlot};

use crate::seed::SeedError;

/// The id of the compiled `AccessIR` read policy.
pub const READ_POLICY_ID: &str = "demo.host.read";

/// The `AccessIR` action every data read is decided under.
pub const READ_ACTION: &str = "norn.read";

/// The grant name of one read capability; none implies another.
#[must_use]
pub const fn capability_name(capability: ReadCapability) -> &'static str {
    match capability {
        ReadCapability::Population => "norn.read.population",
        ReadCapability::Values => "norn.read.values",
        ReadCapability::Sources => "norn.read.sources",
    }
}

/// Declared mapping from Norn roles to read capabilities; a change of
/// mapping is a new version.
#[derive(Debug)]
pub struct GrantTable {
    /// Identity of this table.
    pub version: &'static str,
    /// Norn role and the capabilities it grants.
    pub entries: &'static [(&'static str, &'static [ReadCapability])],
    /// Norn roles that may write retained definitions (admit, install,
    /// retire); a writer must also hold a read grant.
    pub definition_writers: &'static [&'static str],
    /// Norn roles that may provision the cell of their own organization's
    /// scope; a provisioner must also hold a read grant.
    pub provisioners: &'static [&'static str],
}

impl GrantTable {
    /// Whether `roles` include a declared provisioner that also holds a
    /// read grant.
    #[must_use]
    pub fn provisions(&self, roles: &[String]) -> bool {
        !self.capabilities(roles).is_empty()
            && self
                .provisioners
                .iter()
                .any(|provisioner| roles.iter().any(|held| held == provisioner))
    }

    /// The capabilities `roles` hold together; undeclared roles add nothing.
    #[must_use]
    pub fn capabilities(&self, roles: &[String]) -> Vec<ReadCapability> {
        let mut granted: Vec<ReadCapability> = Vec::new();
        for (_, capabilities) in self
            .entries
            .iter()
            .filter(|(role, _)| roles.iter().any(|held| held == role))
        {
            for capability in *capabilities {
                if !granted.contains(capability) {
                    granted.push(*capability);
                }
            }
        }
        granted
    }

    /// Whether `roles` include a declared definition writer that also holds
    /// a read grant.
    #[must_use]
    pub fn writes_definitions(&self, roles: &[String]) -> bool {
        !self.capabilities(roles).is_empty()
            && self
                .definition_writers
                .iter()
                .any(|writer| roles.iter().any(|held| held == writer))
    }

    /// Whether `roles` hold a read grant and at least one declared decider role.
    #[must_use]
    pub(crate) fn decides(&self, roles: &[String], deciders: &[String]) -> bool {
        !self.capabilities(roles).is_empty() && roles.iter().any(|held| deciders.contains(held))
    }
}

/// The demo cells' table over `studio-roles/1` Norn roles: a viewer sees which
/// members exist, a member also their values, an admin or owner also sources.
/// Admins and owners write retained definitions (dashboards, agents); `/2`
/// added that grant to `/1`'s read mapping, unchanged. `/3` adds the
/// provisioner grant: an owner alone creates the cell of its organization's
/// scope. Reads and definition writes are as in `/2`.
pub const DEMO_GRANTS: GrantTable = GrantTable {
    version: "norn-cell-do-grants/3",
    entries: &[
        ("viewer", &[ReadCapability::Population]),
        (
            "member",
            &[ReadCapability::Population, ReadCapability::Values],
        ),
        (
            "admin",
            &[
                ReadCapability::Population,
                ReadCapability::Values,
                ReadCapability::Sources,
            ],
        ),
        (
            "owner",
            &[
                ReadCapability::Population,
                ReadCapability::Values,
                ReadCapability::Sources,
            ],
        ),
    ],
    definition_writers: &["admin", "owner"],
    provisioners: &["owner"],
};

/// Declared roles that may start a run of an installed flow (RUN-ROUTES-1).
/// A run holds no grants: its steps act under the starter's own authority, so
/// this decides only who may start one. A change is a new version.
#[derive(Debug)]
pub struct RunStarters {
    /// Identity of this table.
    pub version: &'static str,
    /// Norn roles that may start runs.
    pub roles: &'static [&'static str],
}

/// The demo cells' run starters over `studio-roles/1`: members, admins and
/// owners; a viewer, who cannot read a run's values, starts none.
pub const RUN_STARTERS: RunStarters = RunStarters {
    version: "norn-cell-do-run-grants/1",
    roles: &["member", "admin", "owner"],
};

impl RunStarters {
    /// Whether `roles` include a declared starter that also holds the Values
    /// grant in `table`.
    #[must_use]
    pub fn starts(&self, table: &GrantTable, roles: &[String]) -> bool {
        table.capabilities(roles).contains(&ReadCapability::Values)
            && self
                .roles
                .iter()
                .any(|starter| roles.iter().any(|held| held == starter))
    }
}

/// Declared roles whose callers see the full refusal detail of a governed
/// action they call (DIAG-DISCLOSE-1): the law, its subject and its
/// values, which Studio's refusal card reads ("72 vs 70", "Use 72"). Any
/// other caller gets the redacted refusal. A change is a new version.
#[derive(Debug)]
pub struct RefusalDisclosers {
    /// Identity of this table; also the compiled policy's id.
    pub version: &'static str,
    /// Norn roles granted `norn.disclose_refusal_detail`.
    pub roles: &'static [&'static str],
}

/// The demo cells' disclosers over `studio-roles/1`: admins and owners, the
/// roles that author the cell's definitions and so already read its laws.
pub const REFUSAL_DISCLOSERS: RefusalDisclosers = RefusalDisclosers {
    version: "norn-cell-do-refusal-detail/1",
    roles: &["admin", "owner"],
};

impl RefusalDisclosers {
    /// This table as an `AccessIR` policy: one rule granting
    /// `norn.disclose_refusal_detail` on `norn.RefusalDetail` to the declared
    /// roles in the cell's org and environment.
    #[must_use]
    pub fn access_policy(&self) -> AccessIr {
        AccessIr {
            access_version: IrVersion01::V0_1,
            policy_id: self.version.into(),
            rules: vec![AccessRule {
                rule_id: "refusal_detail".into(),
                actions: vec![DISCLOSE_REFUSAL_DETAIL_ACTION.into()],
                resource_type: ObjectTypeName(REFUSAL_DETAIL_RESOURCE.to_owned()),
                scope: AccessScope {
                    dimensions: vec![ScopeDimension::Org, ScopeDimension::Environment],
                },
                all_of: vec![AccessCondition::Role(RoleCondition {
                    any_of: self.roles.iter().map(|role| (*role).to_owned()).collect(),
                })],
            }],
            generic_rules: vec![],
            principal_catalog: vec![],
            extensions: None,
        }
    }

    /// The compiled policy with no grant; each decision adds its caller's.
    fn compile(&self) -> Result<Pdp, SeedError> {
        let projection = norn_projections::project_cedar_schema(&[], &[], &[]);
        let host = norn_projections::project_host_access_schema(&[]);
        let schema =
            AuthzSchema::from_projected_cedarschema_fragments(&[&projection.schema, &host])
                .map_err(|e| SeedError(format!("refusal detail schema: {e}")))?;
        let compiled = authz::compile(&schema, &self.access_policy())
            .map_err(|e| SeedError(format!("refusal detail policy: {e}")))?;
        Pdp::new(compiled, &[]).map_err(|e| SeedError(format!("refusal detail policy: {e}")))
    }
}

pub use crate::connector_policy::{
    CONNECTOR_GRANTS, ConnectorGrants, ConnectorPolicy, TOOL_BINDING_RESOURCE, WORKSPACE_RESOURCE,
};

mod read_rules;
pub(crate) use read_rules::{
    DisclosurePdps, ReadRules, invisible_if, permits_action_governed_slice,
};

/// The cell's action policy for its active definitions, replaced when they
/// change; `None` serves no action.
pub type ActionSlot = Arc<RwLock<Option<Arc<ActionPolicy>>>>;

/// The cell's reveal policy for its active definitions (PRIVACY-2), replaced
/// when they change; `None` reveals nothing.
pub type RevealSlot = Arc<RwLock<Option<Arc<crate::reveal::RevealPolicy>>>>;

/// The definitions identity `(version, receipt_sha256)` the installed action
/// and reveal policies were compiled from.
pub type AuthoritySlot = Arc<RwLock<Option<(u64, String)>>>;

/// The compiled policy for one cell.
pub struct ReadPolicy {
    /// The compiled rules with no grant; each request adds its caller's.
    base: Arc<ReadRules>,
    /// the declared `norn.read` rules of the active definitions,
    /// installed by the host ([`crate::reads::refresh`]); they decide the
    /// `AccessIR` conjunct of every type they govern.
    reads: crate::reads::ReadsSlot,
    key: ScopeKey,
    table: &'static GrantTable,
    caller: Arc<CallerSlot>,
    actions: ActionSlot,
    reveal: RevealSlot,
    authority: AuthoritySlot,
    /// [`REFUSAL_DISCLOSERS`] compiled and cached per caller.
    disclosure: DisclosurePdps,
}

/// The physical scope as the PDP's scope key.
#[must_use]
pub fn scope_key(scope: &CellScope) -> ScopeKey {
    ScopeKey {
        org: scope.org_id.clone(),
        environment: Some(scope.environment_id.clone()),
        tenant: None,
        workspace: None,
        business_unit: None,
    }
}

impl ReadPolicy {
    /// Compile the read rules for `object_types` and the scoped grants.
    ///
    /// # Errors
    /// The projected schema or the policy does not compile.
    pub fn compile<'a>(
        object_types: impl IntoIterator<Item = &'a ObjectTypeDef>,
        scope: &CellScope,
        table: &'static GrantTable,
    ) -> Result<Self, SeedError> {
        Ok(Self {
            base: Arc::new(ReadRules::new(ReadRules::compile(object_types)?)),
            reads: crate::reads::ReadsSlot::default(),
            key: scope_key(scope),
            table,
            caller: Arc::default(),
            actions: Arc::default(),
            reveal: Arc::default(),
            authority: Arc::default(),
            disclosure: DisclosurePdps::new(REFUSAL_DISCLOSERS.compile()?),
        })
    }

    /// The slot this cell's action policy is installed into; empty until the
    /// host installs one, and then no action is served.
    #[must_use]
    pub fn action_slot(&self) -> ActionSlot {
        Arc::clone(&self.actions)
    }

    /// The slot this cell's reveal policy is installed into; empty until the
    /// host installs one, and then nothing is revealable.
    #[must_use]
    pub fn reveal_slot(&self) -> RevealSlot {
        Arc::clone(&self.reveal)
    }

    /// The slot the active definitions' declared read rules are installed
    /// into; until the host installs some, no type is governed.
    #[must_use]
    pub fn reads_slot(&self) -> crate::reads::ReadsSlot {
        Arc::clone(&self.reads)
    }

    /// The slot holding the active definitions identity this policy compiled from.
    #[must_use]
    pub fn authority_slot(&self) -> AuthoritySlot {
        Arc::clone(&self.authority)
    }

    /// The request's verified principal, when it is `subject`.
    fn verified(&self, subject: &str) -> Option<Caller> {
        self.caller
            .current()
            .filter(|caller| caller.subject_id == subject)
    }

    /// whether the declared read rules let the request's verified
    /// principal read what `access` asks (a collection or one row). Denied
    /// when the rules failed to compile, or when the type is governed and
    /// the principal is not the request's.
    fn declared_permits(&self, access: &authz::AccessRequest) -> bool {
        let Some(reads) = crate::reads::current(&self.reads) else {
            return false;
        };
        if !reads.governs(&access.resource().object_type) {
            return true;
        }
        self.caller
            .with_matching(&access.principal().subject_id, |caller| {
                reads.permits_request(caller, access)
            })
            .unwrap_or(false)
    }

    /// whether the declared read or slice-read rules let the request's verified
    /// principal read `access` inside an action slice.
    fn declared_permits_slice(&self, access: &authz::AccessRequest) -> bool {
        let Some(reads) = crate::reads::current(&self.reads) else {
            return false;
        };
        if !reads.governs(&access.resource().object_type) {
            return true;
        }
        self.caller
            .with_matching(&access.principal().subject_id, |caller| {
                reads.permits_slice_request(caller, access)
            })
            .unwrap_or(false)
    }

    /// whether the declared read rules let the request's verified
    /// principal read every row of the type `access` names at once.
    fn declared_unconditional(&self, access: &authz::AccessRequest) -> bool {
        let Some(reads) = crate::reads::current(&self.reads) else {
            return false;
        };
        if !reads.governs_range(&access.resource().object_type) {
            return true;
        }
        self.caller
            .with_matching(&access.principal().subject_id, |caller| {
                reads.unconditional(caller, access)
            })
            .unwrap_or(false)
    }

    /// whether the declared read or slice-read rules let the request's verified
    /// principal read every row of the type `access` names at once inside an action.
    fn declared_unconditional_slice(&self, access: &authz::AccessRequest) -> bool {
        let Some(reads) = crate::reads::current(&self.reads) else {
            return false;
        };
        if !reads.governs_range(&access.resource().object_type) {
            return true;
        }
        self.caller
            .with_matching(&access.principal().subject_id, |caller| {
                reads.unconditional_slice(caller, access)
            })
            .unwrap_or(false)
    }

    /// The read PDP as `GET /v1/access?objectType=` asks it about one
    /// declared role at a time ([`RoleReads`]); it follows the rules'
    /// recompiles, so a type added later is decided like every other.
    #[must_use]
    pub fn role_reads(&self) -> RoleReads {
        RoleReads::new(
            Arc::clone(&self.base),
            Arc::clone(&self.reads),
            self.key.clone(),
            self.table,
        )
    }

    /// The installed action policy, if any.
    fn action_policy(&self) -> Option<Arc<ActionPolicy>> {
        self.actions.read().ok().and_then(|slot| slot.clone())
    }

    /// The request's verified principal, when it is `actor` and the declared
    /// table grants it something in this cell.
    fn member(&self, actor: &str) -> Option<Caller> {
        self.caller
            .current()
            .filter(|caller| caller.subject_id == actor)
            .filter(|caller| !self.table.capabilities(&caller.roles).is_empty())
    }

    fn timer_caller(&self, actor: &str) -> Option<Caller> {
        if actor != norn_api::timers::TIMER_PRINCIPAL || !self.caller.is_acting() {
            return None;
        }
        self.caller.current().filter(|caller| {
            caller.subject_id == norn_api::timers::TIMER_PRINCIPAL
                && caller.actor_kind == "service"
                && caller.roles.as_slice() == [norn_api::timers::TIMER_ROLE]
        })
    }

    fn action_caller(&self, actor: &str) -> Option<Caller> {
        self.member(actor).or_else(|| self.timer_caller(actor))
    }

    fn reads_type_for(&self, caller: &Caller, object_type: &str) -> bool {
        let kernel_record = object_type == norn_kernel::ACTION_CALL_TYPE
            || object_type == norn_kernel::OWNED_ROWS_TYPE;
        !kernel_record || self.table.writes_definitions(&caller.roles)
    }

    /// Whether the request's verified principal may read objects of
    /// `object_type` at all. The kernel's own call records (who called which
    /// action, with which input and idempotency key) are read by the table's
    /// definition writers (admin, owner) only: a member or viewer never sees
    /// another caller's inputs or keys. Every other type follows the grants.
    fn reads_type(&self, subject: &str, object_type: &str) -> bool {
        let kernel_record = object_type == norn_kernel::ACTION_CALL_TYPE
            || object_type == norn_kernel::OWNED_ROWS_TYPE;
        !kernel_record
            || self
                .caller
                .with_matching(subject, |caller| {
                    self.table.writes_definitions(&caller.roles)
                })
                .unwrap_or(false)
    }

    /// An object read inside an action: the caller's Values grant on the
    /// object's type and id, decided by the read PDP. The granted request,
    /// for the declared read rules to decide next; `None` denies.
    fn action_grant(
        &self,
        actor: &str,
        scope: &std::collections::BTreeMap<String, String>,
        object_type: &str,
        id: &str,
    ) -> Option<authz::AccessRequest> {
        if scope.len() != 2
            || scope.get("orgId") != Some(&self.key.org)
            || scope.get("environmentId") != self.key.environment.as_ref()
            || !self.reads_type(actor, object_type)
        {
            return None;
        }
        if self.timer_caller(actor).is_some() {
            if !crate::reads::current(&self.reads).is_some_and(|reads| reads.governs(object_type)) {
                return None;
            }
            let mut request = collection_access_key_for(
                &self.key,
                actor,
                ActorKind::Service,
                ReadCapability::Values,
                object_type,
            );
            id.clone_into(&mut request.resource_mut().id);
            return Some(request);
        }
        let caller = self.verified(actor)?;
        let actor_kind = match caller.actor_kind {
            "user" => ActorKind::User,
            "service" => ActorKind::Service,
            _ => return None,
        };
        let pdp = self.pdp_for(actor)?;
        let mut request = collection_access_key_for(
            &self.key,
            actor,
            actor_kind,
            ReadCapability::Values,
            object_type,
        );
        id.clone_into(&mut request.resource_mut().id);
        authz::authorize(&pdp, &request).is_ok().then_some(request)
    }

    /// Pre-storage action authorization for `ActionGoverned` internal slice
    /// reads on this hosted cell.
    fn action_governed_slice_permits(
        &self,
        actor: &str,
        scope: &std::collections::BTreeMap<String, String>,
        action: &norn_ir::ActionRoot,
        declared_type: &ObjectTypeName,
        concrete_type: Option<&ObjectTypeName>,
    ) -> bool {
        if scope.len() != 2
            || scope.get("orgId") != Some(&self.key.org)
            || scope.get("environmentId") != self.key.environment.as_ref()
            || !self.reads_type(actor, declared_type.as_str())
            || concrete_type.is_some_and(|ty| !self.reads_type(actor, ty.as_str()))
        {
            return false;
        }
        let (Some(caller), Some(policy)) = (self.action_caller(actor), self.action_policy()) else {
            return false;
        };
        permits_action_governed_slice(&policy, &caller, action, declared_type, concrete_type)
    }

    /// An object read inside an action: its grant, and the declared read
    /// rules over the object's committed `values`; an absent
    /// object's missing values satisfy no row condition.
    fn action_reads_row(&self, request: &ActionReadAuthzRequest<'_>) -> bool {
        let Some(mut access) = self.action_grant(
            request.actor,
            request.scope,
            request.target.object_type.as_str(),
            &request.target.key,
        ) else {
            return false;
        };
        access.resource_mut().attributes = request.target_values.map_or_else(
            || {
                std::collections::BTreeMap::from([(
                    crate::reads::ROW_MARKER.to_owned(),
                    AttrValue::Bool(true),
                )])
            },
            crate::reads::row_attributes,
        );
        self.declared_permits_slice(&access)
    }

    /// Trusted disclosure request for `request` (DIAG-DISCLOSE-1); `None` denies.
    fn disclosure_request(
        &self,
        request: &RefusalDetailRequest<'_>,
    ) -> Option<(Arc<Pdp>, authz::AccessRequest)> {
        let caller = self.member(request.actor)?;
        (request.action_id == norn_api::decisions::DECISION_REFUSAL_ACTION
            || self
                .action_policy()
                .is_some_and(|p| p.callable(request.action_id)))
        .then_some(())?;
        let actor_kind = match caller.actor_kind {
            "user" => ActorKind::User,
            "service" => ActorKind::Service,
            _ => return None,
        };
        let pdp = self.disclosure.for_caller(
            &self.key,
            &caller.subject_id,
            caller.actor_kind,
            actor_kind,
        )?;
        let principal = VerifiedPrincipal::new(
            caller.subject_id,
            actor_kind,
            None,
            caller.roles,
            std::collections::BTreeMap::new(),
        );
        let access = authz::AccessRequest::new(
            &principal,
            Some(self.key.clone()),
            DISCLOSE_REFUSAL_DETAIL_ACTION,
            DISCLOSE_REFUSAL_DETAIL_ACTION,
            ResourceInput {
                object_type: REFUSAL_DETAIL_RESOURCE.to_owned(),
                id: request.action_id.to_owned(),
                scope: self.key.clone(),
                attributes: std::collections::BTreeMap::new(),
            },
            std::collections::BTreeMap::from([(
                "governedAction".to_owned(),
                AttrValue::String(request.action_id.into()),
            )]),
            Binding::Unbound(UnboundProfile::HostedRead),
        );
        Some((pdp, access))
    }

    /// Read the request's verified principal from `slot` instead of this
    /// policy's own: a cell whose resolver existed before its policy.
    #[must_use]
    pub fn with_caller(mut self, slot: Arc<CallerSlot>) -> Self {
        self.caller = slot;
        self
    }

    /// The slot this policy reads the request's verified principal from; the
    /// cell's [`crate::principal::PrincipalResolver`] records into it.
    #[must_use]
    pub fn caller(&self) -> Arc<CallerSlot> {
        Arc::clone(&self.caller)
    }

    /// The PDP for this request's verified caller, holding exactly the grant
    /// the table gives its roles.
    fn pdp_for(&self, subject: &str) -> Option<Arc<Pdp>> {
        self.caller
            .with_matching(subject, |caller| {
                let capabilities = self.table.capabilities(&caller.roles);
                if capabilities.is_empty() {
                    return None;
                }
                let actor_kind = match caller.actor_kind {
                    "user" => ActorKind::User,
                    "service" => ActorKind::Service,
                    _ => return None,
                };
                self.base.granted(
                    &self.key,
                    &caller.subject_id,
                    (caller.actor_kind, actor_kind),
                    &capabilities,
                )
            })
            .flatten()
    }

    fn base_read_permitted(&self, request: &ReadRequest<'_>) -> bool {
        let access = request.access;
        if access.capability() != capability_name(request.capability)
            || access.action_id() != READ_ACTION
        {
            return false;
        }
        let subject = &access.principal().subject_id;
        let resource = access.resource();
        self.caller
            .with_matching(subject, |caller| {
                if !self.reads_type_for(caller, &resource.object_type) {
                    return false;
                }
                let actor_kind = match caller.actor_kind {
                    "user" => ActorKind::User,
                    "service" => ActorKind::Service,
                    _ => return false,
                };
                if actor_kind != ActorKind::Service
                    && access.principal().actor_kind != ActorKind::User
                {
                    return false;
                }
                let capabilities = self.table.capabilities(&caller.roles);
                if capabilities.is_empty() {
                    return false;
                }
                let p = access.principal();
                let canonical = access.scope() == Some(&self.key)
                    && resource.scope == self.key
                    && access.binding().is_none()
                    && *access.delegation() == Delegation::Direct
                    && p.agent_session_id.is_none()
                    && p.roles.is_empty()
                    && p.attributes.is_empty()
                    && access.context().is_empty();
                if canonical {
                    return self.base.decide_canonical(
                        &self.key,
                        subject,
                        (caller.actor_kind, actor_kind),
                        &capabilities,
                        request.capability,
                        &resource.object_type,
                    );
                }
                self.base.authorize_non_canonical(
                    &self.key,
                    caller,
                    actor_kind,
                    &capabilities,
                    access,
                )
            })
            .unwrap_or(false)
    }
}

mod provisioners;
pub use provisioners::Provisioners;
use provisioners::provisioner;

impl Authorizer for ReadPolicy {
    /// A timer runs as a dedicated least-privilege service subject (`norn.timer`),
    /// holding no host table grants; only explicitly declared action & read rules decide it.
    fn with_timer_principal(
        &self,
        deliver: &mut dyn FnMut() -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        self.caller
            .with_acting(Caller::timer(self.table.version), deliver)
    }

    fn authority_version(&self) -> Option<u64> {
        self.authority
            .read()
            .ok()
            .and_then(|slot| slot.as_ref().map(|(version, _)| *version))
    }

    fn authority_identity(&self) -> Option<(u64, String)> {
        self.authority.read().ok().and_then(|slot| slot.clone())
    }

    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        let granted = match request.operation {
            Operation::ReadDefinitions => request
                .actor
                .is_some_and(|actor| self.pdp_for(actor).is_some()),
            Operation::WriteDefinitions
            | Operation::SyncSource(_)
            | Operation::ManageConnection(_)
            | Operation::RevokeConnectionGrant(_) => request.actor.is_some_and(|actor| {
                self.caller
                    .with_matching(actor, |caller| self.table.writes_definitions(&caller.roles))
                    .unwrap_or(false)
            }),
            Operation::ProvisionCell => request
                .actor
                .is_some_and(|actor| provisioner(self.table, &self.caller, actor)),
            Operation::CallAction(ref action_id) => request.actor.is_some_and(|actor| {
                self.action_caller(actor).is_some()
                    && self
                        .action_policy()
                        .is_some_and(|policy| policy.callable(action_id))
            }),
            Operation::StartRun(_) => request.actor.is_some_and(|actor| {
                self.caller
                    .with_matching(actor, |caller| {
                        RUN_STARTERS.starts(self.table, &caller.roles)
                    })
                    .unwrap_or(false)
            }),
            Operation::Decide { ref roles, .. } => request.actor.is_some_and(|actor| {
                self.caller
                    .with_matching(actor, |caller| self.table.decides(&caller.roles, roles))
                    .unwrap_or(false)
            }),
        };
        if granted {
            Ok(())
        } else {
            DenyAll.authorize(request)
        }
    }

    fn model_changed(&self, object_types: &[ObjectTypeDef]) {
        let _kept = self.base.recompile(object_types);
    }

    fn supports_action_reference_lineage(&self, action: &norn_ir::ActionRoot) -> bool {
        let policy = self.action_policy();
        let reads = crate::reads::current(&self.reads);
        crate::action_lineage::supports_action_reference_lineage(
            action,
            policy.as_deref(),
            reads.as_deref(),
            false,
        )
    }

    fn action(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        let denied = || ActionDenial::Forbidden {
            reason: norn_api::refusal::codes::AUTHZ_DENIED.into(),
        };
        let (Some(caller), Some(policy)) =
            (self.action_caller(request.actor), self.action_policy())
        else {
            return Err(denied());
        };
        policy.decide(&caller, request)
    }

    fn action_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        let allowed =
            if request.action.slice_read_policy == norn_ir::SliceReadPolicy::ActionGoverned {
                self.action_governed_slice_permits(
                    request.actor,
                    request.scope,
                    request.action,
                    request.declared_type,
                    Some(&request.target.object_type),
                )
            } else {
                self.action_reads_row(request)
            };
        invisible_if(allowed)
    }

    fn action_read_type(
        &self,
        request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        if request.action.slice_read_policy == norn_ir::SliceReadPolicy::ActionGoverned {
            return invisible_if(self.action_governed_slice_permits(
                request.actor,
                request.scope,
                request.action,
                request.object_type,
                None,
            ));
        }
        let object_type = request.object_type.as_str();
        invisible_if(
            self.action_grant(request.actor, request.scope, object_type, object_type)
                .is_some_and(|granted| {
                    if request.is_multi_row() {
                        self.declared_unconditional_slice(&granted)
                    } else {
                        self.declared_permits_slice(&granted)
                    }
                }),
        )
    }

    fn principal_inputs(
        &self,
        request: &norn_kernel::PrincipalInputsRequest<'_>,
    ) -> Result<norn_kernel::ActionPrincipalInputs, norn_kernel::UnresolvedPrincipalInput> {
        let caller = self
            .member(request.actor)
            .filter(|_| !self.caller.is_acting());
        let policy = self.action_policy();
        crate::principal_inputs::resolve(caller.as_ref(), policy.as_deref(), self.table, request)
    }

    fn verified_principal(&self, actor: &str) -> Option<norn_cell::flow_run::RunStarter> {
        let caller = self.caller.current();
        caller
            .filter(|caller| caller.subject_id == actor)
            .map(crate::runs::principal_of)
    }

    fn admits_model(&self, object_types: &[ObjectTypeDef]) -> Result<(), Refusal> {
        ReadRules::compile(object_types)
            .map(|_| ())
            .map_err(|error| {
                Refusal::new(
                    http::StatusCode::CONFLICT,
                    "defs.migration_refused",
                    "the candidate definitions cannot carry the cell's live data",
                    format!(
                        "the cell's read rules do not compile for the candidate model: {}",
                        error.0
                    ),
                )
            })
    }

    fn reveal(&self, actor: &str, marking_id: &str) -> bool {
        self.reveal
            .read()
            .ok()
            .and_then(|slot| slot.clone())
            .is_some_and(|policy| {
                self.caller.reveals_for(
                    policy,
                    actor,
                    |caller| !self.table.capabilities(&caller.roles).is_empty(),
                    marking_id,
                )
            })
    }

    fn declassify(&self, actor: &str, marking_id: &str) -> bool {
        self.reveal
            .read()
            .ok()
            .and_then(|slot| slot.clone())
            .is_some_and(|policy| {
                self.caller.declassifies_for(
                    policy,
                    actor,
                    |caller| !self.table.capabilities(&caller.roles).is_empty(),
                    marking_id,
                )
            })
    }

    fn disclose_refusal_detail(&self, request: &RefusalDetailRequest<'_>) -> bool {
        scope_key(request.scope) == self.key
            && self
                .disclosure_request(request)
                .is_some_and(|(pdp, access)| {
                    norn_api::refusal_disclosure::pdp_discloses(&pdp, request, &access)
                })
    }

    fn authorize_automation_grant(
        &self,
        request: &norn_api::authz::AutomationGrantRequest<'_>,
    ) -> Result<norn_api::authz::VerifiedAutomationGrant, Refusal> {
        if scope_key(request.scope) != self.key {
            return Err(norn_api::authz::read_denied());
        }
        let parent_grant_ids = self
            .member(request.actor)
            .zip(self.action_policy())
            .and_then(|(caller, policy)| {
                policy.authorize_automation_grant(
                    &caller,
                    &request.action.action_id,
                    request.matched_types,
                )
            })
            .ok_or_else(norn_api::authz::read_denied)?;
        Ok(norn_api::authz::VerifiedAutomationGrant { parent_grant_ids })
    }

    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        if self.base_read_permitted(request) && self.declared_permits(request.access) {
            Ok(())
        } else {
            DenyAll.read(request)
        }
    }

    fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
        self.base_read_permitted(request) && self.declared_unconditional(request.access)
    }

    fn uniform_row_read(&self, request: &ReadRequest<'_>) -> Option<bool> {
        if !self.base_read_permitted(request) {
            return Some(false);
        }
        let Some(reads) = crate::reads::current(&self.reads) else {
            return Some(false);
        };
        if !reads.governs_range(&request.access.resource().object_type) {
            return Some(true);
        }
        self.caller
            .with_matching(&request.access.principal().subject_id, |caller| {
                reads.uniform_decision(caller, request.access)
            })
            .unwrap_or(Some(false))
    }
}

/// The PDP request the cell's mappings build for `capability` on the
/// collection `object_type` (resource id and type are the type).
#[must_use]
pub fn collection_access(
    scope: &CellScope,
    subject: &str,
    capability: ReadCapability,
    object_type: &str,
) -> norn_kernel::authz::AccessRequest {
    collection_access_key(&scope_key(scope), subject, capability, object_type)
}

/// The subject id a declared role is decided under when no caller holds it:
/// a role is asked about, never a person, so no grant of a real subject is
/// built or kept for it.
#[must_use]
pub fn role_subject(role: &str) -> String {
    format!("norn:role/{role}")
}

pub use crate::role_reads::RoleReads;

/// The cell's object read mapping (HOST-READ-2/3): the collection request, or
/// for one row the same request naming that row's id and type. Nothing in a
/// request chooses the principal, scope or capability.
pub struct CellObjectAccess;

impl norn_api::object_routes::ObjectAccess for CellObjectAccess {
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&norn_cell::ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        let mut request = collection_access(scope, actor, capability, object_type);
        if let Some(row) = row {
            let resource = request.resource_mut();
            row.object_type.clone_into(&mut resource.object_type);
            row.id.clone_into(&mut resource.id);
            resource.attributes = crate::reads::row_attributes(&row.values);
        }
        Ok(request)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "caller slot scenarios")]
mod caller_slot_tests {
    use super::{Caller, CallerSlot};

    fn caller(subject: &str) -> Caller {
        Caller {
            subject_id: subject.to_owned(),
            roles: Vec::new(),
            actor_kind: "user",
            role_table: "test",
            accountable_person: Some(subject.to_owned()),
            attributes: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn caller_slots_match_thread_local_request_histories() {
        crate::property::assert_hegel(8, |case| {
            let count = case.draw(
                norn_testkit::hegel::generators::integers::<usize>()
                    .min_value(2)
                    .max_value(6),
            );
            let slot = CallerSlot::default();
            let barrier = std::sync::Barrier::new(count);
            std::thread::scope(|scope| {
                for id in 0..count {
                    let (slot, barrier) = (&slot, &barrier);
                    scope.spawn(move || {
                        let subject = format!("user-{id}");
                        slot.record(Some(caller(&subject)));
                        let mut seen = Vec::new();
                        for turn in 0..=count {
                            barrier.wait();
                            seen.push(slot.current().map(|c| c.subject_id));
                            barrier.wait();
                            if id == turn {
                                slot.record(None);
                            }
                        }
                        let model: Vec<_> = (0..=count)
                            .map(|turn| (turn <= id).then(|| subject.clone()))
                            .collect();
                        assert_eq!(seen, model, "{count} callers, caller {id}");
                    });
                }
            });
            assert_eq!(slot.current(), None);
        });
    }
}
