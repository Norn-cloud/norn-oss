mod activity;
#[cfg(all(test, feature = "native"))]
mod changes;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod drive;
#[cfg(all(feature = "scenario-harness", not(target_arch = "wasm32")))]
pub(crate) mod scenario;
mod shown;
mod startup;
pub mod timers;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use http::StatusCode;
use norn_cell::{HostStore, InstalledDefinitionInput, engine::SqlEngine};
use norn_ir::{ArtifactEnvelope, RuntimeObject};
use norn_kernel::{Command, LogicalTime};
use serde_json::{json, value::RawValue};

use crate::actions::{ActionAnswer, ActionQuery};
use crate::cell_definitions::{
    APPLY_PATH, ApplyOutcome, DefinitionsApplied, DefinitionsPlan, PLAN_PATH, apply_definitions,
    authorize_write, busy, check_change, plan_definitions,
};
use crate::change_lock::{ChangeLock, Turn};
use crate::clock::{Clock as _, ManualClock};
use crate::host::{DevHost, PackSeal, reopen_model};
use crate::issue_routes::{
    ISSUES_PATH, IssueBucket, IssueCategory, IssueDisclosure, ListIssuesQuery, NornIssuesResponse,
    REPORT_ISSUE_TOOL, REPORT_PATH, ReportIssueRequest, ReportIssueResponse, decode_report_request,
    get_issue, issue_id_path, list_issues, report_issue,
};
use crate::kernel_set::{self, AdmittedSet, KernelRefusal, Serving};
use crate::label_routes::{
    LABELS_PATH, LabelsOutcome, LabelsQuery, NornLabelsCatalog, get_labels, get_labels_conditional,
};
use crate::object_query::ObjectQueryParams;
use crate::object_routes::{get_object_query, get_queried_object};
use crate::pack_registry::{CompiledPack, global_pack_registry};
use crate::policy::{LocalActor, PolicyEngine, PolicyObjectAccess, admitted_request, with_actor};
use crate::privacy::{
    DisclosedDocument, DisclosedObjectQueryPage, DisclosedQueriedObject, NornRevealRequest,
    NornRevealed, reveal, serialize_disclosed,
};
use crate::provision::{PROVISION_PATH, TrustedBase, admit_submission, authorize, replay};
use crate::refusal::{Refusal, RefusalDiagnostic};
use crate::route_table::{Installing, installing};
use crate::routes::{DefinitionsQuery, DefsResponse, get_defs};
use crate::scope::{CellScope, ScopeQuery};
use crate::view_routes::opening::{NornRevealedViews, REVEAL_VIEWS_PATH, reveal_views};
use crate::view_routes::{NornViewRows, VIEW_PREFIX, query_view};

pub const DEFAULT_LOCAL_CLOCK_MS: u64 = 1_767_225_600_000;

pub const MAX_PROJECTION_KEYS: usize = 64;
pub type ProjectionRevision = (u64, u64, (u64, String));

#[must_use]
pub fn valid_projection_key(ty: &str, id: &str) -> bool {
    !matches!(ty, "" | "." | "..") && !matches!(id, "" | "." | "..")
}

const LOCAL_OWNER_ACTOR: &str = "local:owner";
const PROVISIONED_DEFINITIONS_VERSION: u64 = 1;
const PLAN_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Default, Clone, Copy)]
pub struct LocalCellPacks<'a> {
    pub base_artifacts: &'a [Box<RawValue>],
    pub app_artifacts: &'a [Box<RawValue>],
}

#[derive(Debug, Clone, Default)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: BTreeMap<String, Vec<String>>,
    pub body: String,
}

impl HttpRequest {
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .and_then(|values| values.first())
            .map(String::as_str)
    }

    #[must_use]
    pub fn joined_header(&self, name: &str) -> Option<String> {
        let values = self.headers.get(&name.to_ascii_lowercase())?;
        let joined = values
            .iter()
            .map(String::as_str)
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        (!joined.is_empty()).then_some(joined)
    }
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl HttpResponse {
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
    #[must_use]
    pub fn json(status: u16, body: String) -> Self {
        Self {
            status,
            headers: vec![("content-type".to_owned(), "application/json".to_owned())],
            body,
        }
    }

    #[must_use]
    pub fn refusal(refusal: &Refusal) -> Self {
        let body = serde_json::to_string(refusal).unwrap_or_else(|_| {
            r#"{"code":"host.error","message":"failed to serialize refusal"}"#.to_owned()
        });
        Self::json(refusal.status, body)
    }

    #[must_use]
    pub fn disclosed(document: &impl DisclosedDocument) -> Self {
        match serialize_disclosed(document) {
            Ok(body) => Self::json(200, body),
            Err(refusal) => Self::refusal(&refusal),
        }
    }

    #[must_use]
    pub fn method_not_allowed(allowed: &str) -> Self {
        let refusal = Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "method not allowed",
            format!("allowed methods: {allowed}"),
        );
        let mut resp = Self::refusal(&refusal);
        resp.headers.push(("allow".to_owned(), allowed.to_owned()));
        resp
    }
}

pub struct CellRuntime<E: SqlEngine> {
    host: DevHost<E>,
    clock: Arc<ManualClock>,
    policy: PolicyEngine,
    trusted_base: Option<TrustedBase>,
    issue_disclosure: Option<Arc<dyn IssueDisclosure>>,
    changes: ChangeLock,
    definitions_epoch: RwLock<()>,
    installs: std::sync::atomic::AtomicU64,
    marked_parts: Option<(Option<u64>, Vec<String>)>,
    timer_loop: crate::timer_service::TimerLoop,
    pub(crate) guests: std::sync::Mutex<crate::guest::Journal>,
}

fn echo_payload(cmd: &Command<RuntimeObject>) -> RuntimeObject {
    cmd.payload.clone()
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

fn provision_fresh_store<E: SqlEngine>(
    engine: E,
    seal: Option<&PackSeal>,
    scope: &CellScope,
    (base, app): (&[ArtifactEnvelope], &[Box<RawValue>]),
    clock_ms: u64,
) -> Result<HostStore<E>, Refusal> {
    let (model, input) = prepare_base(
        &ChangeLock::default().whenever_free(),
        seal,
        scope,
        base,
        clock_ms,
    )?;
    if !app.is_empty()
        && let Ok(app) = decode_base_artifacts(app)
    {
        norn_cell::store::readable_dates(&[base, &app].concat()).map_err(Refusal::from_compute)?;
    }
    HostStore::provision_definitions(engine, model, &input, &scope.key())
        .map_err(crate::provision::provisioning_refusal)
}

fn prepare_base(
    turn: &Turn<'_>,
    seal: Option<&PackSeal>,
    scope: &CellScope,
    base: &[ArtifactEnvelope],
    clock_ms: u64,
) -> Result<(norn_cell::Model, InstalledDefinitionInput), Refusal> {
    for artifact in base {
        if norn_checker::scope_conflict(&scope.as_scope_ref(), &artifact.scope).is_some() {
            return Err(Refusal::invalid(format!(
                "base artifact {} is outside the cell scope",
                artifact.artifact_id
            )));
        }
    }
    let admitted: AdmittedSet =
        kernel_set::admit_initial_base(turn, base).map_err(kernel_refusal_to_refusal)?;
    if let Some(policy) = seal {
        policy.check_initial(admitted.canonical_set())?;
    }
    let model = reopen_model(admitted.canonical_set(), Serving::ACTIONS)?;
    let mut input = admitted.into_install(clock_ms);
    if let Some(policy) = seal {
        input.diff = json!({ "packSealPolicy": policy.fingerprint()? });
    }
    Ok((model, input))
}

fn sql_text(value: Option<&norn_cell::engine::SqlValue>) -> Option<String> {
    match value {
        Some(norn_cell::engine::SqlValue::Text(s)) => Some(s.clone()),
        Some(
            norn_cell::engine::SqlValue::Null
            | norn_cell::engine::SqlValue::Integer(_)
            | norn_cell::engine::SqlValue::Real(_)
            | norn_cell::engine::SqlValue::Blob(_),
        )
        | None => None,
    }
}

fn read_active_pack_metadata<E: SqlEngine>(engine: &E) -> Option<(String, String, String)> {
    let rows = engine
        .query(
            "SELECT v.\"receipt_sha256\", v.\"model_hash\", v.\"ddl_hash\" \
             FROM \"_norn_definition_active\" a \
             JOIN \"_norn_definition_version\" v ON v.\"version\" = a.\"version\" \
             JOIN \"_norn_definition_admission_receipt\" r ON r.\"version\" = v.\"version\" \
             WHERE a.\"id\" = 1",
            &[],
        )
        .ok()?;
    let row = rows.first()?;
    Some((
        sql_text(row.first())?,
        sql_text(row.get(1))?,
        sql_text(row.get(2))?,
    ))
}

fn require_ordinary_cell<E: SqlEngine>(engine: &E) -> Result<(), Refusal> {
    if HostStore::read_binding(engine, HostStore::<E>::SOURCE_BINDING)
        .map_err(Refusal::host)?
        .is_some()
    {
        return Err(Refusal::invalid(
            "this cell requires its bound enterprise source",
        ));
    }
    Ok(())
}

fn open_or_provision_store<E: SqlEngine>(
    engine: E,
    seal: Option<&PackSeal>,
    scope: &CellScope,
    definitions: (&[ArtifactEnvelope], &[Box<RawValue>]),
    clock_ms: u64,
) -> Result<(HostStore<E>, Option<Arc<CompiledPack>>), Refusal> {
    if seal.is_none()
        && matches!(HostStore::read_binding(&engine, "packSealPolicy"), Ok(None))
        && let Some((receipt_sha256, model_hash, ddl_hash)) = read_active_pack_metadata(&engine)
        && let Some(pack) =
            global_pack_registry().get_by_hashes(&receipt_sha256, &model_hash, &ddl_hash)
    {
        require_ordinary_cell(&engine)?;
        let store = HostStore::from_engine(engine, pack.model().clone()).map_err(Refusal::host)?;
        return Ok((store, Some(pack)));
    }
    if let Some(active) = HostStore::read_active_definitions(&engine).map_err(Refusal::host)? {
        require_ordinary_cell(&engine)?;
        let pin = HostStore::read_pack_seal(&engine, &active).map_err(Refusal::host)?;
        PackSeal::check_reopen(seal, pin.as_deref())?;
        if active.admission_receipt.is_some()
            && let Some(pack) = global_pack_registry().get_by_hashes(
                &active.receipt_sha256,
                &active.model_hash,
                &active.ddl_hash,
            )
        {
            let store =
                HostStore::from_engine(engine, pack.model().clone()).map_err(Refusal::host)?;
            return Ok((store, Some(pack)));
        }
        let retained =
            kernel_set::retained_artifacts(&active.canonical_set).map_err(Refusal::host)?;
        let model = kernel_set::serving_model_installed(&retained, &active.model_hash)
            .map_err(Refusal::host)?;
        let store = HostStore::from_engine(engine, model.clone()).map_err(Refusal::host)?;
        let pack = global_pack_registry().get_or_compile(model, &active, &retained);
        return Ok((store, Some(pack)));
    }
    let store = provision_fresh_store(engine, seal, scope, definitions, clock_ms)?;
    let pack = intern_active_pack(&store, None);
    Ok((store, pack))
}

fn intern_active_pack<E: SqlEngine>(
    store: &HostStore<E>,
    ahead: Option<Arc<CompiledPack>>,
) -> Option<Arc<CompiledPack>> {
    let active = store.read().installed_definitions(None).ok()??;
    let model = store.model();
    if active.admission_receipt.is_some()
        && let Some(pack) = ahead.filter(|pack| pack.is_of(&active.receipt_sha256, model))
    {
        return Some(global_pack_registry().intern(pack));
    }
    if active.admission_receipt.is_some()
        && let Some(pack) = global_pack_registry().get_by_hashes(
            &active.receipt_sha256,
            model.model_hash(),
            model.ddl_hash(),
        )
    {
        return Some(pack);
    }
    let retained = kernel_set::retained_artifacts(&active.canonical_set).ok()?;
    Some(global_pack_registry().get_or_compile(model.clone(), &active, &retained))
}

pub(crate) fn encode_apply_body(artifacts: &[Box<RawValue>], expected_version: u64) -> String {
    let items: Vec<&str> = artifacts.iter().map(|raw| raw.get()).collect();
    format!(
        r#"{{"artifacts":[{}],"expectedVersion":{expected_version}}}"#,
        items.join(",")
    )
}

impl<E: SqlEngine> CellRuntime<E> {
    pub fn open_engine(
        engine: E,
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
        seal: Option<PackSeal>,
    ) -> Result<Self, Refusal> {
        let runtime = Self::open_base(engine, scope, clock_ms, packs, seal)?;
        runtime.initialize_cell()?;
        runtime.apply_startup_pack(packs.app_artifacts)
    }

    fn initialize_cell(&self) -> Result<(), Refusal> {
        #[cfg(not(target_arch = "wasm32"))]
        crate::actions::v2::bind_receipt_key(&self.host)?;
        self.clock.advance_to(self.host.cell()?.now().as_millis());
        Ok(())
    }

    fn open_base(
        engine: E,
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
        seal: Option<PackSeal>,
    ) -> Result<Self, Refusal> {
        scope.admit(Some(&scope.org_id), Some(&scope.environment_id))?;
        let base = decode_base_artifacts(packs.base_artifacts)?;
        let definitions = (base.as_slice(), packs.app_artifacts);
        let (store, compiled_pack) =
            open_or_provision_store(engine, seal.as_ref(), &scope, definitions, clock_ms)?;
        Self::from_base_store(store, compiled_pack, scope, clock_ms, seal)
    }

    fn from_base_store(
        store: HostStore<E>,
        compiled_pack: Option<Arc<CompiledPack>>,
        scope: CellScope,
        clock_ms: u64,
        seal: Option<PackSeal>,
    ) -> Result<Self, Refusal> {
        let policy = PolicyEngine::new();
        if let Some(pack) = &compiled_pack {
            policy.use_compiled(&store, pack)?;
        } else {
            policy.refresh(&store)?;
        }
        let clock = Arc::new(ManualClock::at(clock_ms));
        let mut host = DevHost::from_store(store, scope, echo_payload)?
            .with_authorizer(policy.clone())
            .with_clock(Arc::clone(&clock));
        if let Some(pack) = compiled_pack {
            host = host.with_compiled_pack(pack);
        }
        if let Some(seal) = seal {
            host = host.with_pack_seal(seal);
        }
        Ok(Self {
            host,
            clock,
            policy,
            trusted_base: None,
            issue_disclosure: None,
            changes: ChangeLock::default(),
            definitions_epoch: RwLock::new(()),
            installs: std::sync::atomic::AtomicU64::default(),
            marked_parts: None,
            timer_loop: crate::timer_service::TimerLoop::default(),
            guests: std::sync::Mutex::default(),
        })
    }

    pub(crate) fn startup_owner(&self) -> (LocalActor, ScopeQuery) {
        (
            LocalActor::owner(LOCAL_OWNER_ACTOR),
            ScopeQuery {
                org_id: Some(self.scope().org_id.clone()),
                environment_id: Some(self.scope().environment_id.clone()),
            },
        )
    }

    #[must_use]
    pub fn with_trusted_base(mut self, base: TrustedBase) -> Self {
        self.trusted_base = Some(base);
        self
    }

    #[must_use]
    pub fn with_issue_disclosure(mut self, disclosure: Arc<dyn IssueDisclosure>) -> Self {
        self.issue_disclosure = Some(disclosure);
        self
    }

    #[must_use]
    pub const fn scope(&self) -> &CellScope {
        self.host.scope()
    }

    #[must_use]
    pub const fn host(&self) -> &DevHost<E> {
        &self.host
    }

    #[must_use]
    pub fn clock_ms(&self) -> u64 {
        self.clock.now().as_millis()
    }

    #[must_use]
    pub fn advance_clock(&self, delta_ms: u64) -> u64 {
        let next = self.clock.now().as_millis().saturating_add(delta_ms);
        self.clock.advance_to(next);
        self.clock.now().as_millis()
    }

    #[must_use]
    pub fn advance_clock_to(&self, target_ms: u64) -> u64 {
        self.clock.advance_to(target_ms);
        self.clock.now().as_millis()
    }

    pub fn next_due_timer(&self) -> Result<Option<u64>, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        crate::actions::timers::next_due(&self.host)
    }

    pub fn run_due_timers(&self) -> Result<crate::actions::timers::DueWork, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        crate::actions::timers::run_due(
            &self.host,
            self.clock.now(),
            crate::actions::timers::MAX_DUE_PER_TURN,
        )
    }

    pub(crate) fn with_definitions<T>(
        &self,
        run: impl FnOnce(&DevHost<E>, LogicalTime) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        run(&self.host, self.clock.now())
    }

    #[must_use]
    pub const fn timers(&self) -> &crate::timer_service::TimerLoop {
        &self.timer_loop
    }

    pub fn active_definitions_version(&self) -> Result<Option<u64>, Refusal> {
        self.host.active_definitions_version()
    }

    #[must_use]
    pub fn head_commit_seq(&self) -> Option<u64> {
        self.host
            .cell()
            .ok()
            .and_then(|cell| cell.owner().read().head_commit_seq().ok())
    }

    pub fn installed_app_definitions_version(&self) -> Result<Option<u64>, Refusal> {
        Ok(self
            .active_definitions_version()?
            .filter(|version| *version > PROVISIONED_DEFINITIONS_VERSION))
    }

    pub(crate) fn follow_installed_rules(&self) -> Result<(), Refusal> {
        let installed = self
            .host
            .cell()?
            .owner()
            .read()
            .active_definitions_identity()
            .map_err(Refusal::host)?;
        if self.policy.follows(installed.as_ref()) {
            return Ok(());
        }
        let _epoch = self.definitions_epoch.write().map_err(Refusal::host)?;
        self.refresh_policies()
    }

    pub fn refresh_policies(&self) -> Result<(), Refusal> {
        self.refresh_with(|store| intern_active_pack(store, None))
    }

    fn refresh_with(
        &self,
        select: impl FnOnce(&HostStore<E>) -> Option<Arc<CompiledPack>>,
    ) -> Result<(), Refusal> {
        let cell = self.host.cell()?;
        if let Some(pack) = select(cell.owner()) {
            if let Err(refusal) = self.policy.use_compiled(cell.owner(), &pack) {
                self.host.set_compiled_pack(None);
                return Err(refusal);
            }
            self.host.set_compiled_pack(Some(pack));
            return Ok(());
        }
        self.host.set_compiled_pack(None);
        self.policy.refresh(cell.owner())
    }

    #[must_use]
    pub fn next_proof_turn(&self) -> Option<std::time::Duration> {
        self.host.cell().ok()?.owner().next_turn()
    }

    #[must_use]
    pub fn checked_history(&self) -> Option<norn_cell::CheckedHistory> {
        self.host.cell().ok()?.owner().checked_history().ok()?
    }

    #[must_use]
    pub fn installs(&self) -> u64 {
        self.installs.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn prove_next_records(
        &self,
        waited: std::time::Duration,
    ) -> Result<norn_cell::ProofStep, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        self.host.prove_next_records(waited, self.clock_ms())
    }

    pub fn close_idle_reads(&self) {
        self.host.close_idle_reads();
    }

    pub fn shrink_memory(&self) {
        self.host.shrink_memory();
    }

    pub fn get_defs(
        &self,
        query: &DefinitionsQuery,
        actor: Option<&LocalActor>,
    ) -> Result<DefsResponse, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        with_actor(actor, || get_defs(&self.host, query, actor_id))
    }

    pub fn definition_turn(&self) -> Result<Turn<'_>, Refusal> {
        self.changes.at_once().ok_or_else(busy)
    }

    fn may_change_definitions(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
    ) -> Result<(), Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        with_actor(actor, || authorize_write(&self.host, scope, actor_id))
    }

    pub fn plan_definitions(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<DefinitionsPlan, Refusal> {
        self.plan_within(PLAN_WAIT, scope, actor, body)
    }

    fn plan_within(
        &self,
        limit: Duration,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<DefinitionsPlan, Refusal> {
        self.may_change_definitions(scope, actor)?;
        let turn = self.changes.within(limit).ok_or_else(busy)?;
        self.plan_in_turn(&turn, scope, actor, body)
    }

    pub(crate) fn plan_in_turn(
        &self,
        turn: &Turn<'_>,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<DefinitionsPlan, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        with_actor(actor, || {
            plan_definitions(&self.host, scope, actor_id, body, self.clock_ms(), turn)
        })
    }

    pub fn apply_definitions(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<DefinitionsApplied, Refusal> {
        self.install(&Installing::without_a_request(), scope, actor, body)
    }

    fn install(
        &self,
        by: &Installing,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<DefinitionsApplied, Refusal> {
        self.may_change_definitions(scope, actor)?;
        let turn = self.definition_turn()?;
        self.apply_in_turn(by, &turn, scope, actor, body, None)
    }

    pub(crate) fn apply_in_turn(
        &self,
        _by: &Installing,
        turn: &Turn<'_>,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
        publication: Option<crate::guest::Publication<'_>>,
    ) -> Result<DefinitionsApplied, Refusal> {
        let actor_id = actor.map(|a| a.user_id.as_str());
        let checking = self.definitions_epoch.read().map_err(Refusal::host)?;
        let checked = with_actor(actor, || {
            check_change(&self.host, scope, actor_id, body, self.clock_ms(), turn)
        })?;
        drop(checking);
        let ahead = checked.compiled();
        let _epoch = self.definitions_epoch.write().map_err(Refusal::host)?;
        let replaced = self.host.compiled_pack();
        let applied = with_actor(actor, || {
            let now_ms = self.clock_ms();
            apply_definitions(&self.host, scope, actor_id, checked, now_ms, publication)
        })?;
        if applied.outcome == ApplyOutcome::Installed {
            self.installs
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        self.refresh_with(|store| intern_active_pack(store, ahead))?;
        let current = self.host.compiled_pack();
        if let Some(replaced) = replaced
            && !current.is_some_and(|pack| Arc::ptr_eq(&pack, &replaced))
        {
            global_pack_registry().retire(&replaced);
        }
        Ok(applied)
    }

    pub fn open_in_emergency(
        &self,
        person: &str,
        operator: &str,
        reason: &str,
    ) -> Result<norn_cell::EmergencyAccess, Refusal> {
        self.host.open_for((person, operator, reason))
    }

    pub fn admission(&self, actor: Option<&LocalActor>) -> Result<HttpResponse, Refusal> {
        let actor = actor
            .filter(|actor| actor.verified && actor.is_valid())
            .ok_or_else(crate::authz::read_denied)?;
        with_actor(Some(actor), || self.host.cell().map(drop))?;
        Ok(HttpResponse::json(200, "{}".to_owned()))
    }

    pub fn project_batch(
        &self,
        request: &HttpRequest,
        actor: Option<&LocalActor>,
    ) -> Result<HttpResponse, Refusal> {
        use crate::authz::{AccessRequest, Authorizer, Operation, read_denied};
        use crate::live::LiveCell as _;
        let actor = actor
            .filter(|a| a.verified && a.is_valid())
            .ok_or_else(read_denied)?;
        let scope = self.scope();
        if request.query
            != format!(
                "orgId={}&environmentId={}",
                scope.org_id, scope.environment_id
            )
        {
            return Err(read_denied());
        }
        with_actor(Some(actor), || {
            PolicyEngine::new().authorize(&AccessRequest {
                scope,
                actor: Some(&actor.user_id),
                operation: Operation::QueryStorage,
            })
        })?;
        let keys: Vec<(String, String)> = serde_json::from_str(&request.body)
            .map_err(|_err| Refusal::invalid("invalid projection keys"))?;
        if keys.is_empty()
            || keys.len() > MAX_PROJECTION_KEYS
            || keys.iter().any(|(ty, id)| !valid_projection_key(ty, id))
        {
            return Err(Refusal::invalid("invalid projection batch size"));
        }
        let revision = || -> Result<ProjectionRevision, Refusal> {
            let rules = self.rules();
            let unavailable = || Refusal::host("projection revision unavailable");
            Ok((
                self.head_commit_seq().ok_or_else(unavailable)?,
                rules.model.ok_or_else(unavailable)?,
                rules.policy.ok_or_else(unavailable)?,
            ))
        };
        let pin = revision()?;
        let query = ScopeQuery {
            org_id: Some(scope.org_id.clone()),
            environment_id: Some(scope.environment_id.clone()),
        };
        let mut rows = Vec::with_capacity(keys.len());
        for (ty, id) in keys {
            rows.push(match self.get_object(&query, Some(actor), &ty, &id) {
                Ok(row) => Some(row),
                Err(error) if matches!(error.status, 403 | 404) => None,
                Err(error) => return Err(error),
            });
        }
        if pin != revision()? {
            return Err(crate::object_routes::snapshot_moved());
        }
        Ok(encode_json_result(Ok((pin, rows))))
    }

    pub fn get_object(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        object_type: &str,
        id: &str,
    ) -> Result<DisclosedQueriedObject, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        let access = PolicyObjectAccess;
        with_actor(actor, || {
            get_queried_object(
                &self.host.reads(),
                scope,
                actor_id,
                object_type,
                id,
                &access,
            )
        })
    }

    pub fn query_objects(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        object_type: &str,
        query: &ObjectQueryParams,
    ) -> Result<DisclosedObjectQueryPage, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        let access = PolicyObjectAccess;
        with_actor(actor, || {
            get_object_query(
                &self.host.reads(),
                scope,
                actor_id,
                object_type,
                query,
                &access,
            )
        })
    }

    pub fn query_decision(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        view_id: &str,
        body: &str,
    ) -> Result<serde_json::Value, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        with_actor(actor, || {
            crate::view_routes::query_decision(
                &self.host,
                (scope, actor_id),
                view_id,
                body,
                &PolicyObjectAccess,
            )
        })
    }

    pub fn evaluate_goal(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        goal_id: &str,
        body: &str,
    ) -> Result<crate::goal_routes::NornGoalScore, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        with_actor(actor, || {
            crate::goal_routes::evaluate_goal(
                &self.host,
                (scope, actor_id),
                goal_id,
                body,
                &PolicyObjectAccess,
            )
        })
    }

    pub fn lookup_view(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        view_id: &str,
        body: &str,
    ) -> Result<NornViewRows, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        with_actor(actor, || {
            crate::view_routes::lookup_view(
                &self.host,
                (scope, actor_id),
                view_id,
                body,
                &PolicyObjectAccess,
            )
        })
    }

    pub fn reveal_views(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<NornRevealedViews, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        self.host.cell()?.advance_to(self.clock.now());
        with_actor(actor, || {
            reveal_views(&self.host, (scope, actor_id), body, &PolicyObjectAccess)
        })
    }

    pub fn query_view(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        view_id: &str,
        limit: Option<&str>,
    ) -> Result<NornViewRows, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        let access = PolicyObjectAccess;
        with_actor(actor, || {
            query_view(&self.host, (scope, actor_id), view_id, limit, &access)
        })
    }

    pub fn get_labels(
        &self,
        query: &LabelsQuery,
        actor: Option<&LocalActor>,
    ) -> Result<NornLabelsCatalog, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        with_actor(actor, || get_labels(&self.host, query, actor_id))
    }

    pub fn report_issue(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        request: &ReportIssueRequest,
    ) -> Result<ReportIssueResponse, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        let now_ms = self.clock_ms();
        with_actor(actor, || {
            report_issue(
                &self.host,
                scope,
                actor_id,
                request,
                self.issue_disclosure.as_deref(),
                now_ms,
            )
        })
    }

    pub fn list_issues(
        &self,
        query: &ListIssuesQuery,
        actor: Option<&LocalActor>,
    ) -> Result<NornIssuesResponse, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        with_actor(actor, || {
            list_issues(
                &self.host,
                query,
                actor_id,
                self.issue_disclosure.as_deref(),
            )
        })
    }

    pub fn get_issue(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        issue_id: &str,
    ) -> Result<IssueBucket, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        with_actor(actor, || {
            get_issue(
                &self.host,
                scope,
                actor_id,
                issue_id,
                self.issue_disclosure.as_deref(),
            )
        })
    }

    pub fn reveal(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        object_type: &str,
        id: &str,
        request: &NornRevealRequest,
    ) -> Result<NornRevealed, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        let access = PolicyObjectAccess;
        self.host.cell()?.advance_to(self.clock.now());
        with_actor(actor, || {
            crate::privacy::settled(|| {
                reveal(
                    &self.host,
                    scope,
                    actor_id,
                    (object_type, id),
                    request,
                    &access,
                )
            })
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn serve_v2_action(
        &self,
        actor: Option<&LocalActor>,
        method: &str,
        path: &str,
        body: &str,
    ) -> Option<(StatusCode, serde_json::Value)> {
        let _epoch = self.definitions_epoch.read().ok()?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        let access = PolicyObjectAccess;
        let now_ms = self.clock_ms();
        with_actor(actor, || {
            crate::actions::v2::serve(&self.host, actor_id, &access, (method, path, body), now_ms)
        })
    }

    pub fn call_action(
        &self,
        query: &ActionQuery,
        actor: Option<&LocalActor>,
        action_id: &str,
        body: &str,
    ) -> Result<ActionAnswer, Refusal> {
        self.host
            .scope()
            .admit(query.org_id.as_deref(), query.environment_id.as_deref())?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
            let actor_id = actor.map(|a| a.user_id.as_str());
            with_actor(actor, || {
                crate::actions::v2::native::run(
                    &self.host,
                    actor_id,
                    action_id,
                    body,
                    self.clock_ms(),
                    false,
                    query.version,
                )?
                .map(ActionAnswer::Receipt)
                .ok_or_else(|| Refusal::host("missing action receipt"))
            })
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (actor, action_id, body);
            Err(Refusal::invalid("the native action host is unavailable"))
        }
    }

    #[must_use]
    pub fn dispatch(&self, req: &HttpRequest, actor: Option<&LocalActor>) -> HttpResponse {
        let method = req.method.as_str();
        let path = req.path.as_str();
        if path == "/healthz" {
            return if method == "GET" {
                HttpResponse::json(200, json!({ "status": "ok" }).to_string())
            } else {
                HttpResponse::method_not_allowed("GET")
            };
        }
        if path == "/readyz" {
            return if method == "GET" {
                match self.installed_app_definitions_version() {
                    Ok(Some(version)) => HttpResponse::json(
                        200,
                        json!({
                            "ready": true,
                            "definitionsVersion": version,
                            "timers": self.timer_loop.status(),
                        })
                        .to_string(),
                    ),
                    Ok(None) => HttpResponse::json(
                        503,
                        json!({ "ready": false, "reason": "no_app_definitions" }).to_string(),
                    ),
                    Err(refusal) => HttpResponse::refusal(&refusal),
                }
            } else {
                HttpResponse::method_not_allowed("GET")
            };
        }
        if path == "/v1/openapi.json" {
            return if method == "GET" {
                match crate::openapi::openapi_json_cached() {
                    Ok(doc) => HttpResponse::json(200, doc.as_ref().to_owned()),
                    Err(err) => HttpResponse::refusal(&Refusal::host(err)),
                }
            } else {
                HttpResponse::method_not_allowed("GET")
            };
        }
        let _admitted = match admitted_request(actor, || self.host.admit_request()) {
            Ok(admitted) => admitted,
            Err(refusal) => return HttpResponse::refusal(&refusal),
        };
        let params = parse_query(&req.query);
        let scope = ScopeQuery {
            org_id: params.get("orgId").cloned(),
            environment_id: params.get("environmentId").cloned(),
        };
        #[cfg(not(target_arch = "wasm32"))]
        if path.starts_with(crate::actions::v2::ROUTE_PREFIX) {
            if let Err(refusal) = self
                .host
                .scope()
                .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
            {
                return HttpResponse::refusal(&refusal);
            }
            if let Ok(_epoch) = self.definitions_epoch.read() {
                let actor_id = actor.map(|a| a.user_id.as_str());
                let access = PolicyObjectAccess;
                let now_ms = self.clock_ms();
                if let Some((status, json_body)) = with_actor(actor, || {
                    crate::actions::v2::serve_http_json(
                        &self.host,
                        actor_id,
                        &access,
                        (method, path, &req.body),
                        now_ms,
                    )
                }) {
                    return HttpResponse::json(status.as_u16(), json_body);
                }
            }
        }
        if path == PROVISION_PATH {
            return self.dispatch_provision(method, &scope, actor, &req.body);
        }
        self.dispatch_v1(req, &scope, &params, actor)
    }

    fn dispatch_v1(
        &self,
        req: &HttpRequest,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
    ) -> HttpResponse {
        let method = req.method.as_str();
        let path = req.path.as_str();
        if path == PLAN_PATH {
            return if method == "POST" {
                encode_json_result(self.plan_definitions(scope, actor, &req.body))
            } else {
                HttpResponse::method_not_allowed("POST")
            };
        }
        if path == APPLY_PATH {
            return match installing(method, path) {
                Some(by) => encode_json_result(self.install(&by, scope, actor, &req.body)),
                None => HttpResponse::method_not_allowed("POST"),
            };
        }
        if path == "/v1/defs" || path == "/v1/definitions" {
            return if method == "GET" {
                let version = match params.get("version").map(|v| v.parse::<u64>()).transpose() {
                    Ok(v) => v,
                    Err(err) => return HttpResponse::refusal(&Refusal::invalid(err.to_string())),
                };
                let query = DefinitionsQuery {
                    org_id: scope.org_id.clone(),
                    environment_id: scope.environment_id.clone(),
                    version,
                };
                encode_json_result(self.get_defs(&query, actor))
            } else {
                HttpResponse::method_not_allowed("GET")
            };
        }
        if path == LABELS_PATH {
            return self.dispatch_labels(req, scope, params, actor);
        }
        if path == REPORT_PATH || path == ISSUES_PATH || issue_id_path(path).is_some() {
            return self.dispatch_issues(req, scope, params, actor);
        }
        if path == REVEAL_VIEWS_PATH && method == "POST" {
            if params
                .keys()
                .any(|key| !matches!(key.as_str(), "orgId" | "environmentId"))
            {
                return HttpResponse::refusal(&Refusal::invalid(
                    "unexpected view reveal parameter",
                ));
            }
            return encode_json_result(self.reveal_views(scope, actor, &req.body));
        }
        if let Some(raw_view) = path.strip_prefix(VIEW_PREFIX) {
            if let Some(id) = raw_view.strip_suffix("/lookup") {
                if method != "POST" {
                    return HttpResponse::method_not_allowed("POST");
                }
                if params
                    .keys()
                    .any(|key| !matches!(key.as_str(), "orgId" | "environmentId"))
                {
                    return HttpResponse::refusal(&Refusal::invalid(
                        "unexpected view lookup parameter",
                    ));
                }
                return match percent_decode_path(id) {
                    Ok(id) => encode_json_result(self.lookup_view(scope, actor, &id, &req.body)),
                    Err(err) => HttpResponse::refusal(&Refusal::invalid(err)),
                };
            }
            if let Some(id) = raw_view.strip_suffix("/decision") {
                if method != "POST" {
                    return HttpResponse::method_not_allowed("POST");
                }
                return match percent_decode_path(id) {
                    Ok(id) => encode_json_result(self.query_decision(scope, actor, &id, &req.body)),
                    Err(err) => HttpResponse::refusal(&Refusal::invalid(err)),
                };
            }
            return if method == "GET" {
                let view_id = match percent_decode_path(raw_view) {
                    Ok(id) => id,
                    Err(err) => return HttpResponse::refusal(&Refusal::invalid(err)),
                };
                let limit = params.get("limit").map(String::as_str);
                encode_json_result(self.query_view(scope, actor, &view_id, limit))
            } else {
                HttpResponse::method_not_allowed("GET")
            };
        }
        if let Some(id) = path
            .strip_prefix(crate::goal_routes::GOAL_PREFIX)
            .and_then(|rest| rest.strip_suffix("/evaluate"))
        {
            if method != "POST" {
                return HttpResponse::method_not_allowed("POST");
            }
            return match percent_decode_path(id) {
                Ok(id) => encode_json_result(self.evaluate_goal(scope, actor, &id, &req.body)),
                Err(err) => HttpResponse::refusal(&Refusal::invalid(err)),
            };
        }
        if path == crate::object_routes::activity::ACTIVITY_PATH {
            return self.dispatch_activity(req, scope, params, actor);
        }
        if path == timers::TIMERS_PATH {
            return self.dispatch_timers(req, scope, params, actor);
        }
        if let Some(rest) = path.strip_prefix("/v1/objects/") {
            return self.dispatch_objects(req, rest, scope, params, actor);
        }
        if path == "/v1/mcp" {
            return if method == "POST" {
                self.dispatch_mcp(scope, actor, &req.body)
            } else {
                HttpResponse::method_not_allowed("POST")
            };
        }
        HttpResponse::refusal(&Refusal::new(
            StatusCode::NOT_FOUND,
            "route.not_found",
            "unknown route",
            format!("no route matches {method} {path}"),
        ))
    }

    fn dispatch_provision(
        &self,
        method: &str,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> HttpResponse {
        if method != "POST" {
            return HttpResponse::method_not_allowed("POST");
        }
        let Some(base) = &self.trusted_base else {
            return HttpResponse::refusal(&Refusal::new(
                StatusCode::CONFLICT,
                crate::provision::codes::PROVISION_CONFLICT,
                "cell is already provisioned",
                "this runtime was booted with an already-provisioned cell",
            ));
        };
        let actor_id = actor.map(|a| a.user_id.as_str());
        let permitted = || authorize(&self.policy, self.host.scope(), scope, actor_id);
        let result = with_actor(actor, || {
            let epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
            permitted()?;
            drop(epoch);
            let turn = self.definition_turn()?;
            permitted()?;
            let admitted = admit_submission(base, self.host.scope(), body, &turn)?;
            replay(&self.host, base, &admitted)
        });
        encode_json_result(result)
    }

    fn dispatch_objects(
        &self,
        req: &HttpRequest,
        rest: &str,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
    ) -> HttpResponse {
        let method = req.method.as_str();
        let segments: Vec<&str> = rest.split('/').collect();
        match segments.as_slice() {
            [raw_type] if !raw_type.is_empty() => {
                if method != "GET" {
                    return HttpResponse::method_not_allowed("GET");
                }
                let object_type = match percent_decode_path(raw_type) {
                    Ok(t) => t,
                    Err(err) => return HttpResponse::refusal(&Refusal::invalid(err)),
                };
                let query = ObjectQueryParams {
                    filter: params.get("filter").cloned(),
                    sort: params.get("sort").cloned(),
                    limit: params.get("limit").cloned(),
                    after: params
                        .get("after")
                        .or_else(|| params.get("cursor"))
                        .cloned(),
                    total_pending: params.get("totalPending").cloned(),
                };
                let marked = match shown::asked(params) {
                    Ok(marked) => marked,
                    Err(refusal) => return HttpResponse::refusal(&refusal),
                };
                let result = if marked {
                    self.shown_page(scope, actor, &object_type, &query)
                } else {
                    self.query_objects(scope, actor, &object_type, &query)
                };
                match result {
                    Ok(page) => HttpResponse::disclosed(&page),
                    Err(refusal) => HttpResponse::refusal(&refusal),
                }
            }
            [raw_type, raw_id] | [raw_type, raw_id, "lineage"]
                if !raw_type.is_empty() && !raw_id.is_empty() =>
            {
                let lineage = segments.len() == 3;
                if !lineage && let Some(raw_reveal_id) = raw_id.strip_suffix(":reveal") {
                    return self.dispatch_reveal(req, scope, actor, raw_type, raw_reveal_id);
                }
                if method != "GET" {
                    return HttpResponse::method_not_allowed("GET");
                }
                let object_type = match percent_decode_path(raw_type) {
                    Ok(t) => t,
                    Err(err) => return HttpResponse::refusal(&Refusal::invalid(err)),
                };
                let id = match percent_decode_path(raw_id) {
                    Ok(i) => i,
                    Err(err) => return HttpResponse::refusal(&Refusal::invalid(err)),
                };
                if lineage {
                    if params
                        .keys()
                        .any(|key| !matches!(key.as_str(), "orgId" | "environmentId"))
                        || req
                            .query
                            .split('&')
                            .filter(|field| !field.is_empty())
                            .count()
                            != params.len()
                    {
                        return HttpResponse::refusal(&Refusal::invalid(
                            "lineage accepts only orgId and environmentId once each and does not support a version selector",
                        ));
                    }
                    let result = self
                        .definitions_epoch
                        .read()
                        .map_err(Refusal::host)
                        .and_then(|_epoch| {
                            with_actor(actor, || {
                                crate::object_routes::lineage::get_object_lineage(
                                    &self.host.reads(),
                                    scope,
                                    actor.map(|a| a.user_id.as_str()),
                                    &object_type,
                                    &id,
                                    &PolicyObjectAccess,
                                )
                            })
                        });
                    return match result {
                        Ok(doc) => HttpResponse::disclosed(&doc),
                        Err(refusal) => HttpResponse::refusal(&refusal),
                    };
                }
                match shown::asked(params) {
                    Ok(true) => {
                        return match self.shown_object(scope, actor, &object_type, &id) {
                            Ok(doc) => HttpResponse::disclosed(&doc),
                            Err(refusal) => HttpResponse::refusal(&refusal),
                        };
                    }
                    Ok(false) => {}
                    Err(refusal) => return HttpResponse::refusal(&refusal),
                }
                match self.get_object(scope, actor, &object_type, &id) {
                    Ok(doc) => HttpResponse::disclosed(&doc),
                    Err(refusal) => HttpResponse::refusal(&refusal),
                }
            }
            [raw_type, raw_id, "reveal"] if !raw_type.is_empty() && !raw_id.is_empty() => {
                self.dispatch_reveal(req, scope, actor, raw_type, raw_id)
            }
            _ => HttpResponse::refusal(&Refusal::new(
                StatusCode::NOT_FOUND,
                "route.not_found",
                "unknown object route",
                "expected /v1/objects/{type}[/{id}[:reveal|/lineage]]",
            )),
        }
    }

    fn dispatch_reveal(
        &self,
        req: &HttpRequest,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        raw_type: &str,
        raw_id: &str,
    ) -> HttpResponse {
        if req.method != "POST" {
            return HttpResponse::method_not_allowed("POST");
        }
        let object_type = match percent_decode_path(raw_type) {
            Ok(t) => t,
            Err(err) => return HttpResponse::refusal(&Refusal::invalid(err)),
        };
        let id = match percent_decode_path(raw_id) {
            Ok(i) => i,
            Err(err) => return HttpResponse::refusal(&Refusal::invalid(err)),
        };
        let reveal = match NornRevealRequest::parse(&req.body, &req.headers) {
            Ok(reveal) => reveal,
            Err(err) => return HttpResponse::refusal(&err),
        };
        encode_json_result(self.reveal(scope, actor, &object_type, &id, &reveal))
    }

    fn dispatch_labels(
        &self,
        req: &HttpRequest,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
    ) -> HttpResponse {
        if req.method != "GET" {
            return HttpResponse::method_not_allowed("GET");
        }
        let query = LabelsQuery {
            org_id: scope.org_id.clone(),
            environment_id: scope.environment_id.clone(),
            locale: params.get("locale").cloned().unwrap_or_default(),
            version: params.get("version").and_then(|v| v.parse().ok()),
        };
        let if_none_match = req.joined_header("if-none-match");
        let outcome = {
            let Ok(_epoch) = self.definitions_epoch.read() else {
                return HttpResponse::refusal(&Refusal::host("definitions epoch lock poisoned"));
            };
            let actor_id = actor.map(|a| a.user_id.as_str());
            with_actor(actor, || {
                get_labels_conditional(&self.host, &query, actor_id, if_none_match.as_deref())
            })
        };
        match outcome {
            Ok(LabelsOutcome::NotModified { etag }) => HttpResponse {
                status: 304,
                headers: vec![("etag".to_owned(), etag)],
                body: String::new(),
            },
            Ok(LabelsOutcome::Catalog(catalog)) => {
                let etag = catalog.etag.clone();
                let mut resp = encode_json_result(Ok(catalog));
                resp.headers.push(("etag".to_owned(), etag));
                resp
            }
            Err(refusal) => HttpResponse::refusal(&refusal),
        }
    }

    fn admit_issue_access(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
    ) -> Result<(), Refusal> {
        let actor_id = actor.map(|a| a.user_id.as_str());
        with_actor(actor, || {
            crate::routes::admit_definition_read(
                &self.host,
                scope.org_id.as_deref(),
                scope.environment_id.as_deref(),
                actor_id,
            )
            .map(|_epoch| ())
        })
    }

    fn dispatch_issues(
        &self,
        req: &HttpRequest,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
    ) -> HttpResponse {
        let method = req.method.as_str();
        let path = req.path.as_str();
        if path == REPORT_PATH {
            if method != "POST" {
                return HttpResponse::method_not_allowed("POST");
            }
            if let Err(refusal) = self.admit_issue_access(scope, actor) {
                return HttpResponse::refusal(&refusal);
            }
            let max_body = crate::route_table::max_body_bytes("POST", REPORT_PATH);
            if req.body.len() > max_body {
                return HttpResponse::refusal(&Refusal::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "request.body_too_large",
                    "request body exceeds limit",
                    format!("maximum allowed body is {max_body} bytes"),
                ));
            }
            let submission = match decode_report_request(&req.body) {
                Ok(parsed) => parsed,
                Err(refusal) => return HttpResponse::refusal(&refusal),
            };
            return encode_json_result(self.report_issue(scope, actor, &submission));
        }
        if path == ISSUES_PATH {
            return self.dispatch_issues_list(method, scope, params, actor);
        }
        if let Some(raw_id) = issue_id_path(path) {
            if method != "GET" {
                return HttpResponse::method_not_allowed("GET");
            }
            if let Err(refusal) = self.admit_issue_access(scope, actor) {
                return HttpResponse::refusal(&refusal);
            }
            let issue_id = match percent_decode_path(raw_id) {
                Ok(id) if !id.is_empty() && !id.contains('/') && id != "report" => id,
                Ok(_) => return HttpResponse::refusal(&Refusal::invalid("invalid issue id")),
                Err(err) => return HttpResponse::refusal(&Refusal::invalid(err)),
            };
            return encode_json_result(self.get_issue(scope, actor, &issue_id));
        }
        HttpResponse::refusal(&Refusal::new(
            StatusCode::NOT_FOUND,
            "route.not_found",
            "unknown route",
            format!("no route matches {method} {path}"),
        ))
    }

    fn dispatch_issues_list(
        &self,
        method: &str,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
    ) -> HttpResponse {
        const ALLOWED: &[&str] = &[
            "orgId",
            "environmentId",
            "category",
            "artifactId",
            "tool",
            "refusalCode",
            "definitionsVersion",
            "limit",
        ];
        if method != "GET" {
            return HttpResponse::method_not_allowed("GET");
        }
        if let Err(refusal) = self.admit_issue_access(scope, actor) {
            return HttpResponse::refusal(&refusal);
        }
        if let Some(unknown) = params.keys().find(|key| !ALLOWED.contains(&key.as_str())) {
            return HttpResponse::refusal(&Refusal::invalid(format!(
                "unknown query parameter: {unknown}"
            )));
        }
        let category = match params
            .get("category")
            .map(|raw| {
                IssueCategory::parse(raw)
                    .ok_or_else(|| Refusal::invalid(format!("unknown category: {raw}")))
            })
            .transpose()
        {
            Ok(parsed) => parsed,
            Err(refusal) => return HttpResponse::refusal(&refusal),
        };
        let definitions_version = match params
            .get("definitionsVersion")
            .map(|raw| {
                raw.parse::<u64>()
                    .map_err(|err| Refusal::invalid(format!("definitionsVersion: {err}")))
            })
            .transpose()
        {
            Ok(parsed) => parsed,
            Err(refusal) => return HttpResponse::refusal(&refusal),
        };
        let limit = match params
            .get("limit")
            .map(|raw| {
                raw.parse::<usize>()
                    .map_err(|err| Refusal::invalid(format!("limit: {err}")))
            })
            .transpose()
        {
            Ok(parsed) => parsed,
            Err(refusal) => return HttpResponse::refusal(&refusal),
        };
        let query = ListIssuesQuery {
            org_id: scope.org_id.clone(),
            environment_id: scope.environment_id.clone(),
            category,
            artifact_id: params.get("artifactId").cloned(),
            tool: params.get("tool").cloned(),
            refusal_code: params.get("refusalCode").cloned(),
            definitions_version,
            limit,
        };
        encode_json_result(self.list_issues(&query, actor))
    }

    fn dispatch_mcp(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> HttpResponse {
        if let Err(refusal) = self.admit_issue_access(scope, actor) {
            return HttpResponse::refusal(&refusal);
        }
        let Some(caller) = actor else {
            return HttpResponse::refusal(&crate::authz::read_denied());
        };
        let version = match self.active_definitions_version() {
            Ok(v) => v.unwrap_or(0),
            Err(refusal) => return HttpResponse::refusal(&refusal),
        };
        let binding = format!("{}:{}:{version}", self.host.scope().key(), caller.user_id);
        let tool = match crate::mcp::report_issue_tool() {
            Ok(tool) => tool,
            Err(refusal) => return HttpResponse::refusal(&refusal),
        };
        let mut tools = vec![tool];
        if cfg!(all(feature = "datafusion", not(target_arch = "wasm32"))) {
            match crate::mcp::capacity_tool() {
                Ok(tool) => tools.push(tool),
                Err(refusal) => return HttpResponse::refusal(&refusal),
            }
        }
        let mut session = match crate::mcp::Session::new(tools, &binding) {
            Ok(s) => s
                .stateless()
                .with_instructions(crate::mcp::ISSUE_MCP_INSTRUCTIONS),
            Err(refusal) => return HttpResponse::refusal(&refusal),
        };
        let mut backend = RuntimeMcpBackend {
            runtime: self,
            scope,
            actor: Some(caller),
        };
        match session.handle(body, &mut backend) {
            Ok(Some(reply)) => HttpResponse::json(200, reply),
            Ok(None) => HttpResponse {
                status: 204,
                headers: Vec::new(),
                body: String::new(),
            },
            Err(refusal) => HttpResponse::refusal(&refusal),
        }
    }
}

struct RuntimeMcpBackend<'a, E: SqlEngine> {
    runtime: &'a CellRuntime<E>,
    scope: &'a ScopeQuery,
    actor: Option<&'a LocalActor>,
}

impl<E: SqlEngine> crate::mcp::Backend for RuntimeMcpBackend<'_, E> {
    fn call(
        &mut self,
        name: &str,
        arguments: norn_ir::RuntimeObject,
        _metadata: norn_ir::RuntimeObject,
    ) -> Result<crate::mcp::CallOutput, Refusal> {
        if name == crate::mcp::CAPACITY_TOOL {
            let request: crate::mcp::CapacityRequest =
                norn_ir::runtime::decode(&norn_ir::RuntimeValue::Object(arguments))
                    .map_err(|_error| Refusal::invalid("invalid capacity request"))?;
            let body = serde_json::to_string(&request.goal).map_err(Refusal::host)?;
            let answer =
                self.runtime
                    .query_decision(self.scope, self.actor, &request.view_id, &body)?;
            return Ok(crate::mcp::CallOutput {
                value: norn_ir::runtime::encode(&answer).map_err(Refusal::host)?,
                is_error: false,
            });
        }
        if name == REPORT_ISSUE_TOOL {
            let request: ReportIssueRequest =
                norn_ir::runtime::decode(&norn_ir::RuntimeValue::Object(arguments)).map_err(
                    |error| {
                        Refusal::invalid(format!(
                            "the body is not a valid issue report (free-text and unknown fields are rejected): {error}"
                        ))
                    },
                )?;
            let response = self
                .runtime
                .report_issue(self.scope, self.actor, &request)?;
            let value = norn_ir::runtime::encode(&response).map_err(Refusal::host)?;
            return Ok(crate::mcp::CallOutput {
                value,
                is_error: false,
            });
        }
        Err(Refusal::new(
            StatusCode::NOT_FOUND,
            "mcp.unknown_tool",
            format!("unknown tool `{name}`"),
            "no tool with that name is offered on this cell",
        ))
    }
}

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
impl CellRuntime<norn_cell::engine::NativeEngine> {
    pub fn open_in_memory(
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
    ) -> Result<Self, Refusal> {
        let engine = norn_cell::engine::NativeEngine::open_in_memory().map_err(Refusal::host)?;
        Self::open_engine(engine, scope, clock_ms, packs, None)
    }

    pub fn open_file(
        db_path: &std::path::Path,
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
    ) -> Result<Self, Refusal> {
        Self::open_durable(
            db_path,
            scope,
            clock_ms,
            packs,
            norn_cell::StoreOptions::default(),
            None,
        )
    }

    pub fn open_wal_file(
        db_path: &std::path::Path,
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
    ) -> Result<Self, Refusal> {
        let options = norn_cell::StoreOptions {
            journal_mode: norn_cell::JournalMode::Wal,
            ..norn_cell::StoreOptions::default()
        };
        Self::open_durable(db_path, scope, clock_ms, packs, options, None)
    }

    pub fn open_sealed_wal_file(
        db_path: &std::path::Path,
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
        policy: PackSeal,
    ) -> Result<Self, Refusal> {
        let options = norn_cell::StoreOptions {
            journal_mode: norn_cell::JournalMode::Wal,
            ..norn_cell::StoreOptions::default()
        };
        Self::open_durable(db_path, scope, clock_ms, packs, options, Some(policy))
    }

    fn open_durable(
        db_path: &std::path::Path,
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
        options: norn_cell::StoreOptions,
        seal: Option<PackSeal>,
    ) -> Result<Self, Refusal> {
        let engine = norn_cell::engine::NativeEngine::open(db_path, options)
            .map_err(|error| Refusal::from_open_error(&error))?;
        Self::open_engine(engine, scope, clock_ms, packs, seal)
    }

    pub fn backup_file(source: &std::path::Path, target: &std::path::Path) -> Result<(), Refusal> {
        let engine =
            norn_cell::engine::NativeEngine::open_read_only(source).map_err(Refusal::host)?;
        engine.backup_to_file(target).map_err(Refusal::host)
    }

    pub fn checkpoint_wal(&self) -> Result<(), Refusal> {
        self.checkpoint_wal_truncate().map(|_stats| ())
    }

    pub fn checkpoint_wal_passive(&self) -> Result<norn_cell::WalCheckpoint, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let cell = self.host.cell()?;
        cell.owner().checkpoint_wal_passive().map_err(Refusal::host)
    }

    pub fn checkpoint_wal_truncate(&self) -> Result<norn_cell::WalCheckpoint, Refusal> {
        let _epoch = self.definitions_epoch.write().map_err(Refusal::host)?;
        let cell = self.host.cell()?;
        cell.owner()
            .checkpoint_wal_truncate()
            .map_err(Refusal::host)
    }
}

fn encode_json_result<T: serde::Serialize>(result: Result<T, Refusal>) -> HttpResponse {
    match result {
        Ok(value) => match serde_json::to_string(&value) {
            Ok(body) => HttpResponse::json(200, body),
            Err(err) => HttpResponse::refusal(&Refusal::host(err)),
        },
        Err(refusal) => HttpResponse::refusal(&refusal),
    }
}

#[must_use]
pub fn encode_object_component(value: &str) -> String {
    const RESERVED: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    percent_encoding::utf8_percent_encode(value, RESERVED).to_string()
}

pub fn percent_decode_path(raw: &str) -> Result<String, String> {
    percent_decode(raw, false)
}

pub fn percent_decode_query(raw: &str) -> Result<String, String> {
    percent_decode(raw, true)
}

fn percent_decode(raw: &str, plus_as_space: bool) -> Result<String, String> {
    if !has_valid_percent_escapes(raw.as_bytes()) {
        return Err("invalid percent-encoding".to_owned());
    }
    let normalized = if plus_as_space && raw.contains('+') {
        std::borrow::Cow::Owned(raw.replace('+', " "))
    } else {
        std::borrow::Cow::Borrowed(raw)
    };
    percent_encoding::percent_decode_str(&normalized)
        .decode_utf8()
        .map(std::borrow::Cow::into_owned)
        .map_err(|err| format!("invalid UTF-8: {err}"))
}

fn has_valid_percent_escapes(bytes: &[u8]) -> bool {
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let valid = bytes
                .get(i.saturating_add(1))
                .is_some_and(u8::is_ascii_hexdigit)
                && bytes
                    .get(i.saturating_add(2))
                    .is_some_and(u8::is_ascii_hexdigit);
            if !valid {
                return false;
            }
            i = i.saturating_add(3);
        } else {
            i = i.saturating_add(1);
        }
    }
    true
}

#[must_use]
pub fn parse_query(query: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if let (Ok(key), Ok(val)) = (percent_decode_query(k), percent_decode_query(v)) {
            out.insert(key, val);
        }
    }
    out
}
