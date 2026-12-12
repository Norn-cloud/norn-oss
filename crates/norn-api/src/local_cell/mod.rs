//! Embedded native local cell runtime shared by `norn test` and `norn dev`.
//!
//! Wraps [`DevHost<NativeEngine>`](crate::host::DevHost) with a deterministic
//! [`ManualClock`], fail-closed scope and `AccessIR` authorization, and real
//! `norn-api` route dispatch (`get_defs`, `plan_definitions`, `apply_definitions`,
//! `call_action`, `get_object_query`, `get_queried_object`).

mod access_eval;
mod durable;
#[cfg(feature = "scenario-harness")]
pub mod evidence;
#[cfg(feature = "scenario-harness")]
mod explore_trace;
#[cfg(feature = "scenario-harness")]
mod function_fixture;
#[cfg(feature = "scenario-harness")]
mod harness;
mod policy;
mod policy_index;
#[cfg(test)]
mod tests;

#[cfg(feature = "scenario-harness")]
pub use function_fixture::{
    ConnectorChaosReport, ConnectorFault, ConnectorFaultSpec, FixtureDispatch, FixtureFault,
};
#[cfg(feature = "scenario-harness")]
pub use harness::{LocalObservationCapture, LocalObservationQuality, ScenarioCell};
pub use policy::LocalActor;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, RwLock};

use http::StatusCode;
use norn_cell::engine::NativeEngine;
use norn_cell::{HostStore, InstalledDefinitionInput, StoreOptions};
use norn_ir::{ArtifactEnvelope, RuntimeObject};
use norn_kernel::Command;
use serde_json::value::RawValue;

use crate::actions::{ActionAnswer, ActionQuery, call_action, decode_action_request};
use crate::cell_definitions::{
    DefinitionsApplied, DefinitionsPlan, apply_definitions_internal, plan_definitions,
};
use crate::clock::{Clock as _, ManualClock};
use crate::definition_routes::{DefinitionKinds, checker_restatement};
use crate::host::{DevHost, PackSeal};
use crate::kernel_set::{self, AdmittedSet, KernelRefusal};
use crate::label_routes::{LabelsQuery, NornLabelsCatalog, get_labels};
use crate::object_query::ObjectQueryParams;
use crate::object_routes::{get_object_query, get_queried_object};
use crate::privacy::{DisclosedObjectQueryPage, DisclosedQueriedObject};
use crate::refusal::{Refusal, RefusalDiagnostic};
use crate::routes::{DefinitionsQuery, DefsResponse, get_defs};
use crate::scope::{CellScope, ScopeQuery};

use self::access_eval::PolicySnapshot;
use self::policy::{
    LocalDisclosure, LocalObjectAccess, LocalPolicy, PolicySlot, STANDARD_ROLES, with_actor,
    with_authority,
};

/// A read's data fence and the policy snapshot captured with it.
type ReadAuthority = ((u64, Option<(u64, u64)>), Arc<PolicySnapshot>);

/// Test seam run once by [`LocalCell::call_action`].
#[cfg(test)]
type AuthorityHook = Box<dyn FnOnce(&LocalCell)>;

#[cfg(test)]
thread_local! {
    /// Test seam: runs once in [`LocalCell::call_action`] after the call's
    /// authority is captured and before the call runs under it.
    static AFTER_ACTION_AUTHORITY: std::cell::RefCell<Option<AuthorityHook>> =
        const { std::cell::RefCell::new(None) };
}

/// Deterministic default starting timestamp (`2026-01-01T00:00:00Z`).
pub const DEFAULT_LOCAL_CLOCK_MS: u64 = 1_767_225_600_000;

const LOCAL_OWNER_ACTOR: &str = "local:owner";

/// Separate startup pack layers for [`LocalCell`].
///
/// Trusted `--base` artifacts enter initial base provisioning (with duplicate
/// `artifactId`s refused fail-closed), while tenant app artifacts always pass
/// through [`LocalCell::apply_definitions`] and can never enter the trusted base.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalCellPacks<'a> {
    /// Trusted base artifacts (`--base`) provisioned into the initial revision.
    pub base_artifacts: &'a [Box<RawValue>],
    /// Tenant app artifacts installed via `apply_definitions`.
    pub app_artifacts: &'a [Box<RawValue>],
}

fn decode_base_artifacts(
    raw_artifacts: &[Box<RawValue>],
) -> Result<Vec<ArtifactEnvelope>, Refusal> {
    let mut base = Vec::with_capacity(raw_artifacts.len());
    let mut seen_ids = BTreeSet::new();
    for raw in raw_artifacts {
        kernel_set::reject_lossy_ir_numbers(raw.get()).map_err(Refusal::invalid)?;
        let rv = norn_ir::RuntimeValue::from_json_text(raw.get())
            .map_err(|error| Refusal::invalid(format!("base artifact JSON invalid: {error}")))?;
        let envelope: ArtifactEnvelope = norn_ir::runtime::decode(&rv)
            .map_err(|error| Refusal::invalid(format!("base artifact decode failed: {error}")))?;
        if !seen_ids.insert(envelope.artifact_id.clone()) {
            return Err(Refusal::invalid(format!(
                "duplicate base artifactId `{}`",
                envelope.artifact_id
            )));
        }
        base.push(envelope);
    }
    Ok(base)
}

fn kernel_refusal_to_refusal(refusal: KernelRefusal) -> Refusal {
    match refusal {
        KernelRefusal::Refused(findings) => {
            let mut out = Refusal::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                crate::cell_definitions::codes::REFUSED,
                "the initial definitions are not admissible",
                "each diagnostic names the rule and where in the submission it applies",
            );
            out.diagnostics = RefusalDiagnostic::from_checker(&findings, "");
            out
        }
        KernelRefusal::Invalid(detail) => {
            let mut out = Refusal::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                crate::cell_definitions::codes::REFUSED,
                "the initial definitions could not be projected",
                detail.clone(),
            );
            out.diagnostics = vec![RefusalDiagnostic {
                code: crate::cell_definitions::codes::REFUSED.to_owned(),
                severity: "error".to_owned(),
                message: detail,
                law: None,
                span: None,
                witness: None,
            }];
            out
        }
    }
}

fn provision_fresh_store(
    engine: NativeEngine,
    seal: Option<&PackSeal>,
    scope: &CellScope,
    base: &[ArtifactEnvelope],
    clock_ms: u64,
) -> Result<HostStore<NativeEngine>, Refusal> {
    for artifact in base {
        if norn_checker::scope_conflict(&scope.as_scope_ref(), &artifact.scope).is_some() {
            return Err(Refusal::invalid(format!(
                "base artifact {} is outside the cell scope",
                artifact.artifact_id
            )));
        }
    }
    let admitted: AdmittedSet =
        kernel_set::admit_initial_base(base).map_err(kernel_refusal_to_refusal)?;
    if let Some(policy) = seal {
        policy.check_initial(&admitted.canonical_set)?;
    }
    let model = crate::host::reopen_model(
        &admitted.canonical_set,
        crate::action_admission::Serving::ACTIONS,
    )?;
    let input = InstalledDefinitionInput {
        canonical_set: admitted.canonical_set,
        registry: Vec::new(),
        receipt_sha256: admitted.receipt_sha256,
        admission_receipt: Some(admitted.receipt),
        readmission: None,
        diff: match seal {
            Some(policy) => serde_json::json!({"packSealPolicy":policy.fingerprint()?}),
            None => serde_json::json!({}),
        },
        installed_at: clock_ms,
        layout: None,
    };
    HostStore::provision_definitions(engine, model, &input, &scope.key()).map_err(Refusal::host)
}

fn open_or_provision_store(
    engine: NativeEngine,
    seal: Option<&PackSeal>,
    scope: &CellScope,
    base: &[ArtifactEnvelope],
    clock_ms: u64,
) -> Result<HostStore<NativeEngine>, Refusal> {
    if let Some(active) = HostStore::read_active_definitions(&engine).map_err(Refusal::host)? {
        let pin = HostStore::read_binding(&engine, "packSealPolicy").map_err(Refusal::host)?;
        PackSeal::check_reopen(seal, pin.as_deref())?;
        let retained =
            kernel_set::retained_artifacts(&active.canonical_set).map_err(Refusal::host)?;
        let model = kernel_set::serving_model_installed(&retained, &active.model_hash)
            .map_err(Refusal::host)?;
        return HostStore::from_engine(engine, model).map_err(Refusal::host);
    }
    provision_fresh_store(engine, seal, scope, base, clock_ms)
}

fn encode_apply_body(artifacts: &[Box<RawValue>], expected_version: u64) -> String {
    let items: Vec<&str> = artifacts.iter().map(|raw| raw.get()).collect();
    format!(
        r#"{{"artifacts":[{}],"expectedVersion":{expected_version}}}"#,
        items.join(",")
    )
}

/// An embedded native cell backed by [`DevHost`] and [`ManualClock`].
pub struct LocalCell {
    host: DevHost<NativeEngine>,
    clock: ManualClock,
    kinds: DefinitionKinds,
    disclosure: LocalDisclosure,
    policies: PolicySlot,
    #[cfg(feature = "scenario-harness")]
    question_cache: crate::question_routes::revision::QuestionCache,
    /// Serializes definitions apply + policy snapshot refresh against all reads
    /// and action calls so no request can observe a new revision under stale
    /// authorization rules.
    definitions_epoch: RwLock<()>,
}

impl LocalCell {
    /// Boot an in-memory local cell for `scope` at deterministic `clock_ms` and
    /// install `packs` through the real admission and apply gates.
    ///
    /// # Errors
    /// Returns a [`Refusal`] when `scope` is blank, the store fails, base
    /// artifacts repeat an id, or definition admission/install refuses.
    pub fn open_in_memory(
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
    ) -> Result<Self, Refusal> {
        let engine = NativeEngine::open_in_memory().map_err(Refusal::host)?;
        Self::open_engine(engine, scope, clock_ms, packs, echo_payload, true, None)
    }

    #[cfg(feature = "scenario-harness")]
    fn open_in_memory_answering(
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
        responder: impl FnMut(&Command<RuntimeObject>) -> RuntimeObject + Send + 'static,
    ) -> Result<Self, Refusal> {
        let engine = NativeEngine::open_in_memory().map_err(Refusal::host)?;
        Self::open_engine(engine, scope, clock_ms, packs, responder, true, None)
    }

    #[cfg(feature = "scenario-harness")]
    fn reopen_in_memory_answering(
        src: &Path,
        scope: CellScope,
        clock_ms: u64,
        responder: impl FnMut(&Command<RuntimeObject>) -> RuntimeObject + Send + 'static,
    ) -> Result<Self, Refusal> {
        Self::validate_scope(&scope)?;
        let engine = NativeEngine::open_in_memory_from_file(src).map_err(Refusal::host)?;
        let pin = HostStore::read_binding(&engine, "packSealPolicy").map_err(Refusal::host)?;
        PackSeal::check_reopen(None, pin.as_deref())?;
        let Some(active) = HostStore::read_active_definitions(&engine).map_err(Refusal::host)?
        else {
            return Err(Refusal::host(
                "cached scenario snapshot has no active definitions",
            ));
        };
        let retained =
            kernel_set::retained_artifacts(&active.canonical_set).map_err(Refusal::host)?;
        let model = kernel_set::serving_model_installed(&retained, &active.model_hash)
            .map_err(Refusal::host)?;
        let store = HostStore::from_engine(engine, model).map_err(Refusal::host)?;
        let host = DevHost::from_store(store, scope, responder)?;
        Self::from_host(host, clock_ms)
    }

    fn validate_scope(scope: &CellScope) -> Result<(), Refusal> {
        scope.admit(Some(&scope.org_id), Some(&scope.environment_id))
    }

    /// Boot or reopen a file-backed `SQLite` local cell at `db_path` for `scope`.
    ///
    /// # Errors
    /// Returns a [`Refusal`] when `scope` is blank, the `SQLite` database cannot be
    /// opened, base artifacts repeat an id, or definition admission/install refuses.
    pub fn open_file(
        db_path: &Path,
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
    ) -> Result<Self, Refusal> {
        let engine = NativeEngine::open(db_path, StoreOptions::default()).map_err(Refusal::host)?;
        Self::open_engine(engine, scope, clock_ms, packs, echo_payload, false, None)
    }

    /// A fresh memory engine stays private through startup, so the policy can
    /// use the receipts just admitted by this process.
    fn open_engine(
        engine: NativeEngine,
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
        responder: impl FnMut(&Command<RuntimeObject>) -> RuntimeObject + Send + 'static,
        fresh_in_memory: bool,
        seal: Option<PackSeal>,
    ) -> Result<Self, Refusal> {
        Self::validate_scope(&scope)?;
        let base = decode_base_artifacts(packs.base_artifacts)?;
        let store = open_or_provision_store(engine, seal.as_ref(), &scope, &base, clock_ms)?;
        let mut host = DevHost::from_store(store, scope.clone(), responder)?;
        if let Some(policy) = seal {
            host = host.with_pack_seal(policy);
            let active = host
                .active_definitions_version()?
                .filter(|v| *v > 0)
                .ok_or_else(|| {
                    Refusal::new(
                        http::StatusCode::FORBIDDEN,
                        "defs.sealed",
                        "the change affects a protected pack",
                        "the retained definition history could not be audited",
                    )
                })?;
            for version in 1..=active {
                host.audit_pack_seal(version)?;
            }
        }
        let cell = Self::new(host, clock_ms, Arc::default());
        cell.capture_authority(!fresh_in_memory)?;
        if !packs.app_artifacts.is_empty() {
            let expected = cell.active_definitions_version()?.unwrap_or(1);
            let body = encode_apply_body(packs.app_artifacts, expected);
            let scope_query = ScopeQuery {
                org_id: Some(scope.org_id),
                environment_id: Some(scope.environment_id),
            };
            let owner = LocalActor::owner(LOCAL_OWNER_ACTOR);
            if body.len() <= crate::provision::MAX_PROVISION_BYTES {
                cell.apply_definitions_inner(&scope_query, Some(&owner), &body, false)?;
            } else {
                cell.install_staged_bundle(&scope_query, &owner, &body)?;
            }
            cell.capture_authority(!fresh_in_memory)?;
        }
        Ok(cell)
    }

    /// Installs an app pack whose apply body exceeds the single-request bound
    /// through the governed definition stage, under the same admission,
    /// install and aggregate caps as `POST /v1/definitions:stage`.
    fn install_staged_bundle(
        &self,
        scope: &ScopeQuery,
        owner: &LocalActor,
        body: &str,
    ) -> Result<(), Refusal> {
        use crate::definition_staging::{
            BeginStageRequest, MAX_STAGE_PART_BYTES, MAX_STAGE_TOTAL_BYTES, StageInstallRequest,
            StagePartRequest, abort_stage, begin_stage, install_stage, put_part,
        };
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD;
        let parts: Vec<&[u8]> = body.as_bytes().chunks(MAX_STAGE_PART_BYTES).collect();
        let total_parts = if body.len() > MAX_STAGE_TOTAL_BYTES {
            1
        } else {
            u32::try_from(parts.len()).unwrap_or(u32::MAX)
        };
        let actor = Some(owner.user_id.as_str());
        let now = self.clock_ms();
        with_actor(Some(owner), || {
            let begin = BeginStageRequest {
                total_parts,
                expected_sha256: crate::uploads::sha256_hex(body.as_bytes()),
                kind: None,
                id: None,
                metadata: None,
                ttl_seconds: None,
                expected_version: None,
                expected_bytes: Some(u64::try_from(body.len()).unwrap_or(u64::MAX)),
            };
            let stage = begin_stage(&self.host, scope, actor, &begin, now)?;
            let outcome = (|| -> Result<(), Refusal> {
                for (index, part) in (0_u32..).zip(&parts) {
                    let request = StagePartRequest {
                        data: None,
                        data_base64: Some(STANDARD.encode(part)),
                        sha256: Some(crate::uploads::sha256_hex(part)),
                    };
                    put_part(
                        &self.host,
                        scope,
                        actor,
                        &stage.stage_id,
                        index,
                        &request,
                        now,
                    )?;
                }
                let install = StageInstallRequest {
                    expected_version: None,
                    signoff: None,
                };
                install_stage(
                    &self.host,
                    scope,
                    actor,
                    &self.kinds,
                    None,
                    (&stage.stage_id, &install, now),
                )
                .map(drop)
            })();
            if outcome.is_err() {
                let _aborted = abort_stage(&self.host, scope, actor, &stage.stage_id, now);
            }
            outcome
        })
    }

    #[cfg(feature = "scenario-harness")]
    fn from_host(host: DevHost<NativeEngine>, clock_ms: u64) -> Result<Self, Refusal> {
        let cell = Self::new(host, clock_ms, Arc::default());
        cell.refresh_policies()?;
        Ok(cell)
    }

    fn new(host: DevHost<NativeEngine>, clock_ms: u64, snapshot: Arc<PolicySnapshot>) -> Self {
        let policies: PolicySlot = Arc::new(RwLock::new(snapshot));
        let policy = LocalPolicy {
            scope: host.scope().clone(),
            policies: Arc::clone(&policies),
        };
        let disclosure = LocalDisclosure::for_scope(host.scope());
        let host = host
            .with_authorizer(policy)
            .with_pseudonym_secret(Some(&disclosure.handle_key));
        let kinds = DefinitionKinds::default()
            .with_roles(STANDARD_ROLES)
            .with_restater(checker_restatement);
        Self {
            host,
            clock: ManualClock::at(clock_ms),
            kinds,
            disclosure,
            policies,
            #[cfg(feature = "scenario-harness")]
            question_cache: crate::question_routes::revision::QuestionCache::default(),
            definitions_epoch: RwLock::new(()),
        }
    }

    fn write_policy_snapshot(&self, snapshot: Arc<PolicySnapshot>) {
        match self.policies.write() {
            Ok(mut slot) => *slot = snapshot,
            Err(poisoned) => *poisoned.into_inner() = snapshot,
        }
    }

    fn refresh_policies(&self) -> Result<(), Refusal> {
        self.prepare_read().map(|_authority| ())
    }

    /// Capture one immutable policy snapshot and its data fence from the
    /// same reader, so the snapshot's definitions version and the data
    /// version are one committed cut. A racing commit or refresh retries
    /// once instead of denying a valid read; a second failure fails closed.
    fn prepare_read(&self) -> Result<ReadAuthority, Refusal> {
        self.capture_authority(true)
            .or_else(|_raced| self.capture_authority(true))
            .inspect_err(|_error| {
                self.write_policy_snapshot(Arc::new(PolicySnapshot::fail_closed()));
            })
    }

    fn capture_authority(&self, verify_receipt: bool) -> Result<ReadAuthority, Refusal> {
        let cell = self.host.cell()?;
        let reader = cell.owner().read();
        let version = crate::object_routes::version_of(&reader)?;
        let foreign = version.1.map(|(_local, foreign)| foreign);
        let identity = reader
            .active_definitions_identity()
            .map_err(Refusal::host)?;
        let Some((def_version, digest)) = identity.as_ref() else {
            return Err(Refusal::host("the active definitions are not installed"));
        };
        let cached = Arc::clone(&*self.policies.read().map_err(Refusal::host)?);
        let refresh = cached.needs_refresh(identity.as_ref(), foreign);
        let snapshot = if !refresh {
            cached
        } else if cached.covers_receipt(digest, foreign) {
            Arc::new(cached.for_revision((*def_version, digest.clone()), foreign))
        } else {
            let installed = reader
                .installed_definitions(Some(*def_version))
                .map_err(Refusal::host)?
                .ok_or_else(|| Refusal::host("the active definitions are not retained"))?;
            if installed.version != *def_version || installed.receipt_sha256 != *digest {
                return Err(Refusal::host("the active definitions changed while read"));
            }
            let snapshot = if verify_receipt {
                crate::routes::verify_retained(&installed, self.scope())?;
                PolicySnapshot::from_canonical_set(&installed.canonical_set)?
            } else {
                PolicySnapshot::from_installed_model(&installed.canonical_set, reader.model())?
            };
            Arc::new(snapshot.for_revision((*def_version, digest.clone()), foreign))
        };
        if crate::object_routes::version_of(&reader)? != version {
            return Err(crate::object_routes::snapshot_moved());
        }
        if refresh {
            self.write_policy_snapshot(Arc::clone(&snapshot));
        }
        Ok((version, snapshot))
    }

    #[cfg(test)]
    fn after_action_authority(&self) {
        if let Some(hook) = AFTER_ACTION_AUTHORITY.with(|slot| slot.borrow_mut().take()) {
            hook(self);
        }
    }

    #[cfg(not(test))]
    #[allow(clippy::unused_self, reason = "the test build runs a seam here")]
    const fn after_action_authority(&self) {}

    /// Physical scope bound to this cell.
    #[must_use]
    pub const fn scope(&self) -> &CellScope {
        self.host.scope()
    }

    /// Current logical clock timestamp in Unix milliseconds.
    #[must_use]
    pub fn clock_ms(&self) -> u64 {
        self.clock.now().as_millis()
    }

    /// Advance the deterministic [`ManualClock`] by `delta_ms` milliseconds.
    #[must_use]
    pub fn advance_clock(&self, delta_ms: u64) -> u64 {
        let next = self.clock_ms().saturating_add(delta_ms);
        self.clock.set(next);
        next
    }

    /// Monotonically advance the logical clock to at least `now_ms` milliseconds.
    #[must_use]
    pub fn advance_clock_to(&self, now_ms: u64) -> u64 {
        self.clock.advance_to(now_ms);
        self.clock_ms()
    }

    /// Earliest pending timer or due-work deadline in logical milliseconds, or `None`.
    ///
    /// # Errors
    /// Store or synchronization failure.
    pub fn next_due_timer(&self) -> Result<Option<u64>, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        crate::timers::next_due(&self.host)
    }

    /// Run all timers and due work eligible at the cell's current logical clock.
    ///
    /// # Errors
    /// Synchronization, authority refresh, or store failure.
    pub fn run_due_timers(&self) -> Result<crate::timers::DueWork, Refusal> {
        self.run_due_timers_at(self.clock_ms())
    }

    /// Run all timers and due work eligible at `now_ms` (epoch milliseconds),
    /// advancing the cell's logical clock forward when `now_ms` is later than it.
    ///
    /// # Errors
    /// Synchronization, authority refresh, or store failure.
    pub fn run_due_timers_at(&self, now_ms: u64) -> Result<crate::timers::DueWork, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let (_data_version, snapshot) = self.prepare_read()?;
        if snapshot.identity().is_none() {
            return Err(Refusal::host("policy snapshot unavailable"));
        }
        self.clock.advance_to(now_ms);
        let now = norn_kernel::LogicalTime::from_millis(now_ms);
        with_authority(None, &self.policies, &snapshot, || {
            crate::timers::run_due(&self.host, now)
        })
    }

    /// Active definitions version, if installed.
    ///
    /// # Errors
    /// Store or synchronization failure.
    pub fn active_definitions_version(&self) -> Result<Option<u64>, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        self.host.active_definitions_version()
    }

    /// Read admitted definitions (`GET /v1/definitions`).
    ///
    /// # Errors
    /// Scope, authorization, version-not-found, or host refusal.
    pub fn get_defs(
        &self,
        query: &DefinitionsQuery,
        actor: Option<&LocalActor>,
    ) -> Result<DefsResponse, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|caller| caller.user_id.as_str());
        with_actor(actor, || get_defs(&self.host, query, actor_id))
    }

    /// Read resolved layered localized labels (`GET /v1/labels?locale=<bcp47>`).
    ///
    /// # Errors
    /// Scope, authorization, invalid-locale, version-not-found, or host refusal.
    pub fn get_labels(
        &self,
        query: &LabelsQuery,
        actor: Option<&LocalActor>,
    ) -> Result<NornLabelsCatalog, Refusal> {
        self.admit_read(
            &ScopeQuery {
                org_id: query.org_id.clone(),
                environment_id: query.environment_id.clone(),
            },
            actor,
        )?;
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let (version, snapshot) = self.prepare_read()?;
        if snapshot.identity().is_none() {
            return Err(crate::authz::read_denied());
        }
        let actor_id = actor.map(|caller| caller.user_id.as_str());
        let catalog = with_authority(actor, &self.policies, &snapshot, || {
            get_labels(&self.host, query, actor_id)
        })?;
        let cell = self.host.cell()?;
        if crate::object_routes::version_of(&cell.owner().read())? != version {
            return Err(crate::object_routes::snapshot_moved());
        }
        Ok(catalog)
    }

    /// Plan a definitions change (`POST /v1/cell/definitions:plan`).
    ///
    /// # Errors
    /// Scope, authorization, malformed-body, checker, or live-law refusal.
    pub fn plan_definitions(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<DefinitionsPlan, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|caller| caller.user_id.as_str());
        with_actor(actor, || {
            plan_definitions(&self.host, scope, actor_id, &self.kinds, body)
        })
    }

    /// Apply a planned definitions change (`POST /v1/cell/definitions:apply`),
    /// refreshing the active authorization snapshot atomically under the same
    /// exclusive definitions epoch lock.
    ///
    /// # Errors
    /// Scope, authorization, stale-version, checker, or live-law refusal.
    pub fn apply_definitions(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<DefinitionsApplied, Refusal> {
        let _epoch = self.definitions_epoch.write().map_err(Refusal::host)?;
        let applied = self.apply_definitions_inner(scope, actor, body, true)?;
        let _refreshed = self.refresh_policies();
        Ok(applied)
    }

    fn apply_definitions_inner(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
        include_advisory: bool,
    ) -> Result<DefinitionsApplied, Refusal> {
        let actor_id = actor.map(|caller| caller.user_id.as_str());
        with_actor(actor, || {
            apply_definitions_internal(
                &self.host,
                scope,
                actor_id,
                &self.kinds,
                &[],
                body,
                self.clock_ms(),
                include_advisory,
            )
        })
    }

    /// Invoke a governed action (`POST /v1/actions/{actionId}`).
    ///
    /// # Errors
    /// Scope, authorization, input validation, precondition, law, or host refusal.
    pub fn call_action(
        &self,
        query: &ActionQuery,
        actor: Option<&LocalActor>,
        action_id: &str,
        body: &str,
    ) -> Result<ActionAnswer, Refusal> {
        if actor.is_none_or(|caller| !caller.is_valid()) {
            #[cfg(feature = "scenario-harness")]
            explore_trace::record_denied("missing or invalid actor", actor, None);
            return Err(crate::actions::action_denied());
        }
        if self
            .host
            .scope()
            .admit(query.org_id.as_deref(), query.environment_id.as_deref())
            .is_err()
        {
            #[cfg(feature = "scenario-harness")]
            explore_trace::record_denied("request scope does not match cell scope", actor, None);
            return Err(crate::actions::action_denied());
        }
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let (_data_version, snapshot) = self.prepare_read()?;
        if snapshot.identity().is_none() {
            #[cfg(feature = "scenario-harness")]
            explore_trace::record_denied("policy snapshot unavailable", actor, None);
            return Err(crate::actions::action_denied());
        }
        self.after_action_authority();
        let actor_id = actor.map(|caller| caller.user_id.as_str());
        let request = decode_action_request(body)?;
        let now = self.clock.now();
        with_authority(actor, &self.policies, &snapshot, || {
            call_action(
                &self.host,
                query,
                actor_id,
                action_id,
                &request,
                &self.disclosure,
                now,
            )
        })
    }

    /// Query visible objects of `object_type` (`GET /v1/objects/{type}`).
    ///
    /// # Errors
    /// Scope, authorization, invalid query, or unknown-type refusal.
    pub fn query_objects(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        object_type: &str,
        params: &ObjectQueryParams,
    ) -> Result<DisclosedObjectQueryPage, Refusal> {
        self.admit_read(scope, actor)?;
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let (version, snapshot) = self.prepare_read()?;
        let actor_id = actor.map(|caller| caller.user_id.as_str());
        with_authority(actor, &self.policies, &snapshot, || {
            get_object_query(
                &self.host,
                scope,
                actor_id,
                object_type,
                params,
                &LocalObjectAccess {
                    snapshot: Arc::clone(&snapshot),
                    host: &self.host,
                    version,
                },
            )
        })
    }

    /// Execute one `Norn.view` over the caller's readable rows and clearance
    /// (`GET /v1/views/{viewId}`).
    ///
    /// # Errors
    /// Scope, authorization, invalid-limit, unknown-view, withheld-column or
    /// evaluation refusal.
    pub fn query_view(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        view_id: &str,
        limit: Option<&str>,
    ) -> Result<crate::view_routes::NornViewRows, Refusal> {
        self.admit_read(scope, actor)?;
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let (version, snapshot) = self.prepare_read()?;
        let actor_id = actor.map(|caller| caller.user_id.as_str());
        with_authority(actor, &self.policies, &snapshot, || {
            crate::view_routes::query_view(
                &self.host,
                (scope, actor_id),
                view_id,
                limit,
                &LocalObjectAccess {
                    snapshot: Arc::clone(&snapshot),
                    host: &self.host,
                    version,
                },
            )
        })
    }

    /// The actions the caller may call, each as a form needs it
    /// (`GET /v1/actions`), narrowed to one object's state when the query
    /// names `objectId`.
    ///
    /// # Errors
    /// Scope, authorization, invalid-query or catalog refusal.
    pub fn list_actions(
        &self,
        query: &crate::action_catalog::ActionCatalogQuery,
        actor: Option<&LocalActor>,
    ) -> Result<crate::action_catalog::NornActionCatalog, Refusal> {
        let scope = ScopeQuery {
            org_id: query.org_id.clone(),
            environment_id: query.environment_id.clone(),
        };
        self.admit_read(&scope, actor)?;
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let (version, snapshot) = self.prepare_read()?;
        let actor_id = actor.map(|caller| caller.user_id.as_str());
        let access = LocalObjectAccess {
            snapshot: Arc::clone(&snapshot),
            host: &self.host,
            version,
        };
        with_authority(actor, &self.policies, &snapshot, || {
            crate::action_catalog::list_actions_on(&self.host, query, actor_id, Some(&access))
        })
    }

    /// NORNFS-1: what the caller may invoke, for a [`crate::nornfs`] tree,
    /// decided by the gates the calls themselves apply.
    ///
    /// # Errors
    /// Scope, authorization or host refusal.
    pub fn nornfs_grants(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
    ) -> Result<crate::nornfs::Grants, Refusal> {
        self.admit_read(scope, actor)?;
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let (version, snapshot) = self.prepare_read()?;
        let actor_id = actor.map(|caller| caller.user_id.as_str());
        let access = LocalObjectAccess {
            snapshot: Arc::clone(&snapshot),
            host: &self.host,
            version,
        };
        with_authority(actor, &self.policies, &snapshot, || {
            crate::nornfs::grants(&self.host, scope, actor_id, &access)
        })
    }

    /// Read one visible object (`GET /v1/objects/{type}/{id}`).
    ///
    /// # Errors
    /// Scope, authorization, or not-found refusal.
    pub fn get_object(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        object_type: &str,
        id: &str,
    ) -> Result<DisclosedQueriedObject, Refusal> {
        self.admit_read(scope, actor)?;
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let (version, snapshot) = self.prepare_read()?;
        let actor_id = actor.map(|caller| caller.user_id.as_str());
        with_authority(actor, &self.policies, &snapshot, || {
            get_queried_object(
                &self.host,
                scope,
                actor_id,
                object_type,
                id,
                &LocalObjectAccess {
                    snapshot: Arc::clone(&snapshot),
                    host: &self.host,
                    version,
                },
            )
        })
    }

    /// Reveal one marked property of a visible object (`POST /v1/objects/{type}/{id}/reveal`).
    ///
    /// # Errors
    /// Scope, authorization, invalid-request, not-found, conflict, or host refusal.
    pub fn reveal_object_property(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        object_type: &str,
        id: &str,
        request: &crate::privacy::NornRevealRequest,
    ) -> Result<crate::privacy::NornRevealed, Refusal> {
        self.admit_read(scope, actor)?;
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let (version, snapshot) = self.prepare_read()?;
        let actor_id = actor.map(|caller| caller.user_id.as_str());
        with_authority(actor, &self.policies, &snapshot, || {
            crate::privacy::reveal(
                &self.host,
                scope,
                actor_id,
                (object_type, id),
                request,
                &LocalObjectAccess {
                    snapshot: Arc::clone(&snapshot),
                    host: &self.host,
                    version,
                },
            )
        })
    }

    fn admit_read(&self, scope: &ScopeQuery, actor: Option<&LocalActor>) -> Result<(), Refusal> {
        if actor.is_none_or(|caller| !caller.is_valid()) {
            #[cfg(feature = "scenario-harness")]
            explore_trace::record_denied("missing or invalid actor", actor, None);
            return Err(crate::authz::read_denied());
        }
        if self
            .scope()
            .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
            .is_err()
        {
            #[cfg(feature = "scenario-harness")]
            explore_trace::record_denied("request scope does not match cell scope", actor, None);
            return Err(crate::authz::read_denied());
        }
        Ok(())
    }
}

fn echo_payload(command: &Command<RuntimeObject>) -> RuntimeObject {
    command.payload.clone()
}
