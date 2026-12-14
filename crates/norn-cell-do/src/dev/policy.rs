//! The dev host's server policy: the local developer named by the project
//! manifest, and a second local reviewer, each holding every grant on a
//! loopback-only cell (DEV-LOOPBACK-1).
//!
//! A principal comes only from a session bearer token: `.norn/dev.token`
//! names the manifest's actor, `.norn/dev.reviewer.token` the reviewer
//! (`<actor>+reviewer`); any other caller is denied by default. The reviewer
//! exists so an approval can be demonstrated locally: the requester of a
//! parked call never decides it, so a second local principal decides
//! (DEV-REVIEWER-1). Both hold every role of the hosted grant table, so an
//! approval's declared decider roles are the hosted ones. This is server
//! policy, stated on every `ready` event, never client logic.
//!
//! DEV-ACCESS-1: holding every role is not holding every action. An action
//! whose `access` names a policy is decided by that policy for each local
//! principal, by the hosted cell's own [`ActionPolicy`] compiled from the
//! active revision (its roles, scope and resource conditions, the caller's
//! verified `id` included), so a rule such as "the requester never approves
//! their own request" refuses on `norn dev` exactly as it does hosted. A
//! governed action whose policy does not compile is refused, never allowed.
//! An action that names no policy stays callable by the developer and the
//! reviewer only (a hosted cell would not serve it at all); the `ready`
//! event lists them.
//!
//! DEV-PRINCIPALS-1: a project may name more local principals
//! (`dev.principals` in `norn.json`), each holding exactly the roles it
//! declares and no role of the hosted table, so a pack whose access policy
//! names its own roles can be acted on, and refused, by role on `norn dev`
//! as on a cell that grants those roles. Each has its own session token
//! (`.norn/dev.principal.<n>.token`, listed in `.norn/dev.json`). Like the
//! developer and the reviewer it reads what the hosted grant table gives its
//! roles, under the declared read rules; what it may *do* is narrowed: each
//! call by the active policy (an action no policy governs is refused to it, as a hosted cell serves none),
//! each decision by its declared decider roles held alongside some grant of
//! the hosted table (as a hosted cell decides it), and every hosted-admin
//! operation
//! (writing definitions, syncing sources, managing connections, provisioning,
//! starting runs) by the hosted grant table over its declared roles, so a
//! pack role that table does not name holds none of them.
//!
//! DEV-READ-1: holding every role is not reading every row either. A
//! type the active revision's `norn.read` rules govern is read by each local
//! principal exactly as a hosted cell's [`crate::reads::DeclaredReads`]
//! decides it for a caller holding the same roles (the developer and the
//! reviewer hold the hosted table's), so a cashier never sees a manager-only
//! till amount on `norn dev`. A read also needs the hosted grant table to give
//! the actor's roles that capability. Rules that do not compile deny every read.
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock, RwLock};

use crate::actions::ActionPolicy;
use crate::policy::{Caller, CallerSlot, DEMO_GRANTS, RUN_STARTERS};
use crate::principal::PrincipalResolver;
use crate::reads::{DeclaredReads, ReadStage};
use norn_api::authz::{
    AccessRequest, Authorizer, DenyAll, Operation, ReadCapability, ReadRequest,
    RefusalDetailRequest,
};
use norn_api::definition_routes::DefinitionKinds;
use norn_api::refusal::Refusal;
use norn_cell::flow_run::RunStarter;
use norn_kernel::{
    ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest,
};

/// The reviewer's actor: the manifest's actor with this suffix.
pub(crate) const REVIEWER_SUFFIX: &str = "+reviewer";

/// The local reviewer of the manifest's `actor`.
pub(crate) fn reviewer(actor: &str) -> String {
    format!("{actor}{REVIEWER_SUFFIX}")
}

/// The retained-definition kinds the dev host admits: the hosted host's
/// (`crate::tenant::host_kinds` over [`DEMO_GRANTS`]), so an approval,
/// flow or binding that admits on a hosted cell admits here.
pub(crate) fn dev_kinds() -> &'static DefinitionKinds {
    static KINDS: OnceLock<DefinitionKinds> = OnceLock::new();
    KINDS.get_or_init(|| crate::tenant::host_kinds(&DEMO_GRANTS))
}

fn demo_roles() -> Vec<String> {
    static ROLES: OnceLock<Vec<String>> = OnceLock::new();
    ROLES
        .get_or_init(|| {
            DEMO_GRANTS
                .entries
                .iter()
                .map(|(role, _)| (*role).to_owned())
                .collect()
        })
        .clone()
}

/// The policies of the active revision: its action policy (DEV-ACCESS-1),
/// declared read rules, and reveal rules, each compiled or why it failed.
pub(crate) struct DevPolicies {
    actions: Result<Option<Arc<ActionPolicy>>, String>,
    reads: Result<Arc<DeclaredReads>, String>,
    reveal: Result<Option<Arc<crate::reveal::RevealPolicy>>, String>,
}

/// Where the active revision's policies are installed.
pub(crate) type DevActions = Arc<RwLock<DevPolicies>>;

/// A new, empty slot: no governed action is callable and no read rule is
/// declared until the first revision's policies are compiled into it.
pub(crate) fn dev_actions() -> DevActions {
    Arc::new(RwLock::new(DevPolicies {
        actions: Ok(None),
        reads: Ok(Arc::new(DeclaredReads::none())),
        reveal: Ok(None),
    }))
}

/// The active revision's action policy and the actions no policy governs.
type Compiled = (Option<ActionPolicy>, Vec<String>);

/// The active revision's action policy, declared read rules, and reveal policy.
type CompiledSet = (
    Result<Compiled, String>,
    Result<DeclaredReads, String>,
    Result<Option<crate::reveal::RevealPolicy>, String>,
);

fn compile_actions<E: norn_cell::engine::SqlEngine>(
    host: &norn_api::host::DevHost<E>,
) -> CompiledSet {
    match host.active_definitions() {
        Ok(Some(active)) => compile_set(&active.canonical_set, host.scope()),
        Ok(None) => (Ok((None, Vec::new())), Ok(DeclaredReads::none()), Ok(None)),
        Err(refusal) => (
            Err(refusal.explanation.clone()),
            Err(refusal.explanation.clone()),
            Err(refusal.explanation),
        ),
    }
}

fn compile_set(canonical_set: &str, scope: &norn_api::scope::CellScope) -> CompiledSet {
    match norn_api::kernel_set::retained_artifacts(canonical_set) {
        Ok(artifacts) => (
            compile_governed(&artifacts, scope),
            crate::reads::compile_artifacts(&artifacts),
            compile_reveal(&artifacts, scope),
        ),
        Err(reason) => (Err(reason.clone()), Err(reason.clone()), Err(reason)),
    }
}

fn compile_reveal(
    artifacts: &[norn_ir::ArtifactEnvelope],
    scope: &norn_api::scope::CellScope,
) -> Result<Option<crate::reveal::RevealPolicy>, String> {
    let model =
        norn_api::kernel_set::kernel_model(artifacts).map_err(|error| format!("{error:?}"))?;
    crate::reveal::RevealPolicy::compile(&model, artifacts, scope).map_err(|error| error.0)
}

fn compile_governed(
    artifacts: &[norn_ir::ArtifactEnvelope],
    scope: &norn_api::scope::CellScope,
) -> Result<Compiled, String> {
    let model =
        norn_api::kernel_set::kernel_model(artifacts).map_err(|error| format!("{error:?}"))?;
    let ungoverned = artifacts
        .iter()
        .filter(|artifact| artifact.kind() == norn_ir::ArtifactKind::Action)
        .filter_map(|artifact| {
            let action: norn_ir::ActionRoot =
                serde_json::to_value(artifact.payload.to_json_value())
                    .and_then(serde_json::from_value)
                    .ok()?;
            action.access.is_none().then_some(action.action_id)
        })
        .collect();
    let policy = ActionPolicy::compile(&model, artifacts, scope).map_err(|error| error.0)?;
    Ok((policy, ungoverned))
}

/// Compile the action policy of `host`'s active revision into `slot`, as a
/// hosted cell does after each install. Returns the actions no policy
/// governs (which the developer and the reviewer alone may call), or why the
/// revision's policies did not compile (then no governed action is served).
pub(crate) fn refresh_actions<E: norn_cell::engine::SqlEngine>(
    slot: &DevActions,
    host: &norn_api::host::DevHost<E>,
) -> Result<Vec<String>, String> {
    store(slot, compile_actions(host))
}

/// compile the policy of the revision an install just committed
/// (`canonical_set`, as its transaction wrote it) into `slot`, before the
/// definitions lock is released: no readback stands between the commit and
/// the policy that governs it.
pub(crate) fn install_actions(
    slot: &DevActions,
    canonical_set: &str,
    scope: &norn_api::scope::CellScope,
) -> Result<Vec<String>, String> {
    store(slot, compile_set(canonical_set, scope))
}

fn store(slot: &DevActions, (compiled, reads, reveal): CompiledSet) -> Result<Vec<String>, String> {
    let (actions, answer) = match compiled {
        Ok((policy, ungoverned)) => (Ok(policy.map(Arc::new)), Ok(ungoverned)),
        Err(reason) => (Err(reason.clone()), Err(reason)),
    };
    let stored = DevPolicies {
        actions,
        reads: reads.map(Arc::new),
        reveal: reveal.map(|policy| policy.map(Arc::new)),
    };
    match slot.write() {
        Ok(mut guard) => *guard = stored,
        Err(poisoned) => *poisoned.into_inner() = stored,
    }
    answer
}

/// The project's named local principals (DEV-PRINCIPALS-1): each actor and
/// exactly the roles it holds.
pub(crate) type NamedPrincipals = Arc<BTreeMap<String, Vec<String>>>;

thread_local! {
    static DEV_TIMER_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct DevTimerGuard(bool);

impl Drop for DevTimerGuard {
    fn drop(&mut self) {
        DEV_TIMER_ACTIVE.with(|flag| flag.set(self.0));
    }
}

fn active_dev_timer(actor: &str) -> bool {
    actor == norn_api::timers::TIMER_PRINCIPAL && DEV_TIMER_ACTIVE.with(std::cell::Cell::get)
}

fn dev_timer_caller() -> Caller {
    Caller {
        subject_id: norn_api::timers::TIMER_PRINCIPAL.into(),
        roles: vec![norn_api::timers::TIMER_ROLE.into()],
        actor_kind: "service",
        role_table: DEMO_GRANTS.version,
        accountable_person: None,
        attributes: BTreeMap::new(),
    }
}

/// Every grant to exactly the local actors; default deny for everyone else.
/// Governed actions are decided by the active revision's policy
/// (DEV-ACCESS-1).
pub(crate) struct LocalDeveloper {
    pub(crate) actors: Vec<String>,
    /// The named principals and their roles (DEV-PRINCIPALS-1).
    named: NamedPrincipals,
    actions: DevActions,
}

impl LocalDeveloper {
    /// The manifest's `actor` and its reviewer, deciding governed actions by
    /// the policy in `actions`.
    pub(crate) fn for_actor(actor: &str, actions: DevActions) -> Self {
        Self {
            actors: vec![actor.to_owned(), reviewer(actor)],
            named: NamedPrincipals::default(),
            actions,
        }
    }

    /// These local principals and the project's `named` ones, each holding
    /// only its declared roles (DEV-PRINCIPALS-1).
    pub(crate) fn with_named(mut self, named: NamedPrincipals) -> Self {
        self.actors.extend(named.keys().cloned());
        self.named = named;
        self
    }

    fn is(&self, actor: &str) -> bool {
        self.actors.iter().any(|local| local == actor)
    }

    fn caller(&self, actor: &str) -> Caller {
        local_caller(actor, &self.named)
    }

    /// Whether local `actor`'s roles hold `capability` in the hosted grant
    /// table, as a hosted cell grants it: a pack role the table does
    /// not name reads nothing on its own.
    fn holds(&self, actor: &str, capability: ReadCapability) -> bool {
        self.is(actor)
            && DEMO_GRANTS
                .capabilities(&local_roles(actor, &self.named))
                .contains(&capability)
    }

    /// The active revision's governed policy, if it compiled.
    fn policy(&self) -> Option<Arc<ActionPolicy>> {
        self.actions
            .read()
            .ok()
            .and_then(|slot| slot.actions.as_ref().ok().cloned().flatten())
    }

    /// The active revision's declared read rules, or `None` when
    /// they did not compile: then every read is denied.
    fn reads(&self) -> Option<Arc<DeclaredReads>> {
        self.actions
            .read()
            .ok()
            .and_then(|slot| slot.reads.as_ref().ok().map(Arc::clone))
    }

    fn reveal_policy(&self) -> Option<Arc<crate::reveal::RevealPolicy>> {
        self.actions
            .read()
            .ok()
            .and_then(|slot| slot.reveal.as_ref().ok().cloned().flatten())
    }

    fn action_governed_slice_permits(
        &self,
        actor: &str,
        scope: &BTreeMap<String, String>,
        action: &norn_ir::ActionRoot,
        declared_type: &norn_ir::ObjectTypeName,
        concrete_type: Option<&norn_ir::ObjectTypeName>,
    ) -> bool {
        let timer = active_dev_timer(actor);
        if (!timer && !self.is(actor))
            || action_scope(scope).is_none_or(|key| scope.len() != 2 || key.environment.is_none())
        {
            return false;
        }
        if action.access.is_none() {
            return !timer
                && !self.named.contains_key(actor)
                && action.declares_slice_type(declared_type);
        }
        let Some(policy) = self.policy() else {
            return false;
        };
        let Some(object_kind) = action
            .effect_program
            .as_ref()
            .map(|effect| effect.target().object_kind)
        else {
            return false;
        };
        let caller = if timer {
            dev_timer_caller()
        } else {
            self.caller(actor)
        };
        policy.action_declares_slice_type(action, declared_type, concrete_type)
            && policy.permits_pre_storage(&caller, &action.action_id, object_kind)
    }

    /// whether local `actor` may read what `access` asks under the
    /// declared read rules, as a hosted cell decides it for a caller holding
    /// the same roles; a type no rule governs stays readable to every local
    /// actor (DEV-LOOPBACK-1).
    fn reads_request(
        &self,
        actor: &str,
        capability: ReadCapability,
        access: &norn_kernel::authz::AccessRequest,
    ) -> bool {
        self.holds(actor, capability)
            && access.capability() == crate::policy::capability_name(capability)
            && access.action_id() == crate::policy::READ_ACTION
            && self
                .reads()
                .is_some_and(|reads| reads.permits_request(&self.caller(actor), access))
    }

    /// whether local `actor` may read, inside an action called in
    /// `scope`, the object `(object_type, id)` with its committed `values`
    /// (`None` when absent), or with `id` the type, every row at once.
    fn action_reads(
        &self,
        actor: &str,
        scope: &BTreeMap<String, String>,
        (object_type, id): (&str, &str),
        values: Option<&norn_kernel::cell_host::JsonObject>,
    ) -> bool {
        let timer = active_dev_timer(actor);
        if !timer && !self.holds(actor, ReadCapability::Values) {
            return false;
        }
        let Some(reads) = self.reads() else {
            return false;
        };
        if !reads.governs(object_type) {
            return !timer;
        }
        let Some(key) = action_scope(scope) else {
            return false;
        };
        let attributes = values.map_or_else(BTreeMap::new, crate::reads::row_attributes);
        let caller = if timer {
            dev_timer_caller()
        } else {
            self.caller(actor)
        };
        reads.permits_slice(
            &caller,
            Some(&key),
            (object_type, id, &key),
            crate::policy::capability_name(norn_api::authz::ReadCapability::Values),
            ReadStage::Row(&attributes),
        )
    }

    /// Whether the active policy governs `action_id`, as a hosted cell's
    /// [`ActionPolicy::callable`] gates a call.
    fn callable(&self, action_id: &str) -> bool {
        self.policy()
            .is_some_and(|policy| policy.callable(action_id))
    }
}

/// The kernel's scope key of an action call's named scope dimensions;
/// `None` (deny) for an unknown dimension or no organization.
fn action_scope(scope: &BTreeMap<String, String>) -> Option<norn_kernel::authz::ScopeKey> {
    if scope.keys().any(|key| {
        !matches!(
            key.as_str(),
            "orgId" | "tenantId" | "workspaceId" | "environmentId" | "businessUnitId"
        )
    }) {
        return None;
    }
    Some(norn_kernel::authz::ScopeKey {
        org: scope.get("orgId")?.clone(),
        tenant: scope.get("tenantId").cloned(),
        workspace: scope.get("workspaceId").cloned(),
        environment: scope.get("environmentId").cloned(),
        business_unit: scope.get("businessUnitId").cloned(),
    })
}

/// The roles a local principal holds: a named principal's declared roles
/// (DEV-PRINCIPALS-1), otherwise every role of the hosted table.
fn local_roles(actor: &str, named: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    named.get(actor).cloned().unwrap_or_else(demo_roles)
}

/// A local principal as the PDP sees it.
fn local_caller(actor: &str, named: &BTreeMap<String, Vec<String>>) -> Caller {
    Caller {
        subject_id: actor.to_owned(),
        roles: local_roles(actor, named),
        actor_kind: "user",
        role_table: DEMO_GRANTS.version,
        accountable_person: Some(actor.to_owned()),
        attributes: std::collections::BTreeMap::new(),
    }
}

impl Authorizer for LocalDeveloper {
    fn with_timer_principal(
        &self,
        deliver: &mut dyn FnMut() -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        let prev = DEV_TIMER_ACTIVE.with(|flag| flag.replace(true));
        let _guard = DevTimerGuard(prev);
        deliver()
    }
    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        if self.reads_request(
            &request.access.principal().subject_id,
            request.capability,
            request.access,
        ) {
            Ok(())
        } else {
            Err(norn_api::authz::read_denied())
        }
    }
    fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
        let access = request.access;
        let actor = &access.principal().subject_id;
        self.read(request).is_ok()
            && self
                .reads()
                .is_some_and(|reads| reads.unconditional(&self.caller(actor), access))
    }
    fn supports_action_reference_lineage(&self, action: &norn_ir::ActionRoot) -> bool {
        let policy = self.policy();
        let reads = self.reads();
        crate::action_lineage::supports_action_reference_lineage(
            action,
            policy.as_deref(),
            reads.as_deref(),
            true,
        )
    }
    fn action(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        let denied = || ActionDenial::Forbidden {
            reason: norn_api::refusal::codes::AUTHZ_DENIED.into(),
        };
        let timer = active_dev_timer(request.actor);
        if !timer && !self.is(request.actor) {
            return Err(denied());
        }
        if request.action.access.is_none() {
            return if timer || self.named.contains_key(request.actor) {
                Err(denied())
            } else {
                Ok(())
            };
        }
        let policy = self.policy().ok_or_else(denied)?;
        let caller = if timer {
            dev_timer_caller()
        } else {
            self.caller(request.actor)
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
                self.action_reads(
                    request.actor,
                    request.scope,
                    (request.target.object_type.as_str(), &request.target.key),
                    request.target_values,
                )
            };
        if allowed {
            Ok(())
        } else {
            Err(ActionDenial::Invisible)
        }
    }
    fn action_read_type(
        &self,
        request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        if request.action.slice_read_policy == norn_ir::SliceReadPolicy::ActionGoverned {
            return if self.action_governed_slice_permits(
                request.actor,
                request.scope,
                request.action,
                request.object_type,
                None,
            ) {
                Ok(())
            } else {
                Err(ActionDenial::Invisible)
            };
        }
        let timer = active_dev_timer(request.actor);
        if !timer && !self.holds(request.actor, ReadCapability::Values) {
            return Err(ActionDenial::Invisible);
        }
        let reads = self.reads().ok_or(ActionDenial::Invisible)?;
        let object_type = request.object_type.as_str();
        if timer && !reads.governs(object_type) {
            return Err(ActionDenial::Invisible);
        }
        let key = action_scope(request.scope)
            .filter(|scope| request.scope.len() == 2 && scope.environment.is_some())
            .ok_or(ActionDenial::Invisible)?;
        let actor_kind = if timer {
            norn_kernel::authz::ActorKind::Service
        } else {
            norn_kernel::authz::ActorKind::User
        };
        let access = crate::actions::collection_access_key_for(
            &key,
            request.actor,
            actor_kind,
            ReadCapability::Values,
            object_type,
        );
        let caller = if timer {
            dev_timer_caller()
        } else {
            self.caller(request.actor)
        };
        let permitted = if request.is_multi_row() {
            reads.unconditional_slice(&caller, &access)
        } else {
            reads.permits_slice_request(&caller, &access)
        };
        if permitted {
            Ok(())
        } else {
            Err(ActionDenial::Invisible)
        }
    }
    fn verified_principal(&self, actor: &str) -> Option<RunStarter> {
        self.is(actor).then(|| RunStarter {
            subject: actor.to_owned(),
            actor_kind: "user".to_owned(),
            roles: local_roles(actor, &self.named),
            role_table: DEMO_GRANTS.version.to_owned(),
            accountable_person: Some(actor.to_owned()),
        })
    }
    fn reveal(&self, actor: &str, marking_id: &str) -> bool {
        self.is(actor)
            && self
                .reveal_policy()
                .is_some_and(|policy| policy.reveals(&self.caller(actor), marking_id))
    }
    fn declassify(&self, actor: &str, marking_id: &str) -> bool {
        self.is(actor)
            && self
                .reveal_policy()
                .is_some_and(|policy| policy.declassifies(&self.caller(actor), marking_id))
    }
    fn disclose_refusal_detail(&self, request: &RefusalDetailRequest<'_>) -> bool {
        self.is(request.actor)
    }
    fn authorize_automation_grant(
        &self,
        request: &norn_api::authz::AutomationGrantRequest<'_>,
    ) -> Result<norn_api::authz::VerifiedAutomationGrant, Refusal> {
        if !self.is(request.actor) || request.matched_types.is_empty() {
            return Err(norn_api::authz::read_denied());
        }
        if request.action.access.is_none() {
            if self.named.contains_key(request.actor) {
                return Err(norn_api::authz::read_denied());
            }
            return Ok(norn_api::authz::VerifiedAutomationGrant {
                parent_grant_ids: vec!["norn.dev.local_developer".to_owned()],
            });
        }
        let parent_grant_ids = self
            .policy()
            .and_then(|policy| {
                policy.authorize_automation_grant(
                    &self.caller(request.actor),
                    &request.action.action_id,
                    request.matched_types,
                )
            })
            .ok_or_else(norn_api::authz::read_denied)?;
        Ok(norn_api::authz::VerifiedAutomationGrant { parent_grant_ids })
    }
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        if request
            .actor
            .is_some_and(|actor| self.grants(actor, &request.operation))
        {
            Ok(())
        } else {
            DenyAll.authorize(request)
        }
    }
}

impl LocalDeveloper {
    /// Whether the local `actor` may perform `operation`. The developer and
    /// the reviewer hold every grant of the loopback cell (DEV-LOOPBACK-1).
    /// A named principal (DEV-PRINCIPALS-1) holds only what its declared
    /// roles hold, decided as a hosted cell's [`crate::policy::ReadPolicy`]
    /// decides them: it reads; it calls only an action the active policy
    /// governs (which still decides each call); it decides only a decision
    /// one of its roles may decide, and only while its roles hold some grant
    /// of the hosted table; and it writes definitions, syncs sources, manages
    /// connections, provisions or starts runs only when the hosted grant
    /// table gives its roles that.
    fn grants(&self, actor: &str, operation: &Operation) -> bool {
        if active_dev_timer(actor) {
            return matches!(
                operation,
                Operation::CallAction(action_id) if self.callable(action_id)
            );
        }
        if !self.is(actor) {
            return false;
        }
        let Some(roles) = self.named.get(actor) else {
            return true;
        };
        match operation {
            Operation::ReadDefinitions => true,
            Operation::CallAction(action_id) => self.callable(action_id),
            Operation::Decide {
                roles: deciders, ..
            } => {
                !DEMO_GRANTS.capabilities(roles).is_empty()
                    && roles.iter().any(|held| deciders.contains(held))
            }
            Operation::WriteDefinitions
            | Operation::SyncSource(_)
            | Operation::ManageConnection(_)
            | Operation::RevokeConnectionGrant(_) => DEMO_GRANTS.writes_definitions(roles),
            Operation::ProvisionCell => DEMO_GRANTS.provisions(roles),
            Operation::StartRun(_) => RUN_STARTERS.starts(&DEMO_GRANTS, roles),
        }
    }
}

/// The session tokens are the only credentials; each names one local actor.
/// The verified actor is recorded in the slot for the request, as a hosted
/// resolver records its caller, so an approved call commits as its requester
/// and a run's steps act as its starter (ACTION-STEP-1).
pub(crate) struct DevPrincipals {
    /// `(bearer, actor)` pairs.
    sessions: Vec<(String, String)>,
    /// The named principals' roles (DEV-PRINCIPALS-1).
    named: NamedPrincipals,
    slot: CallerSlot,
}

impl DevPrincipals {
    /// The resolver of these `(bearer, actor)` sessions.
    pub(crate) fn new(sessions: Vec<(String, String)>) -> Self {
        Self {
            sessions,
            named: NamedPrincipals::default(),
            slot: CallerSlot::default(),
        }
    }

    /// The same resolver, recording a named principal with its own roles.
    pub(crate) fn with_named(mut self, named: NamedPrincipals) -> Self {
        self.named = named;
        self
    }
}

impl Drop for DevPrincipals {
    fn drop(&mut self) {
        for (bearer, _) in &mut self.sessions {
            zeroize::Zeroize::zeroize(bearer);
        }
    }
}

impl PrincipalResolver for DevPrincipals {
    fn resolve(&self, authorization: Option<&str>, _now: u64) -> Option<String> {
        let presented = authorization.and_then(|value| value.strip_prefix("Bearer "));
        let mut found = None;
        for (bearer, actor) in &self.sessions {
            let same = presented.is_some_and(|presented| {
                presented.len() == bearer.len()
                    && presented
                        .bytes()
                        .zip(bearer.bytes())
                        .fold(0_u8, |seen, (a, b)| seen | (a ^ b))
                        == 0
            });
            if same {
                found = Some(actor.clone());
            }
        }
        self.slot.record(
            found
                .as_deref()
                .map(|actor| local_caller(actor, &self.named)),
        );
        found
    }
    fn end_request(&self) {
        self.slot.record(None);
    }
    fn caller(&self) -> Option<&CallerSlot> {
        Some(&self.slot)
    }
}

pub(crate) use crate::questions::DerivedQuestions as DevMetrics;
