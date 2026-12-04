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

/// The policies of the active revision: its action policy (DEV-ACCESS-1) and
/// its declared read rules, each compiled or why it did not compile.
pub(crate) struct DevPolicies {
    actions: Result<Option<Arc<ActionPolicy>>, String>,
    reads: Result<Arc<DeclaredReads>, String>,
}

/// Where the active revision's policies are installed.
pub(crate) type DevActions = Arc<RwLock<DevPolicies>>;

/// A new, empty slot: no governed action is callable and no read rule is
/// declared until the first revision's policies are compiled into it.
pub(crate) fn dev_actions() -> DevActions {
    Arc::new(RwLock::new(DevPolicies {
        actions: Ok(None),
        reads: Ok(Arc::new(DeclaredReads::none())),
    }))
}

/// The active revision's action policy and the actions no policy governs.
type Compiled = (Option<ActionPolicy>, Vec<String>);

/// The active revision's action policy and declared read rules.
type CompiledSet = (Result<Compiled, String>, Result<DeclaredReads, String>);

fn compile_actions<E: norn_cell::engine::SqlEngine>(
    host: &norn_api::host::DevHost<E>,
) -> CompiledSet {
    match host.active_definitions() {
        Ok(Some(active)) => compile_set(&active.canonical_set, host.scope()),
        Ok(None) => (Ok((None, Vec::new())), Ok(DeclaredReads::none())),
        Err(refusal) => (Err(refusal.explanation.clone()), Err(refusal.explanation)),
    }
}

fn compile_set(canonical_set: &str, scope: &norn_api::scope::CellScope) -> CompiledSet {
    match norn_api::kernel_set::retained_artifacts(canonical_set) {
        Ok(artifacts) => (
            compile_governed(&artifacts, scope),
            crate::reads::compile_artifacts(&artifacts),
        ),
        Err(reason) => (Err(reason.clone()), Err(reason)),
    }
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

fn store(slot: &DevActions, (compiled, reads): CompiledSet) -> Result<Vec<String>, String> {
    let (actions, answer) = match compiled {
        Ok((policy, ungoverned)) => (Ok(policy.map(Arc::new)), Ok(ungoverned)),
        Err(reason) => (Err(reason.clone()), Err(reason)),
    };
    let stored = DevPolicies {
        actions,
        reads: reads.map(Arc::new),
    };
    match slot.write() {
        Ok(mut guard) => *guard = stored,
        // A poisoned slot still takes the new policy: never the old one.
        Err(poisoned) => *poisoned.into_inner() = stored,
    }
    answer
}

/// The project's named local principals (DEV-PRINCIPALS-1): each actor and
/// exactly the roles it holds.
pub(crate) type NamedPrincipals = Arc<BTreeMap<String, Vec<String>>>;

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
        if !self.holds(actor, ReadCapability::Values) {
            return false;
        }
        let Some(reads) = self.reads() else {
            return false;
        };
        if !reads.governs(object_type) {
            return true;
        }
        let Some(key) = action_scope(scope) else {
            return false;
        };
        let attributes = values.map_or_else(BTreeMap::new, crate::reads::row_attributes);
        reads.permits_slice(
            &self.caller(actor),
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
    }
}

impl Authorizer for LocalDeveloper {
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
    fn action(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        let denied = || ActionDenial::Forbidden {
            reason: norn_api::refusal::codes::AUTHZ_DENIED.into(),
        };
        if !self.is(request.actor) {
            return Err(denied());
        }
        if request.action.access.is_none() {
            return if self.named.contains_key(request.actor) {
                Err(denied())
            } else {
                Ok(())
            };
        }
        let policy = self.policy().ok_or_else(denied)?;
        policy.decide(&self.caller(request.actor), request)
    }
    fn action_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if self.action_reads(
            request.actor,
            request.scope,
            (request.target.object_type.as_str(), &request.target.key),
            request.target_values,
        ) {
            Ok(())
        } else {
            Err(ActionDenial::Invisible)
        }
    }
    fn action_read_type(
        &self,
        request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        if !self.holds(request.actor, ReadCapability::Values) {
            return Err(ActionDenial::Invisible);
        }
        let reads = self.reads().ok_or(ActionDenial::Invisible)?;
        let key = action_scope(request.scope)
            .filter(|scope| request.scope.len() == 2 && scope.environment.is_some())
            .ok_or(ActionDenial::Invisible)?;
        let object_type = request.object_type.as_str();
        let access = crate::actions::collection_access_key(
            &key,
            request.actor,
            ReadCapability::Values,
            object_type,
        );
        let caller = self.caller(request.actor);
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
        // A local actor holds its roles (APPROVAL-1: the requester a gated
        // call parks for and commits as).
        self.is(actor).then(|| RunStarter {
            subject: actor.to_owned(),
            actor_kind: "user".to_owned(),
            roles: local_roles(actor, &self.named),
            role_table: DEMO_GRANTS.version.to_owned(),
            accountable_person: Some(actor.to_owned()),
        })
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
        // Every token is compared in full: equal length first, then every
        // byte, with no early exit on a prefix or on an earlier match.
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
        // Every request records first, possibly nobody.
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

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "dev-host question fixtures"
)]
pub(super) mod tests {
    //! The dev host answers ad-hoc questions over the metrics its active
    //! revision derives, through the same dispatch the HTTP transport uses,
    //! and re-derives them when a new revision is installed.
    use super::*;
    use crate::seed::governed::GovernedCommit as _;
    use crate::server::{Request, handle_with};
    use norn_api::host::DevHost;
    use norn_api::question_routes::AdHocQuestions;
    use norn_api::scope::CellScope;
    use norn_cell::CellStore;
    use norn_cell::engine::NativeEngine;
    use norn_cell::{CommitBatch, FactWriteRow, StoreOptions};
    use norn_ir::{Decimal, RuntimeValue};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    pub(in crate::dev) const ACTOR: &str = "dev@example";
    const BEARER: &str = "test-bearer-0123456789";
    const TYPE: &str = "shop.Sale";

    pub(in crate::dev) fn scope() -> CellScope {
        CellScope {
            org_id: "org_dev".into(),
            environment_id: "local".into(),
        }
    }

    /// A test project's one type. `amount` and `quantity` are flows, so they
    /// are declared additive; `price` is their declared ratio.
    pub(in crate::dev) fn artifacts(additive: bool) -> Vec<Value> {
        let flow = |scale: u64| {
            if additive {
                json!({"kind": "decimal", "scale": scale, "additivity": {"kind": "additive"}})
            } else {
                json!({"kind": "decimal", "scale": scale})
            }
        };
        let s = scope();
        vec![json!({
            "irVersion": "0.1", "artifactId": format!("{TYPE}.entity"), "kind": "entity",
            "namespace": "shop", "name": "Sale", "version": "0.1.0", "lifecycle": "active",
            "scope": {"orgId": s.org_id, "environmentId": s.environment_id},
            "dependencies": [], "provenance": {"source": "system", "sourcePath": "dev-host test"},
            "payload": {"entityVersion": "2.0", "objectType": {"name": TYPE, "properties": [
                {"id": "amount", "type": flow(2)},
                {"id": "quantity", "type": flow(3)},
                {"id": "region", "type": {"kind": "text"}},
                {"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}}
            ]}}
        })]
    }

    fn sale(key: &str, amount: &str, quantity: &str, region: &str, at: &str) -> FactWriteRow {
        let decimal = |text: &str| RuntimeValue::from(Decimal::parse(text).unwrap());
        FactWriteRow::Put {
            object_type: TYPE.into(),
            key: key.into(),
            values: BTreeMap::from([
                ("amount".into(), decimal(amount)),
                ("quantity".into(), decimal(quantity)),
                ("region".into(), RuntimeValue::from(region)),
                ("occurred_at".into(), RuntimeValue::from(at)),
            ]),
        }
    }

    pub(in crate::dev) fn host(dir: &std::path::Path) -> DevHost<NativeEngine> {
        host_with(dir, 0)
    }

    /// The test host, plus `extra` generated sales over the first week of
    /// November in four regions, committed 1,000 at a time.
    fn host_with(dir: &std::path::Path, extra: usize) -> DevHost<NativeEngine> {
        let admitted = super::super::admit::admit(
            &artifacts(true),
            1_000,
            norn_api::action_admission::Serving::ACTIONS,
        )
        .ok()
        .expect("admitted");
        let engine = NativeEngine::open(&dir.join("cell.sqlite"), StoreOptions::default()).unwrap();
        let mut store = CellStore::provision_definitions(
            engine,
            admitted.model,
            &admitted.input,
            &scope().key(),
        )
        .unwrap();
        store
            .commit(&CommitBatch {
                world: norn_cell::MAIN_WORLD.into(),
                scope: scope().key(),
                logical_time: 2_000,
                writes: vec![
                    sale("s1", "10.00", "2.000", "north", "2026-11-02T10:00:00Z"),
                    sale("s2", "5.50", "1.000", "north", "2026-11-02T12:00:00Z"),
                    sale("s3", "7.25", "3.000", "south", "2026-11-03T09:00:00Z"),
                ],
                ..CommitBatch::default()
            })
            .unwrap();
        let regions = ["north", "south", "east", "west"];
        let days = ["01", "02", "03", "04", "05", "06", "07"];
        let generated: Vec<usize> = (0..extra).collect();
        for (logical_time, chunk) in (2_001..).zip(generated.chunks(1_000)) {
            let writes = chunk
                .iter()
                .map(|&i| {
                    sale(
                        &format!("m{i}"),
                        &format!("{}.{:02}", i % 997, i % 100),
                        "1.000",
                        regions[i % 4],
                        &format!("2026-11-{}T{:02}:00:00Z", days[i % 7], i % 24),
                    )
                })
                .collect();
            store
                .commit(&CommitBatch {
                    world: norn_cell::MAIN_WORLD.into(),
                    scope: scope().key(),
                    logical_time,
                    writes,
                    ..CommitBatch::default()
                })
                .unwrap();
        }
        DevHost::from_store(store, scope(), |command| command.payload.clone())
            .expect("host")
            .with_authorizer(LocalDeveloper::for_actor(ACTOR, dev_actions()))
    }

    fn call(
        host: &DevHost<NativeEngine>,
        metrics: &DevMetrics,
        path: &str,
        body: &Value,
    ) -> (u16, Value) {
        let questions = metrics.questions(host).expect("runtime");
        let principals = DevPrincipals::new(vec![(BEARER.into(), ACTOR.into())]);
        let body = body.to_string();
        let authorization = format!("Bearer {BEARER}");
        let response = handle_with(
            host,
            &principals,
            Some(&questions),
            &Request {
                method: "POST",
                path,
                query: "orgId=org_dev&environmentId=local",
                authorization: Some(&authorization),
                now: 1_800_000_000,
                body: &body,
            },
        );
        (
            response.status,
            serde_json::from_str(&response.body).unwrap(),
        )
    }

    fn get(host: &DevHost<NativeEngine>, metrics: &DevMetrics, path: &str) -> (u16, Value) {
        let questions = metrics.questions(host).expect("runtime");
        let principals = DevPrincipals::new(vec![(BEARER.into(), ACTOR.into())]);
        let authorization = format!("Bearer {BEARER}");
        let response = handle_with(
            host,
            &principals,
            Some(&questions),
            &Request {
                method: "GET",
                path,
                query: "orgId=org_dev&environmentId=local",
                authorization: Some(&authorization),
                now: 1_800_000_000,
                body: "",
            },
        );
        (
            response.status,
            serde_json::from_str(&response.body).unwrap(),
        )
    }

    pub(in crate::dev) fn question(metric: &str) -> Value {
        json!({
            "irVersion": "0.1", "name": "dev.daily", "objectSet": TYPE,
            "aggregate": [{"metric": metric}],
            // The bounded profile groups by a plain property or a week.
            "groupBy": [{"path": {"property": "region"}}],
            "window": {"start": "2026-11-01T00:00:00Z", "end": "2026-11-08T00:00:00Z"},
            "freshness": {"kind": "live", "maxAgeMs": 60000},
            "calendar": "iso_utc"
        })
    }

    pub(in crate::dev) fn metric(
        metrics: &DevMetrics,
        host: &DevHost<NativeEngine>,
        property: &str,
        ratio: bool,
    ) -> String {
        let questions = metrics.questions(host).expect("runtime");
        AdHocQuestions::<NativeEngine>::definitions(&questions)
            .iter()
            .find(|definition| {
                let is_ratio = definition.type_params.numerator.is_some();
                is_ratio == ratio
                    && definition.label.contains(property)
                    && definition
                        .type_params
                        .metric_aggregation_params
                        .as_ref()
                        .is_none_or(|params| params.agg_time_dimension == "occurred_at")
            })
            .map_or_else(
                || {
                    panic!(
                        "no derived {property} metric among {:?}",
                        AdHocQuestions::<NativeEngine>::definitions(&questions)
                            .iter()
                            .map(|d| &d.label)
                            .collect::<Vec<_>>()
                    )
                },
                |definition| definition.name.clone(),
            )
    }

    #[test]
    fn an_ad_hoc_question_is_answered_and_traced_over_the_derived_metrics() {
        let dir = tempfile::tempdir().unwrap();
        let host = host(dir.path());
        let metrics = DevMetrics::new([7_u8; 32], scope());
        let amount = metric(&metrics, &host, "amount", false);
        // The metrics a question may name are listed for the reader.
        let (status, listed) = get(&host, &metrics, "/v1/questions:metrics");
        assert_eq!(status, 200, "{listed}");
        let listed = listed["metrics"].as_array().unwrap();
        let entry = listed
            .iter()
            .find(|metric| metric["name"] == amount.as_str())
            .unwrap();
        assert_eq!(entry["objectType"], TYPE);
        assert_eq!(entry["timeProperty"], "occurred_at");
        // Its values share one unit: nothing to group by or fix.
        assert_eq!(entry["unitPartition"], json!([]));
        let (status, answer) = call(
            &host,
            &metrics,
            "/v1/questions:evaluate",
            &json!({"question": question(&amount)}),
        );
        assert_eq!(status, 200, "{answer}");
        let rows = answer["rows"].as_object().unwrap();
        assert_eq!(rows.len(), 2, "{answer}");
        let totals: Vec<String> = rows
            .values()
            // A total is a JSON number; its text keeps the digits.
            .map(|row| row["totals"][0].to_string())
            .collect();
        assert!(
            totals.iter().any(|total| total.starts_with("15.5")),
            "{totals:?}"
        );
        assert!(
            totals.iter().any(|total| total.starts_with("7.25")),
            "{totals:?}"
        );
        assert_eq!(answer["engine"].as_str(), Some("cell"));
        // The trace of a bucket reaches the objects that contributed to it.
        let (bucket, _) = rows
            .iter()
            .find(|(_, row)| row["totals"][0].to_string().starts_with("15.5"))
            .unwrap();
        let (status, trace) = call(
            &host,
            &metrics,
            "/v1/questions:trace",
            &json!({"question": question(&amount), "lineageRef": answer["lineageRef"], "bucket": bucket}),
        );
        assert_eq!(status, 200, "{trace}");
        // Exactly the bucket's facts contributed; the result it echoes still
        // names every bucket.
        let contributed: Vec<&str> = trace["contributions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["fact"]["key"].as_str().unwrap())
            .collect();
        assert_eq!(contributed, ["s1", "s2"], "{trace}");
    }

    /// A ratio is governed by its operands' type only when both operands sum
    /// the same type; across two types it names none, so every read of it is
    /// refused (admission also authorizes each operand against its own type).
    #[test]
    fn a_ratio_is_governed_by_both_operands_types_or_by_none() {
        let dir = tempfile::tempdir().unwrap();
        let host = host(dir.path());
        let metrics = DevMetrics::new([7_u8; 32], scope());
        let (amount, quantity) = (
            metric(&metrics, &host, "amount", false),
            metric(&metrics, &host, "quantity", false),
        );
        let questions = metrics.questions(&host).expect("runtime");
        let mut definitions = AdHocQuestions::<NativeEngine>::definitions(&questions).to_vec();
        let mut ratio = definitions
            .iter()
            .find(|definition| definition.name == amount)
            .unwrap()
            .clone();
        ratio.name = "dev.price".into();
        ratio.type_params = norn_ir::metric::MetricTypeParams {
            numerator: Some(amount.clone()),
            denominator: Some(quantity.clone()),
            ..norn_ir::metric::MetricTypeParams::default()
        };
        definitions.push(ratio);
        assert_eq!(crate::questions::governed(&definitions, "dev.price"), TYPE);
        assert_eq!(crate::questions::governed(&definitions, &amount), TYPE);
        assert_eq!(crate::questions::governed(&definitions, TYPE), TYPE);
        for definition in &mut definitions {
            if definition.name == quantity {
                definition
                    .type_params
                    .metric_aggregation_params
                    .as_mut()
                    .unwrap()
                    .semantic_model = norn_ir::ObjectTypeName("shop.Other".into());
            }
        }
        assert_eq!(
            crate::questions::governed(&definitions, "dev.price"),
            "dev.price"
        );
    }

    /// The measurement behind the question scan bound ():
    /// `NORN_SCAN_ROWS=<n> cargo test --release --config
    /// 'profile.release.debug-assertions=true' -p norn-cell-do --lib
    /// measure_question_scan -- --ignored --nocapture`, one process per `n`
    /// (the fixtures commit through the kernel path).
    /// Prints the exact engine's time for one ad-hoc evaluation over `n` rows
    /// and the process's peak resident memory during it (Linux only).
    #[test]
    #[ignore = "a measurement, run by hand on the cell host"]
    fn measure_question_scan() {
        fn status(field: &str) -> u64 {
            std::fs::read_to_string("/proc/self/status")
                .unwrap_or_default()
                .lines()
                .find_map(|line| line.strip_prefix(field))
                .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
                .unwrap_or(0)
        }
        let rows: usize = std::env::var("NORN_SCAN_ROWS")
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(10_000);
        let dir = tempfile::tempdir().unwrap();
        let loaded = std::time::Instant::now();
        let host = host_with(dir.path(), rows.saturating_sub(3));
        let load = loaded.elapsed();
        let metrics = DevMetrics::new([7_u8; 32], scope());
        let amount = metric(&metrics, &host, "amount", false);
        let body = json!({"question": question(&amount)});
        let before = status("VmRSS:");
        // Reset the peak so it measures the evaluation, not the load.
        drop(std::fs::write("/proc/self/clear_refs", "5"));
        let mut timings = Vec::new();
        for _ in 0..3 {
            let started = std::time::Instant::now();
            let (status_code, answer) = call(&host, &metrics, "/v1/questions:evaluate", &body);
            timings.push(started.elapsed().as_millis());
            assert_eq!(status_code, 200, "{answer}");
        }
        println!(
            "rows={rows} load_s={:.1} evaluate_ms={timings:?} rss_before_kib={before} peak_kib={}",
            load.as_secs_f64(),
            status("VmHWM:")
        );
    }

    #[test]
    fn the_row_bound_is_the_profiles_question_bound() {
        assert_eq!(
            crate::questions::MAX_ROWS,
            norn_ir::ResourceLimitProfile::norn_limits_v1()
                .question_limits()
                .max_scanned_records
        );
    }

    /// Several group-bys bucket by the tuple of their values, in the
    /// question's order, on whichever engine answers; one stays a scalar.
    #[test]
    fn a_question_groups_by_several_dimensions_as_a_tuple() {
        let dir = tempfile::tempdir().unwrap();
        let host = host(dir.path());
        let metrics = DevMetrics::new([7_u8; 32], scope());
        let amount = metric(&metrics, &host, "amount", false);
        let mut asked = question(&amount);
        asked["groupBy"] = json!([
            {"path": {"property": "region"}},
            {"path": {"property": "occurred_at"}, "grain": "day"}
        ]);
        let (status, answer) = call(
            &host,
            &metrics,
            "/v1/questions:evaluate",
            &json!({"question": asked}),
        );
        assert_eq!(status, 200, "{answer}");
        let rows = answer["rows"].as_object().unwrap();
        let mut buckets: Vec<(Value, String)> = rows
            .values()
            .map(|row| (row["bucket"].clone(), row["totals"][0].to_string()))
            .collect();
        buckets.sort_by_key(|(bucket, _)| bucket.to_string());
        assert_eq!(
            buckets,
            [
                (json!(["north", "2026-11-02"]), "15.5".to_owned()),
                (json!(["south", "2026-11-03"]), "7.25".to_owned()),
            ],
            "{answer}"
        );
        // A tuple row opens its trace by the same key.
        let key = rows
            .keys()
            .find(|key| key.contains("north"))
            .unwrap()
            .clone();
        let (status, trace) = call(
            &host,
            &metrics,
            "/v1/questions:trace",
            &json!({"question": asked, "lineageRef": answer["lineageRef"], "bucket": key}),
        );
        assert_eq!(status, 200, "{trace}");
        assert_eq!(trace["contributions"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn every_derived_sum_is_answered_on_whichever_engine_lowers_it() {
        let dir = tempfile::tempdir().unwrap();
        let host = host(dir.path());
        let metrics = DevMetrics::new([7_u8; 32], scope());
        let questions = metrics.questions(&host).expect("runtime");
        assert_ne!(AdHocQuestions::<NativeEngine>::definitions(&questions), []);
        // Every derived sum answers, on whichever engine lowered it.
        for definition in AdHocQuestions::<NativeEngine>::definitions(&questions)
            .iter()
            .filter(|d| d.type_params.numerator.is_none())
        {
            let (status, answer) = call(
                &host,
                &metrics,
                "/v1/questions:evaluate",
                &json!({"question": question(&definition.name)}),
            );
            assert_eq!(status, 200, "{} {answer}", definition.name);
            assert_eq!(answer["engine"].as_str(), Some("cell"));
        }
    }

    #[test]
    fn a_new_revision_is_derived_again_and_an_undeclared_measure_is_no_metric() {
        let dir = tempfile::tempdir().unwrap();
        let host = host(dir.path());
        let metrics = DevMetrics::new([7_u8; 32], scope());
        let amount = metric(&metrics, &host, "amount", false);
        let active = host.active_definitions().ok().flatten().expect("active");
        let admitted = super::super::admit::admit(
            &artifacts(false),
            3_000,
            norn_api::action_admission::Serving::ACTIONS,
        )
        .ok()
        .expect("admitted");
        host.install_definitions(admitted.model, admitted.input, Some(active.version))
            .expect("installed");
        let questions = metrics.questions(&host).expect("runtime");
        assert!(
            AdHocQuestions::<NativeEngine>::definitions(&questions)
                .iter()
                .all(|definition| definition.name != amount)
        );
        let (status, refused) = call(
            &host,
            &metrics,
            "/v1/questions:evaluate",
            &json!({"question": question(&amount)}),
        );
        assert_ne!(status, 200, "{refused}");
    }

    #[test]
    fn a_profile_counts_the_visible_rows_exactly() {
        let dir = tempfile::tempdir().unwrap();
        let host = host(dir.path());
        let metrics = DevMetrics::new([7_u8; 32], scope());
        let (status, profile) = get(&host, &metrics, &format!("/v1/objects/{TYPE}:profile"));
        assert_eq!(status, 200, "{profile}");
        assert_eq!(profile["rows"], 3);
        assert_eq!(profile["withheldRows"], 0);
        assert_eq!(profile["approximate"], false);
        let property = |name: &str| {
            profile["properties"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["property"] == name)
                .unwrap()
                .clone()
        };
        let amount = property("amount");
        assert_eq!(amount["kind"], "numeric");
        assert_eq!(amount["count"], 3);
        assert_eq!(amount["nulls"], 0);
        assert_eq!(amount["distinct"], 3);
        // The reader's JSON parse keeps the number, not its trailing zeros.
        let number = |value: &Value| value.as_f64().unwrap();
        assert!((number(&amount["min"]) - 5.5).abs() < 1e-9, "{amount}");
        assert!((number(&amount["max"]) - 10.0).abs() < 1e-9, "{amount}");
        let median = amount["quantiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|q| q["percent"] == 50)
            .unwrap();
        assert!((number(&median["value"]) - 7.25).abs() < 1e-9, "{amount}");
        let at = property("occurred_at");
        assert_eq!(at["kind"], "temporal");
        assert_eq!(at["histogram"]["kind"], "day");
        assert_eq!(at["histogram"]["bins"].as_array().unwrap().len(), 2);
        let region = property("region");
        assert_eq!(
            (region["kind"].as_str(), region["distinct"].as_u64()),
            (Some("text"), Some(2))
        );
        let (status, _) = get(&host, &metrics, "/v1/objects/shop.Missing:profile");
        assert_ne!(status, 200);
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "named-principal scenarios"
)]
#[path = "principals_tests.rs"]
mod principals_tests;

#[cfg(test)]
#[path = "read_policy_tests.rs"]
mod read_policy_tests;
