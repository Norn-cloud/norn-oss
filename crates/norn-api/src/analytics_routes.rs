//! D102/D136: routes of a host whose analytics run on the tenant's engine.
//!
//! Questions run on the engine rather than scanning the cell's store; the cell
//! keeps admission, authorization, row gates, lineage and answer verification.
//! Operations are typed with no caller-supplied SQL or expressions (#733).
//! The exchange (frontier -> sync -> op) is stateless so Durable Objects can
//! yield and re-enter with full re-authorization on every step.

use std::collections::BTreeMap;

use norn_cell::analytics::{
    EngineRefusal, EvaluateRequest, EvaluateResponse, ExportFormat, ExportRequest, FileFormat,
    FileSource, FrontierResponse, LandRequest, LandResponse, LoadRequest, RuleCheck, SettleRequest,
    Source, StoreRequest, StoredObject, TableSchema, TenantId, dataset_cache_id, hex_digest,
};
use norn_cell::compute::{QueryContext, QueryResult, RowVisibilityRole};
use norn_cell::dataset_manifest::{
    CommittedManifest, DatasetManifest, DatasetRequest, MANIFEST_VERSION, ManifestCounts,
    ManifestFile, ManifestPins, ManifestSource,
};
use norn_cell::engine::SqlEngine;
use norn_cell::{CellError, CellStore, ObjectRecord};
use norn_checker::EffectiveCatalog;
use norn_checker::metric::compute::{QuestionPlan, UNSUPPORTED_ENGINE};
use norn_ir::{MetricDefinition, QuestionIR};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::authz::{Operation, ReadCapability};
use crate::host::DevHost;
use crate::object_routes::{ObjectAccess, uniform_gate, uniform_sources_gate};
use crate::question_routes::{AdHocQuestions, QuestionRuntime, QuestionSnapshot, exact_or_refuse};
use crate::refusal::Refusal;
use crate::scope::{CellScope, ScopeQuery};

/// Committed versions sent per sync batch.
const SYNC_BATCH: usize = 5_000;
/// Engine steps one answer may take before it refuses.
pub const MAX_STEPS: u32 = norn_cell::analytics::MAX_ENGINE_STEPS;
/// Lifetime of the presigned URLs a load reads and lands through, in seconds.
const LOAD_URL_SECONDS: u64 = 900;

/// One engine operation, as the host sends it: `POST /v1/<op>` with `body`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EngineCall {
    /// `frontier`, `sync`, `evaluate`, `members`, `profile`, `page`, `land`,
    /// `store` or `export`.
    pub op: String,
    /// Call identity echoed in the answer so stale answers are ignored.
    pub digest: String,
    /// Typed JSON request body.
    pub body: String,
    /// Response headers when the host streams the answer directly (exports).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<BTreeMap<String, String>>,
    /// OLAP-CRED-1: cell-minted tenant-scoped bearer credential for this call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

/// The engine's answer to an [`EngineCall`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineAnswer {
    /// The call's operation.
    pub op: String,
    /// The call's digest.
    pub digest: String,
    /// HTTP status.
    pub status: u16,
    /// The response body.
    pub body: String,
}

impl EngineCall {
    fn new(op: &str, request: &impl Serialize) -> Result<Self, CellError> {
        let body =
            serde_json::to_string(request).map_err(|e| CellError::Encoding(e.to_string()))?;
        Ok(Self {
            op: op.to_owned(),
            digest: hex_digest(body.as_bytes()),
            body,
            stream: None,
            credential: None,
        })
    }
}

/// How the cell reaches its engine.
pub trait Transport: Send + Sync {
    /// What the engine this transport reaches answers exactly (D136).
    fn capabilities(&self) -> norn_cell::analytics::EngineCapabilities;
    /// The answer the host re-entered the cell with, once.
    fn resumed(&self) -> Option<EngineAnswer>;
    /// Perform `call` now, or `None` when the host must perform it and re-enter.
    fn call(&self, call: &EngineCall) -> Option<EngineAnswer>;
}

mod answer_gate;
mod profile_view;
use answer_gate::{finish_answer, grain_admitted, linked_rows_admitted, linked_targets_admitted};
use profile_view::property_profile;

/// The marker error of a request that ended with an engine call; the host
/// performs the call and re-enters instead of answering.
fn pending() -> CellError {
    CellError::Engine("an analytics engine call is pending".to_owned())
}

fn decode<T: serde::de::DeserializeOwned>(body: &str) -> Result<T, CellError> {
    serde_json::from_str(body).map_err(|e| CellError::Engine(format!("engine answer: {e}")))
}

/// A Core 03 refusal the engine reported, as the cell's own.
fn refused(body: &str) -> CellError {
    let code = decode::<EngineRefusal>(body).map_or_default(|r| r.code);
    for known in [
        UNSUPPORTED_ENGINE,
        "core.compute.bound_exceeded",
        "core.compute.stale_input",
    ] {
        if code == known {
            return CellError::ComputeRefused(known);
        }
    }
    CellError::Engine(format!("the analytics engine refused: {code}"))
}

/// ANALYTICS-FRONTIER-1: bring `world`'s mirror to `head`, then perform
/// `last` and return its answer.
fn exchange<E: SqlEngine>(
    store: &CellStore<E>,
    transport: &dyn Transport,
    tenant: &TenantId,
    world: Option<(&str, u64)>,
    last: &EngineCall,
) -> Result<EngineAnswer, CellError> {
    exchange_from(store, transport, tenant, world, last, transport.resumed())
}

/// [`exchange`], re-entered with `answer`.
fn exchange_from<E: SqlEngine>(
    store: &CellStore<E>,
    transport: &dyn Transport,
    tenant: &TenantId,
    world: Option<(&str, u64)>,
    last: &EngineCall,
    mut answer: Option<EngineAnswer>,
) -> Result<EngineAnswer, CellError> {
    let Some((world, head)) = world else {
        return match answer.filter(|a| a.digest == last.digest) {
            Some(answer) => Ok(answer),
            None => transport.call(last).ok_or_else(pending),
        };
    };
    let frontier = EngineCall::new("frontier", &store.analytics_frontier(tenant, world)?)?;
    let mut next = frontier.clone();
    for _ in 0..MAX_STEPS {
        if let Some(done) = answer.take() {
            next = match (done.op.as_str(), done.status) {
                (_, _) if done.digest == last.digest => return Ok(done),
                ("frontier" | "sync", 200) => {
                    let reached = decode::<FrontierResponse>(&done.body)?.frontier;
                    if reached >= head {
                        last.clone()
                    } else {
                        let batch = store.analytics_delta(tenant, world, reached, SYNC_BATCH)?;
                        EngineCall::new("sync", &batch.request)?
                    }
                }
                // A moved mirror or an answer to a stale call: start from the frontier again.
                (_, 409 | 200) => frontier.clone(),
                (_, _) => return Err(refused(&done.body)),
            };
        }
        answer = Some(transport.call(&next).ok_or_else(pending)?);
    }
    Err(CellError::Engine(
        "the analytics exchange did not settle".to_owned(),
    ))
}

fn mirror_world(source: &Source) -> Option<(&str, u64)> {
    match source {
        Source::Mirror {
            world, frontier, ..
        } => Some((world.as_str(), *frontier)),
        Source::Dataset { .. } => None,
    }
}

/// QUERY-ENGINE-1 on the engine: the lowered question at the prepared head.
fn evaluate_on<E: SqlEngine>(
    store: &CellStore<E>,
    transport: &dyn Transport,
    tenant: &TenantId,
    request: &EvaluateRequest,
) -> Result<EvaluateResponse, CellError> {
    if !transport
        .capabilities()
        .answers(&request.query, &request.source)
    {
        return Err(CellError::ComputeRefused(UNSUPPORTED_ENGINE));
    }
    let call = EngineCall::new("evaluate", request)?;
    let answer = exchange(
        store,
        transport,
        tenant,
        mirror_world(&request.source),
        &call,
    )?;
    if answer.status == 200 {
        decode(&answer.body)
    } else {
        Err(refused(&answer.body))
    }
}

/// A question runtime whose answers come from the tenant's engine. Every
/// other decision is the wrapped runtime's.
pub struct EngineQuestions<'a, E: SqlEngine> {
    inner: &'a dyn AdHocQuestions<E>,
    transport: &'a dyn Transport,
    tenant: TenantId,
}

impl<'a, E: SqlEngine> EngineQuestions<'a, E> {
    /// Answer `inner`'s questions on the engine `transport` reaches, for the
    /// cell bound to `scope`.
    #[must_use]
    pub fn new(
        inner: &'a dyn AdHocQuestions<E>,
        transport: &'a dyn Transport,
        scope: &CellScope,
    ) -> Self {
        Self {
            inner,
            transport,
            tenant: TenantId::of_scope(&scope.key()),
        }
    }
}

impl<E: SqlEngine> QuestionRuntime<E> for EngineQuestions<'_, E> {
    fn plan(&self, question: &str) -> Result<QuestionPlan, Refusal> {
        self.inner.plan(question)
    }
    fn question_names(&self) -> Vec<String> {
        self.inner.question_names()
    }
    fn snapshot(
        &self,
        store: &CellStore<E>,
        plan: &QuestionPlan,
        actor: &str,
    ) -> Result<QuestionSnapshot, Refusal> {
        self.inner.snapshot(store, plan, actor)
    }
    fn snapshot_at(
        &self,
        store: &CellStore<E>,
        plan: &QuestionPlan,
        actor: &str,
        answered: Option<(u64, u64)>,
    ) -> Result<QuestionSnapshot, Refusal> {
        self.inner.snapshot_at(store, plan, actor, answered)
    }
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        question: &str,
        capability: ReadCapability,
        row: Option<&ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        self.inner.access(scope, actor, question, capability, row)
    }
    fn min_disclosed_bucket(&self) -> usize {
        self.inner.min_disclosed_bucket()
    }
    fn handle_key(&self) -> &[u8] {
        self.inner.handle_key()
    }
    fn as_ad_hoc(&self) -> Option<&dyn AdHocQuestions<E>> {
        Some(self)
    }
    fn configured_connections(&self) -> BTreeMap<String, String> {
        self.inner.configured_connections()
    }
    fn configured_connection_bindings(
        &self,
    ) -> std::collections::BTreeSet<norn_cell::flow_run::ConnectionBindingPin> {
        self.inner.configured_connection_bindings()
    }
    fn collection_access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        self.inner
            .collection_access(scope, actor, capability, object_type)
    }
    /// D102: the engine answers when both the root grain whole-type probe
    /// (`RowVisibilityRole::GrainProbe`) and, for linked-time questions, the
    /// policy-backed unconditional linked-target probe
    /// (`RowVisibilityRole::LinkedTargetProbe`) admit sidecar evaluation.
    /// When either probe cannot admit the sidecar (for example, per-Run
    /// inherited sources split across Runs, or row-conditional linked targets),
    /// evaluation falls back to exact concrete-row evaluation on the cell
    /// store, or returns `core.compute.unsupported_engine` where exact cell
    /// evaluation is unsupported (loaded datasets).
    fn evaluate(
        &self,
        store: &CellStore<E>,
        plan: &QuestionPlan,
        context: QueryContext,
        visible: &mut dyn FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError>,
    ) -> Result<QueryResult, CellError> {
        let grain = plan.grain().as_str().to_owned();
        let scope = context.scope.clone();
        let exact_context = context.clone();
        if !grain_admitted(store, &grain, &scope, visible)?
            || !linked_targets_admitted(store, plan, &scope, visible)?
        {
            return exact_or_refuse(store, plan, |store| {
                store.evaluate_question_with_role(plan, exact_context, visible)
            });
        }
        let prepared = store
            .analytics_prepare(plan, context, &self.tenant)?
            .expecting(self.transport.capabilities().engine);
        let is_dataset = matches!(prepared.request().source, Source::Dataset { .. });
        let response = evaluate_on(store, self.transport, &self.tenant, prepared.request())?;
        let mut result = store.analytics_answer(prepared, response)?;
        if !linked_rows_admitted(store, plan, &result, visible)?
            || !finish_answer(store, plan, &mut result, None, is_dataset, visible)?
        {
            return exact_or_refuse(store, plan, |store| {
                store.evaluate_question_with_role(plan, exact_context, visible)
            });
        }
        Ok(result)
    }
    /// ASOF-KNOWLEDGE-1 on the engine: the answer as known at `cutoff`, from
    /// the mirror at the cutoff's frontier, in the exact engine's historical
    /// envelope; gated as a current answer is, falling back to exact historical
    /// concrete-row evaluation when whole-type probes cannot admit the sidecar
    /// (or refusing loaded datasets where exact evaluation is unsupported).
    fn evaluate_known_at(
        &self,
        store: &CellStore<E>,
        plan: &QuestionPlan,
        context: QueryContext,
        cutoff: norn_cell::KnowledgeCutoff,
        visible: &mut dyn FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError>,
    ) -> Result<norn_cell::compute::HistoricalQuestionResult, CellError> {
        let grain = plan.grain().as_str().to_owned();
        let exact_context = context.clone();
        if !grain_admitted(store, &grain, &context.scope, visible)?
            || !linked_targets_admitted(store, plan, &context.scope, visible)?
        {
            return exact_or_refuse(store, plan, |store| {
                store.evaluate_question_known_at_with_role(plan, exact_context, cutoff, visible)
            });
        }
        let prepared = store
            .analytics_prepare_known_at(plan, context, &self.tenant, cutoff)?
            .expecting(self.transport.capabilities().engine);
        let is_dataset = matches!(prepared.request().source, Source::Dataset { .. });
        let response = evaluate_on(store, self.transport, &self.tenant, prepared.request())?;
        let mut answer = store.analytics_answer_known_at(prepared, response)?;
        if !finish_answer(
            store,
            plan,
            &mut answer.result,
            Some(cutoff),
            is_dataset,
            visible,
        )? {
            return exact_or_refuse(store, plan, |store| {
                store.evaluate_question_known_at_with_role(plan, exact_context, cutoff, visible)
            });
        }
        Ok(answer)
    }
}

impl<E: SqlEngine> AdHocQuestions<E> for EngineQuestions<'_, E> {
    fn definitions(&self) -> &[MetricDefinition] {
        self.inner.definitions()
    }
    fn catalog(&self) -> &EffectiveCatalog {
        self.inner.catalog()
    }
    fn max_rows(&self) -> u32 {
        self.inner.max_rows()
    }
    fn max_buckets(&self) -> usize {
        self.inner.max_buckets()
    }
    /// The wrapped runtime admits: a derived question keeps its default unit
    /// and currency grouping on the engine (METRIC-UNIT-PARTITION-1).
    fn admit(
        &self,
        question: &QuestionIR,
        max_rows: u32,
    ) -> Result<QuestionPlan, Vec<norn_checker::Diagnostic>> {
        self.inner.admit(question, max_rows)
    }
    fn unit_partition(&self, metric: &str) -> Vec<String> {
        self.inner.unit_partition(metric)
    }
}

fn engine_failure(error: CellError) -> Refusal {
    if matches!(error, CellError::ComputeRefused(_)) {
        Refusal::from_compute(error)
    } else {
        Refusal::host(error)
    }
}

/// `GET /v1/objects/{type}:export` parameters.
#[derive(Debug, Clone, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct ExportQuery {
    /// Organization scope.
    pub org_id: Option<String>,
    /// Environment scope.
    pub environment_id: Option<String>,
    /// Comma-separated stored property ids, each once; each row also carries
    /// its own `id` and `version`, so no property of those names is exported.
    pub columns: String,
    /// `parquet` (the default) or `jsonl`.
    pub format: Option<String>,
}

/// D102: every row of `object_type` the caller may read, with the named
/// properties plus `id` and `version`, from the tenant's engine, exact at the
/// cell's verified head (or a dataset's current load). The caller needs
/// Population and Values on the type; quarantined rows are left out, as on a
/// page. The host streams the engine's file; the snapshot it is exact at is
/// the `Norn-Snapshot` header (`c<commit>` or `l<load>`).
///
/// # Errors
/// A denied gate (one opaque 403), an unknown type (404), an unknown,
/// repeated or reserved column or an unknown format (400), or an
/// unreachable engine.
#[utoipa::path(get, path = "/v1/objects/{type}:export", params(("type" = String, Path, description = "The concept to export."), ExportQuery), responses((status = 200, description = "The rows, as Parquet (`application/vnd.apache.parquet`) or JSON lines (`application/x-ndjson`); `Norn-Snapshot` names the snapshot they are exact at.", content(("application/vnd.apache.parquet"), ("application/x-ndjson"))), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 404, description = "The request was refused: not found.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn export_objects<E: SqlEngine>(
    host: &DevHost<E>,
    query: &ExportQuery,
    actor: Option<&str>,
    object_type: &str,
    access: &dyn ObjectAccess,
    transport: &dyn Transport,
) -> Result<(), Refusal> {
    let scope = ScopeQuery {
        org_id: query.org_id.clone(),
        environment_id: query.environment_id.clone(),
    };
    if !uniform_gate(host, &scope, actor, object_type, access)? {
        return Err(crate::authz::read_denied());
    }
    let format = match query.format.as_deref() {
        None | Some("parquet") => ExportFormat::Parquet,
        Some("jsonl") => ExportFormat::Jsonl,
        Some(_) => return Err(Refusal::invalid("format is parquet or jsonl")),
    };
    let columns: Vec<String> = query
        .columns
        .split(',')
        .filter(|c| !c.is_empty())
        .map(str::to_owned)
        .collect();
    let guard = host.cell()?;
    let store = guard.store();
    // PRIVACY-1 / QUESTION-STEP-1: an export carries stored values, so
    // `admit_export` brackets the marking check, inherited Run question source
    // grants, and the exported source at one sealed cell version (S3, #1547)
    // and issues a non-cloneable permit consumed at export dispatch.
    let permit = crate::privacy::disclosure::admit_export(host, store, access, actor, object_type)?;
    let table = store.analytics_table(object_type).map_err(engine_failure)?;
    let mut named = std::collections::BTreeSet::new();
    for column in &columns {
        if ["id", "version"].contains(&column.as_str()) {
            return Err(Refusal::invalid(format!(
                "`{column}` is each row's own column; a property of that name is not exported"
            )));
        }
        if !table.columns.iter().any(|c| &c.id == column) {
            return Err(Refusal::invalid(format!(
                "`{column}` is not a stored property of {object_type}"
            )));
        }
        if !named.insert(column) {
            return Err(Refusal::invalid(format!("`{column}` is named twice")));
        }
    }
    dispatch_export(
        store,
        transport,
        &host.scope().key(),
        permit,
        columns,
        format,
    )
}

fn dispatch_export<E: SqlEngine>(
    store: &CellStore<E>,
    transport: &dyn Transport,
    scope_key: &str,
    permit: crate::privacy::disclosure::DisclosedExportPermit,
    columns: Vec<String>,
    format: ExportFormat,
) -> Result<(), Refusal> {
    let (source, snapshot) = permit.into_parts();
    let tenant = TenantId::of_scope(scope_key);
    let mut call = EngineCall::new(
        "export",
        &ExportRequest {
            tenant: tenant.clone(),
            source: source.clone(),
            columns,
            format,
            model_pin: Some(store.model().model_hash().to_owned()),
        },
    )
    .map_err(engine_failure)?;
    call.stream = Some(BTreeMap::from([
        ("norn-snapshot".to_owned(), snapshot),
        ("norn-withheld-rows".to_owned(), "0".to_owned()),
    ]));
    let answer = exchange(store, transport, &tenant, mirror_world(&source), &call)
        .map_err(engine_failure)?;
    // A streamed export ends the request with the call; any answer that
    // re-enters is the engine's refusal.
    Err(engine_failure(refused(&answer.body)))
}

/// `POST /v1/datasets:load` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DatasetLoadRequest {
    /// A completed upload of this cell.
    pub upload_id: String,
    /// The admitted object type the rows are typed by.
    pub object_type: String,
    /// MANIFEST-03: the admitted mapping onto the type the load binds its
    /// columns by; needed only when more than one maps onto it.
    #[serde(default)]
    pub mapping: Option<String>,
    /// MANIFEST-04: the caller's key for this load. A retry with the same
    /// key and the same request answers with the first load's receipt; the
    /// same key with another request is refused (409
    /// `dataset.request_conflict`). A load without a key always commits.
    #[serde(default)]
    pub request_key: Option<String>,
}

/// A completed upload, as the cell recorded it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadRecord {
    /// The object's durable URI.
    pub uri: String,
    /// Its SHA-256, computed by the cell.
    pub sha256: String,
    /// Its declared content type.
    pub content_type: String,
    /// The file's name, as uploaded.
    pub file_name: String,
}

/// The cell's completed uploads and the object store they live in.
pub trait Uploads {
    /// The completed upload `id`, if any.
    fn record(&self, id: &str) -> Option<UploadRecord>;
    /// Whether `id` is an upload identity this host issued, readable from the
    /// cell scope `scope_key`, sealed to the object at exactly `uri`
    /// (UPLOAD-ID-1). A kept `source.Upload` record names a URI; only this
    /// answer makes it one the cell may sign (S5).
    fn issued(&self, id: &str, scope_key: &str, uri: &str) -> bool;
    /// A GET URL for exactly `uri`, valid for `seconds` from `now_ms`.
    fn presigned_get(&self, uri: &str, seconds: u64, now_ms: u64) -> Option<String>;
    /// MANIFEST-LAND-1: a PUT URL for the object `key` the cell lands a
    /// dataset file at, valid for `seconds` from `now_ms`, and its durable URI.
    fn presigned_put(&self, key: &str, seconds: u64, now_ms: u64) -> Option<(String, String)>;
}

/// The outcome of `POST /v1/datasets:load`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornDatasetLoad {
    /// The dataset's object type.
    pub object_type: String,
    /// The `upload` connection the load is reported under (SYNC-REPORT-1).
    pub connection_id: String,
    /// The landing identity; answers over the dataset name it.
    pub load: String,
    /// MANIFEST-1: the committed manifest's identity.
    pub manifest: String,
    /// The receipt of the one commit that admitted the manifest.
    pub receipt: String,
    /// That commit's sequence number.
    pub commit_seq: u64,
    /// The source file's durable URI.
    pub uri: String,
    /// The source file's SHA-256, verified by the engine.
    pub sha256: String,
    /// The landed data file: every admitted row, columnar.
    pub data: NornDatasetFile,
    /// The landed held-set file: every held-back row and its reason.
    pub held: NornDatasetFile,
    /// Rows admitted as trusted: typed, and held back by no rule (LAW-02).
    pub rows: u64,
    /// Rows quarantined because they could not be typed.
    pub rejected: u64,
    /// Quarantined rows per reason code (`bulk.*`).
    pub reasons: BTreeMap<String, u64>,
    /// MANIFEST-LAWS-1: findings of each law and invariant, by rule.
    pub findings: BTreeMap<String, NornRuleFindings>,
    /// Typed rows a law or invariant holds back: in the held-set file, not
    /// among `rows`.
    pub held_by_rules: u64,
    /// Source file size in bytes.
    pub bytes: u64,
    /// Load time in milliseconds.
    pub millis: u64,
}

/// MANIFEST-LAWS-1: one law or invariant's findings over a dataset.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornRuleFindings {
    /// The law (`law:<id>`) or invariant (`invariant:<id>`).
    pub label: String,
    /// Rows that fail it.
    pub rows: u64,
    /// Whether a failing row is held back.
    pub holds: bool,
}

/// One landed dataset file, named by content.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornDatasetFile {
    /// The object's durable URI.
    pub uri: String,
    /// Its SHA-256.
    pub sha256: String,
    /// Rows in it.
    pub rows: u64,
    /// Bytes in it.
    pub bytes: u64,
}

impl From<&ManifestFile> for NornDatasetFile {
    fn from(file: &ManifestFile) -> Self {
        Self {
            uri: file.uri.clone(),
            sha256: file.sha256.clone(),
            rows: file.rows,
            bytes: file.bytes,
        }
    }
}

/// BULK-LOAD-1: load a completed upload into the tenant's engine as the
/// dataset `objectType`, typed by that admitted definition. The engine reads
/// the object through a presigned URL, verifies its SHA-256, types every row,
/// and quarantines a row it cannot type (or that misses a required value)
/// with its reason. The load becomes the dataset's current one when its
/// manifest commits; each row traces to `(uri, sha256, row)`. The load is
/// reported as a run of the type's `upload` connection, as the cell's own
/// observations (SYNC-REPORT-1).
///
/// MANIFEST-03: a load is decided exactly as an observation load of the
/// same rows: `SyncSource("upload")` and the destination connection's own
/// grant (`SyncSource("upload.<type>")`), an admitted mapping onto the type
/// that the load binds its columns by, and the markings a write of those
/// rows would carry. A mapping or marking bulk ingest cannot enforce is
/// refused, never loaded unchecked.
///
/// # Errors
/// A denied caller (one opaque 403), an unknown upload or type (404), a
/// changed file (`bulk.digest_mismatch`, 422), a mapping or marking bulk
/// ingest cannot enforce (422), stale pins or a reused request key (409), or
/// an unreachable engine.
#[utoipa::path(post, path = "/v1/datasets:load", params(ScopeQuery), request_body = DatasetLoadRequest, responses((status = 200, description = "The load.", body = NornDatasetLoad), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 404, description = "The request was refused: not found.", body = Refusal), (status = 409, description = "The definitions changed while the dataset landed, or the request key names another request.", body = Refusal), (status = 422, description = "The file was refused.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
#[allow(
    clippy::too_many_lines,
    reason = "one load, in order: authorize, contract, land, commit, report"
)]
pub fn load_dataset<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    body: &str,
    uploads: &dyn Uploads,
    transport: &dyn Transport,
    now_ms: u64,
) -> Result<NornDatasetLoad, Refusal> {
    crate::definition_routes::authorize(
        host,
        scope,
        actor,
        Operation::SyncSource("upload".to_owned()),
    )?;
    let request: DatasetLoadRequest =
        serde_json::from_str(body).map_err(|e| Refusal::invalid(e.to_string()))?;
    // The type's upload connection, whichever path loads it: an `:define`d
    // type `upload.<Name>` reports where a cell load of it does.
    let named = request.object_type.strip_prefix("upload.");
    let connection_id = format!(
        "upload.{}",
        named.unwrap_or(&request.object_type).to_ascii_lowercase()
    );
    // MANIFEST-03: the destination's own grant, as a sync of it is decided.
    crate::definition_routes::authorize(
        host,
        scope,
        actor,
        Operation::SyncSource(connection_id.clone()),
    )?;
    // UPLOAD-RECORD-1: an upload this host instance never saw complete is
    // read from the record the cell kept at `:complete`.
    let record = match uploads.record(&request.upload_id) {
        Some(record) => record,
        None => crate::sources::kept_upload(host, &request.upload_id)
            .map_err(Refusal::host)?
            .map(|kept| UploadRecord {
                uri: kept.uri,
                sha256: kept.sha256,
                content_type: kept.content_type,
                file_name: kept.file_name,
            })
            .ok_or_else(dataset_not_found)?,
    };
    // S5: a record is data in the cell, not the host's word. Before anything
    // is signed or the engine is called, the upload id must be one this host
    // issued for this scope, sealed to the very URI the record names; a
    // record pointing anywhere else answers as no such upload.
    if !uploads.issued(&request.upload_id, &host.scope().key(), &record.uri) {
        return Err(dataset_not_found());
    }
    // MANIFEST-04: a request is fingerprinted by what it asks (the upload,
    // the type and the mapping it names), never by what the definitions
    // resolve it to now: a retry after a mapping edit keeps its first
    // receipt. A request already committed answers with that receipt.
    let keyed = request
        .request_key
        .as_deref()
        .map(|key| keyed_request(key, &request, &record))
        .transpose()?;
    if let Some(keyed) = &keyed
        && let Some(first) = committed_request(host, keyed)?
    {
        return Ok(replayed(
            &request.object_type,
            connection_id,
            &record,
            first,
        ));
    }
    let contract = bulk_contract(host, &request.object_type, request.mapping.as_deref())?;
    let landed = land_upload(
        host,
        &request.object_type,
        &record,
        &contract,
        uploads,
        transport,
        now_ms,
    )?;
    let (manifest, hash, receipt) =
        match commit_manifest(host, &request.object_type, &record, &landed, keyed.as_ref()) {
            Ok(committed) => committed,
            // A concurrent commit of the same key: its request decides.
            Err(conflict) if conflict.code == "dataset.request_conflict" => {
                let Some(first) = keyed
                    .as_ref()
                    .map(|keyed| committed_request(host, keyed))
                    .transpose()?
                    .flatten()
                else {
                    return Err(conflict);
                };
                return Ok(replayed(
                    &request.object_type,
                    connection_id,
                    &record,
                    first,
                ));
            }
            Err(refusal) => return Err(refusal),
        };
    let loaded = &landed.land.load;
    // Reported after the cell is released: the report commits through it.
    crate::sources::report_upload(
        host,
        &crate::sources::UploadRun {
            id: &connection_id,
            label: &record.file_name,
            uri: &record.uri,
            sha256: &record.sha256,
            mapping: &contract.mapping_id,
            actor: actor.unwrap_or_default(),
            started_ms: now_ms,
            ended_ms: now_ms.saturating_add(loaded.millis),
            // LAW-02: rows a rule holds back are not landed as trusted.
            counts: (
                manifest.counts.source,
                manifest.counts.admitted,
                manifest
                    .counts
                    .source
                    .saturating_sub(manifest.counts.admitted),
            ),
            reasons: loaded.reasons.clone(),
        },
    );
    Ok(NornDatasetLoad {
        object_type: request.object_type,
        connection_id,
        load: manifest.load.clone(),
        manifest: hash,
        receipt: receipt.hash,
        commit_seq: receipt.body.commit_seq,
        uri: record.uri,
        sha256: record.sha256,
        data: (&manifest.data).into(),
        held: (&manifest.held).into(),
        rows: manifest.counts.admitted,
        rejected: loaded.rejected,
        reasons: loaded.reasons.clone(),
        findings: rule_findings(&manifest.counts),
        held_by_rules: manifest.counts.held_by_rules,
        bytes: loaded.bytes,
        millis: loaded.millis,
    })
}

/// MANIFEST-03: what an observation load of the type would be decided by,
/// as bulk ingest enforces it: the admitted mapping onto the type, the
/// column binding it reads, and the table and pins the landing is typed
/// and checked by. MANIFEST-01: all of it is read from one definitions
/// revision, so a landing never pairs one revision's mapping with
/// another's pins.
struct BulkContract {
    /// The mapping's artifact id.
    mapping_id: String,
    /// The file column of each property read from a differently named field.
    binding: BTreeMap<String, String>,
    /// The type's table.
    table: TableSchema,
    /// The pins, the resolved mapping's (`<artifact id>@<sha256>`) among them.
    pins: ManifestPins,
    /// MANIFEST-LAWS-1: the type's laws and invariants, as the landing checks them.
    checks: Vec<RuleCheck>,
}

fn unsupported(code: &str, detail: impl Into<String>) -> Refusal {
    Refusal::new(
        http::StatusCode::UNPROCESSABLE_ENTITY,
        code,
        "the dataset was not loaded",
        detail.into(),
    )
}

/// The source field a mapped property's value reads, if it reads one
/// field as itself: `input.<f>`, or `timestamp(input.<f>)` (with its null
/// guard), the conversion the engine's typing of a timestamp column is.
fn plain_read(value: &str) -> Option<&str> {
    fn field(text: &str) -> Option<&str> {
        text.strip_prefix("input.")
            .filter(|f| !f.is_empty() && f.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
    }
    fn converted(text: &str) -> Option<&str> {
        text.strip_prefix("timestamp(")
            .and_then(|rest| rest.strip_suffix(')'))
            .and_then(field)
    }
    if let Some(read) = field(value) {
        return Some(read);
    }
    if let Some(read) = converted(value) {
        return Some(read);
    }
    let (test, rest) = value.split_once(" == null ? null : ")?;
    let read = field(test)?;
    (converted(rest)? == read).then_some(read)
}

/// MANIFEST-03: the admitted mapping onto `object_type` a bulk load binds
/// its columns by (the one `named`, or the only one), its binding, and the
/// write-side markings check: a load of a type whose rows a write would
/// mark (a declared property marking, or a marked source field) is refused,
/// as bulk ingest attaches no per-row markings.
///
/// MANIFEST-01: the definitions epoch and the cell are held from reading
/// the set to capturing the pins, so the mapping, the markings, the table
/// and the pins are one revision's; the commit then refuses any later one.
#[allow(
    clippy::too_many_lines,
    reason = "one contract, read top to bottom: the mapping, its reads, the markings, then the pins"
)]
fn bulk_contract<E: SqlEngine>(
    host: &DevHost<E>,
    object_type: &str,
    named: Option<&str>,
) -> Result<BulkContract, Refusal> {
    let _epoch = host.definition_read()?;
    let guard = host.cell()?;
    let store = guard.store();
    let set: Vec<serde_json::Value> = match store
        .read()
        .installed_definitions(None)
        .map_err(Refusal::host)?
    {
        Some(active) => serde_json::from_str(&active.canonical_set).map_err(Refusal::host)?,
        None => Vec::new(),
    };
    let kind = |artifact: &serde_json::Value| {
        artifact
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let id_of = |artifact: &serde_json::Value| {
        artifact
            .get("artifactId")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let entities: Vec<String> = set
        .iter()
        .filter(|artifact| {
            kind(artifact).as_deref() == Some("entity")
                && artifact
                    .pointer("/payload/objectType/name")
                    .and_then(serde_json::Value::as_str)
                    == Some(object_type)
        })
        .map(id_of)
        .collect();
    let maps_of = |artifact: &serde_json::Value| -> Vec<serde_json::Value> {
        artifact
            .pointer("/payload/maps")
            .and_then(serde_json::Value::as_array)
            .map_or_default(|maps| {
                maps.iter()
                    .filter(|map| {
                        map.pointer("/target/entity")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|entity| entities.iter().any(|e| e == entity))
                    })
                    .cloned()
                    .collect()
            })
    };
    let candidates: Vec<&serde_json::Value> = set
        .iter()
        .filter(|artifact| kind(artifact).as_deref() == Some("mapping"))
        .filter(|artifact| named.is_none_or(|named| id_of(artifact) == named))
        .filter(|artifact| !maps_of(artifact).is_empty())
        .collect();
    let mapping = match candidates.as_slice() {
        [one] => *one,
        [] => {
            return Err(unsupported(
                "bulk.unmapped",
                format!(
                    "no admitted mapping onto {object_type} binds the load; admit one, as an observation load needs"
                ),
            ));
        }
        _ => {
            return Err(Refusal::invalid(format!(
                "more than one admitted mapping maps onto {object_type}; name one as mapping"
            )));
        }
    };
    let maps = maps_of(mapping);
    let [map] = maps.as_slice() else {
        return Err(unsupported(
            "bulk.unsupported_mapping",
            "the mapping maps onto the type more than once; load it through observations",
        ));
    };
    // A map that filters, joins or computes beyond reading its fields is
    // not one bulk ingest can enforce.
    let plain = map.as_object().is_some_and(|fields| {
        fields.keys().all(|key| {
            matches!(
                key.as_str(),
                "id" | "source" | "target" | "subject" | "sourceRecord" | "properties"
            )
        })
    });
    if !plain {
        return Err(unsupported(
            "bulk.unsupported_mapping",
            "the mapping does more than read fields; load it through observations",
        ));
    }
    let table = store
        .analytics_table(object_type)
        .map_err(|_unknown| dataset_not_found())?;
    let mut reads = BTreeMap::new();
    for entry in map
        .get("properties")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let (Some(property), Some(value)) = (
            entry.get("property").and_then(serde_json::Value::as_str),
            entry.get("value").and_then(serde_json::Value::as_str),
        ) else {
            return Err(unsupported(
                "bulk.unsupported_mapping",
                "a mapped property is not a plain field read",
            ));
        };
        let field = plain_read(value).ok_or_else(|| {
            unsupported(
                "bulk.unsupported_mapping",
                format!("{property} is computed by the mapping; load it through observations"),
            )
        })?;
        reads.insert(property.to_owned(), field.to_owned());
    }
    let mut binding = BTreeMap::new();
    for column in &table.columns {
        let field = reads.get(&column.id).ok_or_else(|| {
            unsupported(
                "bulk.unsupported_mapping",
                format!("the mapping does not map {}", column.id),
            )
        })?;
        if *field != column.id {
            binding.insert(column.id.clone(), field.clone());
        }
    }
    // Write-side markings: a declared marking of a column, or a marked
    // source field the mapping reads, would mark every row a write lands.
    let declared = store
        .model()
        .effective_property_markings(object_type)
        .map_err(Refusal::host)?;
    if let Some((column, _)) = declared.iter().find(|(column, markings)| {
        !markings.is_empty() && table.columns.iter().any(|c| c.id == **column)
    }) {
        return Err(unsupported(
            "bulk.unsupported_marking",
            format!(
                "{column} is marked, and a dataset load attaches no markings; load it through observations"
            ),
        ));
    }
    let schema_id = mapping
        .pointer("/payload/source/schemaId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let read: Vec<&String> = reads.values().collect();
    let marked = set
        .iter()
        .filter(|artifact| id_of(artifact) == schema_id)
        .filter_map(|schema| {
            schema
                .pointer("/payload/fields")
                .and_then(serde_json::Value::as_array)
        })
        .flatten()
        .find(|field| {
            field
                .get("name")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|name| read.iter().any(|read| *read == name))
                && field
                    .get("markings")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|markings| !markings.is_empty())
        });
    if let Some(field) = marked {
        return Err(unsupported(
            "bulk.unsupported_marking",
            format!(
                "the source field {} is marked, and a dataset load attaches no markings; load it through observations",
                field
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
            ),
        ));
    }
    // MANIFEST-LAWS-1: every law and invariant of the type, checked
    // set-based; the checks are part of the landing's identity.
    let checks = store
        .dataset_checks(object_type, &table)
        .map_err(dataset_refusal)?;
    let mapping_id = id_of(mapping);
    let mapping_pin = dataset_mapping_pin(&mapping_id, mapping).map_err(Refusal::host)?;
    let pins = store
        .dataset_pins(object_type, &binding, &mapping_pin)
        .map_err(Refusal::host)?;
    Ok(BulkContract {
        mapping_id,
        binding,
        table,
        pins,
        checks,
    })
}

/// MANIFEST-04: a request key and the fingerprint of what it asks: the
/// upload (by its recorded identity), the type and the mapping it names
/// (`null` for the type's only one). The mapping it resolved to is the
/// manifest's own pin, not the request's.
fn keyed_request(
    key: &str,
    request: &DatasetLoadRequest,
    record: &UploadRecord,
) -> Result<DatasetRequest, Refusal> {
    let valid = !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'));
    if !valid {
        return Err(Refusal::invalid(
            "requestKey is 1 to 128 letters, digits, '-', '_', '.' or ':'",
        ));
    }
    let fingerprint = norn_ir::canonical::domain_hash_hex(
        b"norn.dataset-load.request.v1\0",
        &serde_json::json!({
            "objectType": request.object_type,
            "uploadId": request.upload_id,
            "uri": record.uri,
            "sha256": record.sha256,
            "mapping": request.mapping,
        }),
    )
    .map_err(Refusal::host)?;
    Ok(DatasetRequest {
        key: key.to_owned(),
        fingerprint,
    })
}

/// MANIFEST-04: the commit a request key already made, if it made one for
/// this request; the same key for another request is refused.
fn committed_request<E: SqlEngine>(
    host: &DevHost<E>,
    keyed: &DatasetRequest,
) -> Result<Option<(CommittedManifest, norn_cell::Receipt)>, Refusal> {
    let found = host
        .cell()?
        .store()
        .dataset_request(norn_cell::MAIN_WORLD, &keyed.key)
        .map_err(Refusal::host)?;
    match found {
        None => Ok(None),
        Some((committed, request, receipt)) if request.fingerprint == keyed.fingerprint => {
            Ok(Some((committed, receipt)))
        }
        Some(_) => Err(request_conflict()),
    }
}

fn request_conflict() -> Refusal {
    Refusal::new(
        http::StatusCode::CONFLICT,
        "dataset.request_conflict",
        "the dataset was not loaded",
        "the request key was used for another load request",
    )
}

/// The answer to a request already committed: its first manifest and receipt.
fn replayed(
    object_type: &str,
    connection_id: String,
    record: &UploadRecord,
    (committed, receipt): (CommittedManifest, norn_cell::Receipt),
) -> NornDatasetLoad {
    let manifest = committed.manifest;
    NornDatasetLoad {
        object_type: object_type.to_owned(),
        connection_id,
        load: manifest.load.clone(),
        manifest: committed.hash,
        receipt: receipt.hash,
        commit_seq: receipt.body.commit_seq,
        uri: record.uri.clone(),
        sha256: record.sha256.clone(),
        data: (&manifest.data).into(),
        held: (&manifest.held).into(),
        rows: manifest.counts.admitted,
        rejected: manifest.counts.held.values().sum(),
        reasons: manifest.counts.held.clone(),
        findings: rule_findings(&manifest.counts),
        held_by_rules: manifest.counts.held_by_rules,
        bytes: manifest.source.bytes,
        millis: 0,
    }
}

/// MANIFEST-LAWS-1: the findings of each law and invariant, by rule.
fn rule_findings(counts: &ManifestCounts) -> BTreeMap<String, NornRuleFindings> {
    counts
        .findings
        .iter()
        .map(|(rule, count)| {
            (
                rule.clone(),
                NornRuleFindings {
                    label: count.label.clone(),
                    rows: count.rows,
                    holds: count.holds,
                },
            )
        })
        .collect()
}

fn dataset_refusal(error: CellError) -> Refusal {
    if let CellError::DatasetRefused { code, detail } = &error {
        return Refusal::new(
            http::StatusCode::UNPROCESSABLE_ENTITY,
            code,
            "the dataset was not loaded",
            detail,
        );
    }
    Refusal::host(error)
}

/// The pin a dataset manifest names for its mapping: `<artifact id>@<sha256>`
/// of the mapping's Norn1 canonical bytes (#2882), so the key order or number
/// spelling of the stored artifact never changes it.
///
/// # Errors
/// The mapping has no Norn1 canonical form (for example a non-finite number).
pub fn dataset_mapping_pin(
    mapping_id: &str,
    mapping: &serde_json::Value,
) -> Result<String, norn_ir::canonical::CanonicalJsonError> {
    let canonical = norn_ir::canonical::canonical_json_of(mapping)?;
    Ok(format!("{mapping_id}@{}", hex_digest(&canonical)))
}

/// MANIFEST-CACHE-1: the content-addressed object key of a landed file:
/// `datasets/<scope>/<type>/<sha256>.parquet`. A file's object is named by
/// its bytes, so no landing overwrites another's.
fn object_key(scope_key: &str, object_type: &str, sha256: &str) -> String {
    format!("datasets/{scope_key}/{object_type}/{sha256}.parquet")
}

/// A landing whose files are stored: the request it was made by (with the
/// attempt it ran as) and the engine's answer.
struct Landing {
    request: LandRequest,
    land: LandResponse,
    uris: [String; 2],
}

/// Landing steps one load may take: the landing, its residue settles, then
/// storing its files. MANIFEST-LAWS-1 (S1): the bound every host shares
/// (the engine refuses a landing whose residue takes more pages).
const MAX_LAND_STEPS: u32 = norn_cell::analytics::MAX_ENGINE_STEPS;
/// Residue rows one landing answer carries at most.
const RESIDUE_PAGE: u32 = norn_cell::analytics::RESIDUE_PAGE_ROWS;

/// MANIFEST-LAND-1: type `record` by `object_type` on the engine, land it
/// as the data and held-set Parquet files under an attempt the engine
/// mints, and store them at their content-addressed objects.
///
/// MANIFEST-01: the landing's identity is the digest of its whole request
/// without the attempt: the file, the table, the binding and the pins it is
/// typed and checked by. An answer continues this landing only if it names
/// that identity; the attempt is then the one the answer ran as, and its
/// pins are carried to the commit unchanged.
#[allow(
    clippy::too_many_lines,
    reason = "one landing, step by step: begin, land, settle, store"
)]
fn land_upload<E: SqlEngine>(
    host: &DevHost<E>,
    object_type: &str,
    record: &UploadRecord,
    contract: &BulkContract,
    uploads: &dyn Uploads,
    transport: &dyn Transport,
    now_ms: u64,
) -> Result<Landing, Refusal> {
    // The steps run without the cell, so the definitions may change under
    // them; the commit decides by the contract's pins, carried here.
    let table = contract.table.clone();
    let pins = contract.pins.clone();
    let checks = contract.checks.clone();
    let format = if record.content_type.contains("parquet") || record.uri.ends_with(".parquet") {
        FileFormat::Parquet
    } else {
        FileFormat::Csv
    };
    let scope_key = host.scope().key();
    let mut request = LandRequest {
        load: LoadRequest {
            tenant: TenantId::of_scope(&scope_key),
            table,
            load: String::new(),
            file: FileSource {
                url: String::new(),
                uri: record.uri.clone(),
                sha256: record.sha256.clone(),
                format,
            },
            headers: contract.binding.clone(),
        },
        pins,
        landing: String::new(),
        attempt: String::new(),
        checks,
        residue_page: RESIDUE_PAGE,
    };
    let identity = EngineCall::new("land", &request)
        .map_err(engine_failure)?
        .digest;
    request.load.load = format!("l{identity}");
    request.landing.clone_from(&identity);
    let store_digest = hex_digest(format!("store\n{identity}").as_bytes());
    let settle_digest = hex_digest(format!("settle\n{identity}").as_bytes());
    let ours = |answer: &EngineAnswer| {
        [&identity, &settle_digest, &store_digest].contains(&&answer.digest)
    };
    let mut answer = transport.resumed().filter(ours);
    // OLAP-02: the engine mints the attempt (a landing names none); an
    // answer names the attempt it ran as, and the store takes exactly that.
    let unconfigured = || Refusal::host("the object store is not configured");
    let mut call = EngineCall {
        op: "land".to_owned(),
        digest: identity.clone(),
        body: String::new(),
        stream: None,
        credential: None,
    };
    for _ in 0..MAX_LAND_STEPS {
        let done = if let Some(done) = answer.take() {
            done
        } else {
            if call.op == "land" {
                let mut sent = request.clone();
                sent.load.file.url = uploads
                    .presigned_get(&record.uri, LOAD_URL_SECONDS, now_ms)
                    .ok_or_else(unconfigured)?;
                call.body = serde_json::to_string(&sent).map_err(Refusal::host)?;
            }
            transport
                .call(&call)
                .ok_or_else(pending)
                .map_err(engine_failure)?
        };
        if done.status != 200 {
            let refusal: EngineRefusal = decode(&done.body).map_err(engine_failure)?;
            return Err(Refusal::new(
                http::StatusCode::UNPROCESSABLE_ENTITY,
                &refusal.code,
                "the dataset was not loaded",
                &refusal.detail,
            ));
        }
        let land: LandResponse = decode(&done.body).map_err(engine_failure)?;
        if land.landing != identity {
            return Err(stale_landing());
        }
        request.attempt.clone_from(&land.attempt);
        if land.residue_total > 0 {
            // MANIFEST-LAWS-1: the residue rows are decided by the per-row
            // evaluator, for the rules the engine left them (LAW-04), then
            // settled on the engine.
            let findings = host
                .cell()?
                .store()
                .residue_findings(object_type, &request.load.table, &land.residue)
                .map_err(dataset_refusal)?;
            let through = land
                .residue
                .last()
                .map(|row| row.row)
                .ok_or_else(|| Refusal::host("the engine reported residue without rows"))?;
            let settle = SettleRequest {
                land: request.clone(),
                through,
                findings,
            };
            call = EngineCall {
                op: "settle".to_owned(),
                digest: settle_digest.clone(),
                body: serde_json::to_string(&settle).map_err(Refusal::host)?,
                stream: None,
                credential: None,
            };
            continue;
        }
        let (Some(data), Some(held)) = (&land.data, &land.held) else {
            return Err(Refusal::host(
                "the engine answered a landing without its files",
            ));
        };
        let keys = [
            object_key(&scope_key, object_type, &data.sha256),
            object_key(&scope_key, object_type, &held.sha256),
        ];
        let mut objects = Vec::new();
        for key in &keys {
            objects.push(
                uploads
                    .presigned_put(key, LOAD_URL_SECONDS, now_ms)
                    .ok_or_else(unconfigured)?,
            );
        }
        let [(data_put, data_uri), (held_put, held_uri)] =
            <[(String, String); 2]>::try_from(objects).map_err(|_two| unconfigured())?;
        let uris = [data_uri.clone(), held_uri.clone()];
        if land.stored.is_some() {
            return Ok(Landing {
                request,
                land,
                uris,
            });
        }
        // MANIFEST-CACHE-1: the files go to objects named by their digests.
        let store_request = StoreRequest {
            land: request.clone(),
            landed: land,
            data: StoredObject {
                uri: data_uri,
                url: data_put,
            },
            held: StoredObject {
                uri: held_uri,
                url: held_put,
            },
        };
        call = EngineCall {
            op: "store".to_owned(),
            digest: store_digest.clone(),
            body: serde_json::to_string(&store_request).map_err(Refusal::host)?,
            stream: None,
            credential: None,
        };
    }
    Err(Refusal::host("the landing did not settle"))
}

/// MANIFEST-01: an answer that is not this landing's own.
fn stale_landing() -> Refusal {
    Refusal::new(
        http::StatusCode::CONFLICT,
        "dataset.stale_landing",
        "the dataset was not loaded",
        "the engine answered for another landing; load the dataset again",
    )
}

/// MANIFEST-COMMIT-1: commit the landing's manifest as the type's current
/// dataset. Everything in it is the landing's own: the pins it was typed
/// and checked by (MANIFEST-01), its files' digests and the cache identity
/// made of them; nothing is recomputed, and pins that are no longer
/// current refuse (`dataset.stale_pins`).
fn commit_manifest<E: SqlEngine>(
    host: &DevHost<E>,
    object_type: &str,
    record: &UploadRecord,
    landing: &Landing,
    keyed: Option<&DatasetRequest>,
) -> Result<(DatasetManifest, String, norn_cell::Receipt), Refusal> {
    let land = &landing.land;
    let request = &landing.request;
    let table = &request.load.table;
    let (Some(data), Some(held)) = (&land.data, &land.held) else {
        return Err(stale_landing());
    };
    let cache = dataset_cache_id(table, &data.sha256, &held.sha256);
    if land.landing != request.landing
        || land.attempt != request.attempt
        || land.stored.as_deref() != Some(cache.as_str())
    {
        return Err(stale_landing());
    }
    let [data_uri, held_uri] = landing.uris.clone();
    let manifest = DatasetManifest {
        version: MANIFEST_VERSION.to_owned(),
        object_type: object_type.to_owned(),
        load: cache,
        source: ManifestSource {
            uri: record.uri.clone(),
            sha256: record.sha256.clone(),
            format: request.load.file.format,
            bytes: land.load.bytes,
        },
        binding: request.load.headers.clone(),
        table: table.clone(),
        pins: request.pins.clone(),
        data: ManifestFile {
            uri: data_uri,
            sha256: data.sha256.clone(),
            rows: data.rows,
            bytes: data.bytes,
        },
        held: ManifestFile {
            uri: held_uri,
            sha256: held.sha256.clone(),
            rows: held.rows,
            bytes: held.bytes,
        },
        // LAW-02: the data file holds the typed rows no rule holds back.
        counts: ManifestCounts {
            source: land.load.rows.saturating_add(land.load.rejected),
            admitted: data.rows,
            held: land.load.reasons.clone(),
            findings: land.findings.clone(),
            held_by_rules: land.held_by_rules,
        },
        valid_time: land.valid_time.clone(),
        markings: host
            .cell()?
            .store()
            .dataset_markings(object_type, table)
            .map_err(Refusal::host)?,
    };
    let (hash, receipt) = host
        .cell()?
        .commit_dataset_manifest(&manifest, keyed)
        .map_err(manifest_refusal)?;
    Ok((manifest, hash, receipt))
}

/// One file a dataset row is traced through, and the row's offset in it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornLineageFile {
    /// The object's durable URI.
    pub uri: String,
    /// Its SHA-256.
    pub sha256: String,
    /// The row's source offset (1-based, in source file order); the data
    /// file carries it as its `:row` column.
    pub row: u64,
}

/// One law or invariant a dataset row fails.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornRowFinding {
    /// The rule identity (canonical JSON of its reference).
    pub rule: String,
    /// The law (`law:<id>`) or invariant (`invariant:<id>`).
    pub label: String,
    /// Whether it holds the row back.
    pub holds: bool,
}

/// The outcome of `GET /v1/datasets/{type}/rows/{row}:lineage`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornDatasetLineage {
    /// The dataset's object type.
    pub object_type: String,
    /// The source row offset; dataset answers name rows by it.
    pub row: u64,
    /// The manifest that admitted the dataset.
    pub manifest: String,
    /// The commit that admitted it.
    pub commit_seq: u64,
    /// The source upload, at the row.
    pub source: NornLineageFile,
    /// The data file, at the row; absent when the row was not typed.
    pub data: Option<NornLineageFile>,
    /// Why the row was not typed (`bulk.*`), if it was not.
    pub refused: Option<String>,
    /// Every rule the row fails.
    pub findings: Vec<NornRowFinding>,
    /// Whether the row is held back (not typed, or failing a rule that holds).
    pub held: bool,
}

/// MANIFEST-LINEAGE-1: trace one dataset row, as a question answer or the
/// records grid names it, to the manifest that admitted it, the source
/// upload and the data file, each by content hash and row offset, with what
/// held it back. Held-back rows are traced too. Requires Population, Values
/// and Sources on the type; no value is disclosed.
///
/// # Errors
/// A denied gate (one opaque 403), no dataset or no such row (404), or an
/// unreachable engine.
#[utoipa::path(get, path = "/v1/datasets/{type}/rows/{row}:lineage", params(("type" = String, Path, description = "The dataset's object type."), ("row" = u64, Path, description = "The source row offset."), ScopeQuery), responses((status = 200, description = "The row's lineage.", body = NornDatasetLineage), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 404, description = "The request was refused: not found.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn dataset_lineage<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    (object_type, row): (&str, &str),
    access: &dyn ObjectAccess,
    transport: &dyn Transport,
) -> Result<NornDatasetLineage, Refusal> {
    use norn_cell::analytics::{LineageRequest, LineageResponse};
    uniform_sources_gate(host, scope, actor, object_type, access)?;
    let row: u64 = row
        .parse()
        .ok()
        .filter(|row| *row > 0)
        .ok_or_else(crate::object_routes::not_found)?;
    let guard = host.cell()?;
    let store = guard.store();
    if !crate::object_routes::inherited_type_permitted(
        host,
        &store.read(),
        access,
        actor,
        object_type,
    )? {
        return Err(crate::authz::read_denied());
    }
    let current = store
        .dataset_manifest(norn_cell::MAIN_WORLD, object_type)
        .map_err(Refusal::host)?
        .ok_or_else(crate::object_routes::not_found)?;
    let manifest = &current.manifest;
    if row > manifest.counts.source {
        return Err(crate::object_routes::not_found());
    }
    let tenant = TenantId::of_scope(&host.scope().key());
    let call = EngineCall::new(
        "lineage",
        &LineageRequest {
            tenant: tenant.clone(),
            table: object_type.to_owned(),
            load: manifest.load.clone(),
            row,
        },
    )
    .map_err(engine_failure)?;
    let answer = exchange(store, transport, &tenant, None, &call).map_err(engine_failure)?;
    if answer.status != 200 {
        return Err(engine_failure(refused(&answer.body)));
    }
    let found: LineageResponse = decode(&answer.body).map_err(engine_failure)?;
    let file = |file: &ManifestFile| NornLineageFile {
        uri: file.uri.clone(),
        sha256: file.sha256.clone(),
        row,
    };
    let held = !found.admitted || found.findings.iter().any(|finding| finding.holds);
    Ok(NornDatasetLineage {
        object_type: object_type.to_owned(),
        row,
        manifest: current.hash.clone(),
        commit_seq: current.commit_seq,
        source: NornLineageFile {
            uri: manifest.source.uri.clone(),
            sha256: manifest.source.sha256.clone(),
            row,
        },
        data: found.admitted.then(|| file(&manifest.data)),
        refused: found.refused,
        findings: found
            .findings
            .into_iter()
            .map(|finding| NornRowFinding {
                rule: finding.rule,
                label: finding.label,
                holds: finding.holds,
            })
            .collect(),
        held,
    })
}

/// MANIFEST-CURRENT-1: the current dataset manifest of `object_type`, if it is one.
///
/// # Errors
/// A store failure.
pub fn current_manifest<E: SqlEngine>(
    host: &DevHost<E>,
    object_type: &str,
) -> Result<Option<CommittedManifest>, Refusal> {
    host.cell()?
        .store()
        .dataset_manifest(norn_cell::MAIN_WORLD, object_type)
        .map_err(Refusal::host)
}

fn manifest_refusal(error: CellError) -> Refusal {
    if let CellError::DatasetRefused { code, detail } = &error {
        return Refusal::new(
            http::StatusCode::CONFLICT,
            code,
            "the dataset manifest was not committed",
            detail,
        );
    }
    if matches!(error, CellError::IdempotencyConflict(_)) {
        return request_conflict();
    }
    Refusal::host(error)
}

fn dataset_not_found() -> Refusal {
    Refusal::new(
        http::StatusCode::NOT_FOUND,
        "dataset.not_found",
        "no such upload or type",
        "load a completed upload into an admitted object type",
    )
}

/// Whether `object_type`'s records are a loaded dataset's rows, which live
/// only in the tenant's engine.
///
/// # Errors
/// A store failure.
pub fn serves_records<E: SqlEngine>(host: &DevHost<E>, object_type: &str) -> Result<bool, Refusal> {
    let guard = host.cell()?;
    let has_type = guard.store().model().has_type(object_type);
    // MANIFEST-MARK-1: a dataset's rows live only in the engine; its marked
    // columns are projected on every read (`dataset_marks`).
    Ok(has_type
        && guard
            .store()
            .dataset_manifest(norn_cell::MAIN_WORLD, object_type)
            .map_err(Refusal::host)?
            .is_some())
}

/// HOST-READ-3 over a loaded dataset (D102): the grid query of
/// `GET /v1/objects/{type}` answered by the tenant's engine, with the native
/// grid's grammar, order and visibility: every clause holds (a withheld row
/// matches none), absent values sort last either way, then identity. The
/// dataset is immutable per load, so a cursor is an offset bound to the load,
/// the query, the scope and the caller, and a sort or filter reads every row.
///
/// # Errors
/// A denied gate (one opaque 403), an invalid query or cursor (400), a
/// comparison the engine cannot evaluate (422), a reload since the cursor
/// (409 `object.snapshot_moved`), or an unreachable engine.
pub fn page_objects<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    params: &crate::object_query::ObjectQueryParams,
    access: &dyn ObjectAccess,
    transport: &dyn Transport,
) -> Result<crate::privacy::DisclosedObjectQueryPage, Refusal> {
    use crate::object_query::{self, Cursor};
    use crate::objects::{NornAppliedQuery, NornQueryTotal};
    use norn_cell::analytics::{PageRequest, PageResponse};
    let values = uniform_gate(host, scope, actor, object_type, access)?;
    let guard = host.cell()?;
    let store = guard.store();
    let properties = store
        .model()
        .effective_property_types(object_type)
        .map_err(|_unknown| crate::object_routes::not_found())?;
    let query = object_query::parse(params, &properties)?;
    let ((), source, snapshot, _start_version) = decided_source(host, store, object_type, |r| {
        if !crate::object_routes::inherited_type_permitted(host, r, access, actor, object_type)? {
            return Err(crate::authz::read_denied());
        }
        Ok(())
    })?;
    let quarantined = store
        .dataset_manifest(norn_cell::MAIN_WORLD, object_type)
        .map_err(Refusal::host)?
        .map_or(0, |dataset| dataset.manifest.held.rows);
    let digest = norn_cell::compute::lineage::keyed_lineage_handle(
        object_query::CURSOR_KEY,
        &format!("{}\n{snapshot}", query.digest(object_type)),
    );
    let bound = [
        digest,
        Cursor::scope_digest(&host.scope().key()),
        Cursor::actor_digest(actor.unwrap_or_default()),
    ];
    let offset = match query.after.as_deref() {
        None => 0,
        Some(text) => Cursor::decode(text)
            .filter(|cursor| [&cursor.q, &cursor.s, &cursor.a] == [&bound[0], &bound[1], &bound[2]])
            .and_then(|cursor| cursor.p.parse::<u64>().ok())
            .ok_or_else(object_query::cursor_invalid)?,
    };
    // A caller without Values reads every row withheld: a withheld row
    // matches no clause and has no sort value, so only identity orders it.
    let (filters, sort) = if values {
        page_order(&query)?
    } else {
        (Vec::new(), Vec::new())
    };
    let marks = dataset_marks(host, store, object_type)?;
    marks.refuse_ordering(&filters, &sort)?;
    let page = if !values && !query.filter.is_empty() {
        PageResponse {
            total: 0,
            rows: Vec::new(),
        }
    } else {
        let request = PageRequest {
            tenant: TenantId::of_scope(&host.scope().key()),
            source,
            filters,
            sort,
            ids: Vec::new(),
            offset,
            limit: u32::try_from(query.limit).unwrap_or(u32::MAX),
            model_pin: Some(store.model().model_hash().to_owned()),
        };
        engine_page(store, transport, &request, query.after.is_some())?
    };
    let returned = u64::try_from(page.rows.len()).unwrap_or(u64::MAX);
    let reached = offset.saturating_add(returned);
    let [q, s, a] = bound;
    let next = (returned > 0 && reached < page.total).then(|| {
        Cursor {
            v: 2,
            q,
            s,
            a,
            c: 0,
            r: None,
            p: reached.to_string(),
        }
        .encode()
    });
    let scope_key = host.scope().key();
    let records = page
        .rows
        .into_iter()
        .map(|row| queried(object_type, &scope_key, row, values, &marks))
        .collect::<Result<Vec<_>, Refusal>>()?;
    Ok(crate::privacy::disclosure::project_object_query_page(
        object_type.to_owned(),
        records,
        quarantined,
        NornAppliedQuery {
            sort: query.sort_document(),
            filter: query.filter_document(),
        },
        next,
        Some(NornQueryTotal {
            count: page.total,
            approximate: false,
        }),
    ))
}

/// A parsed grid query's clauses and keys as the engine takes them.
fn page_order(
    query: &crate::object_query::ObjectQuery,
) -> Result<
    (
        Vec<norn_cell::analytics::PageClause>,
        Vec<norn_cell::analytics::PageKey>,
    ),
    Refusal,
> {
    Ok((
        query
            .filter
            .iter()
            .map(page_clause)
            .collect::<Result<Vec<_>, _>>()?,
        query
            .sort
            .iter()
            .map(|key| norn_cell::analytics::PageKey {
                column: key.property.clone(),
                descending: key.descending,
            })
            .collect(),
    ))
}

/// One records page from the engine. A cursor whose dataset was loaded
/// again since reads as `object.snapshot_moved`.
fn engine_page<E: SqlEngine>(
    store: &CellStore<E>,
    transport: &dyn Transport,
    request: &norn_cell::analytics::PageRequest,
    continued: bool,
) -> Result<norn_cell::analytics::PageResponse, Refusal> {
    let call = EngineCall::new("page", request).map_err(engine_failure)?;
    let answer = exchange(
        store,
        transport,
        &request.tenant,
        mirror_world(&request.source),
        &call,
    )
    .map_err(engine_failure)?;
    if answer.status != 200 {
        let error = refused(&answer.body);
        if continued
            && matches!(error, CellError::ComputeRefused(code) if code == "core.compute.stale_input")
        {
            return Err(crate::object_routes::snapshot_moved());
        }
        return Err(engine_failure(error));
    }
    decode(&answer.body).map_err(engine_failure)
}

/// One dataset row as the grid shows it: withheld (no values, no version)
/// for a caller without Values.
/// MANIFEST-MARK-1: how a dataset's marked columns are projected for a reader.
pub(crate) struct DatasetMarks {
    catalog: crate::privacy::MarkingCatalog,
    columns: BTreeMap<String, Vec<String>>,
    key: Option<crate::privacy::PseudonymKey>,
}

impl DatasetMarks {
    /// A filter or sort over a marked column would order or select rows by
    /// its stored values, outside any projection: it refuses.
    fn refuse_ordering(
        &self,
        filters: &[norn_cell::analytics::PageClause],
        sort: &[norn_cell::analytics::PageKey],
    ) -> Result<(), Refusal> {
        match filters
            .iter()
            .map(|clause| clause.column.as_str())
            .chain(sort.iter().map(|key| key.column.as_str()))
            .find(|column| self.columns.contains_key(*column))
        {
            Some(column) => Err(marked_column(column)),
            None => Ok(()),
        }
    }
}

/// The marks of the current dataset of `object_type`: the monotone union of
/// its manifest's marked columns and the type's currently declared property
/// markings, under the cell's marking catalog.
fn dataset_marks<E: SqlEngine>(
    host: &DevHost<E>,
    store: &CellStore<E>,
    object_type: &str,
) -> Result<DatasetMarks, Refusal> {
    let reader = store.read();
    let columns = match reader
        .dataset_manifest(norn_cell::MAIN_WORLD, object_type)
        .map_err(Refusal::host)?
    {
        Some(current) => reader
            .effective_dataset_markings(&current.manifest)
            .map_err(Refusal::host)?,
        None => reader
            .model()
            .effective_property_markings(object_type)
            .map_err(Refusal::host)?
            .into_iter()
            .filter(|(_, markings)| !markings.is_empty())
            .collect(),
    };
    Ok(DatasetMarks {
        catalog: host.marking_catalog(&reader)?,
        columns,
        key: host.pseudonym_key().cloned(),
    })
}

/// MANIFEST-MARK-1: a marked column on a path that would read its stored
/// values outside a projection (a filter, a sort, a profile, an export or a
/// question) refuses.
fn marked_column(column: &str) -> Refusal {
    Refusal::new(
        http::StatusCode::FORBIDDEN,
        "privacy.marked_column",
        "the column is marked",
        format!("{column} is marked; read it through the records grid, where it is masked"),
    )
}

fn queried(
    object_type: &str,
    scope_key: &str,
    row: norn_cell::analytics::PageRow,
    values: bool,
    marks: &DatasetMarks,
) -> Result<crate::privacy::DisclosedQueriedObject, Refusal> {
    crate::privacy::disclosure::project_dataset_queried_object(
        object_type,
        scope_key,
        row,
        values,
        &marks.catalog,
        &marks.columns,
        marks.key.as_ref(),
    )
}

/// HOST-READ-3 over a loaded dataset: one row by identity, as
/// `GET /v1/objects/{type}/{id}` shows it, from the tenant's engine.
///
/// # Errors
/// A denied gate (one opaque 403), an absent row (404, as an absent object),
/// or an unreachable engine.
pub fn record_object<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    (object_type, id): (&str, &str),
    access: &dyn ObjectAccess,
    transport: &dyn Transport,
) -> Result<crate::privacy::DisclosedQueriedObject, Refusal> {
    use norn_cell::analytics::{PageRequest, PageResponse};
    let values = uniform_gate(host, scope, actor, object_type, access)?;
    let guard = host.cell()?;
    let store = guard.store();
    let ((), source, _snapshot, _start_version) = decided_source(host, store, object_type, |r| {
        if !crate::object_routes::inherited_run_permitted(host, r, access, actor, object_type, id)?
        {
            return Err(crate::object_routes::not_found());
        }
        Ok(())
    })?;
    let tenant = TenantId::of_scope(&host.scope().key());
    let call = EngineCall::new(
        "page",
        &PageRequest {
            tenant: tenant.clone(),
            source: source.clone(),
            filters: Vec::new(),
            sort: Vec::new(),
            ids: vec![id.to_owned()],
            offset: 0,
            limit: 1,
            model_pin: Some(store.model().model_hash().to_owned()),
        },
    )
    .map_err(engine_failure)?;
    let answer = exchange(store, transport, &tenant, mirror_world(&source), &call)
        .map_err(engine_failure)?;
    if answer.status != 200 {
        return Err(engine_failure(refused(&answer.body)));
    }
    let page: PageResponse = decode(&answer.body).map_err(engine_failure)?;
    let row = page
        .rows
        .into_iter()
        .next()
        .ok_or_else(crate::object_routes::not_found)?;
    let marks = dataset_marks(host, store, object_type)?;
    queried(object_type, &host.scope().key(), row, values, &marks)
}

/// One parsed grid clause as the engine evaluates it: the same operator,
/// operands typed as the column compares (a date as its UTC midnight's key).
fn page_clause(
    clause: &crate::object_query::Clause,
) -> Result<norn_cell::analytics::PageClause, Refusal> {
    use crate::object_query::{Op, Operand, Scalar};
    use norn_cell::analytics::{PageClause, PageOp, PageOperand};
    let unsupported = || Refusal::from_compute(CellError::ComputeRefused(UNSUPPORTED_ENGINE));
    let operand = |scalar: &Scalar| -> Result<PageOperand, Refusal> {
        Ok(match scalar {
            Scalar::Text(text) => PageOperand::Text(text.clone()),
            Scalar::Number(number) => PageOperand::Number(number.canonical()),
            Scalar::Bool(flag) => PageOperand::Bool(*flag),
            Scalar::Date(days) => PageOperand::Instant {
                secs: days.checked_mul(86_400).ok_or_else(unsupported)?,
                nanos: 0,
            },
            Scalar::Instant(nanos) => PageOperand::Instant {
                secs: i64::try_from(nanos.div_euclid(1_000_000_000))
                    .map_err(|_overflow| unsupported())?,
                nanos: u32::try_from(nanos.rem_euclid(1_000_000_000))
                    .map_err(|_overflow| unsupported())?,
            },
            Scalar::Span(_) => return Err(unsupported()),
        })
    };
    let operands = match &clause.operand {
        Operand::None => Vec::new(),
        Operand::One(one) => vec![operand(one)?],
        Operand::Many(many) => many.iter().map(operand).collect::<Result<_, _>>()?,
        Operand::Range(low, high) => vec![operand(low)?, operand(high)?],
    };
    Ok(PageClause {
        column: clause.property.clone(),
        op: match clause.op {
            Op::Eq => PageOp::Eq,
            Op::Ne => PageOp::Ne,
            Op::In => PageOp::In,
            Op::Contains => PageOp::Contains,
            Op::Prefix => PageOp::Prefix,
            Op::Lt => PageOp::Lt,
            Op::Lte => PageOp::Lte,
            Op::Gt => PageOp::Gt,
            Op::Gte => PageOp::Gte,
            Op::Between => PageOp::Between,
            Op::Empty => PageOp::Empty,
            Op::Present => PageOp::Present,
        },
        operands,
    })
}

/// A cell version: its head and foreign-write revision.
type CellVersion = (u64, Option<(u64, u64)>);

/// S3 (#1547): bracket `decide` and `analytics_source` at one cell version (retries 3x).
fn decided_source<E: SqlEngine, T>(
    host: &DevHost<E>,
    store: &CellStore<E>,
    object_type: &str,
    decide: impl Fn(&norn_cell::StoreReader<'_, E>) -> Result<T, Refusal>,
) -> Result<(T, norn_cell::analytics::Source, String, CellVersion), Refusal> {
    for _attempt in 0..3 {
        let reader = store.read();
        let start = crate::object_routes::version_of(&reader)?;
        let decision = decide(&reader)?;
        let (source, snapshot) = store
            .analytics_source(norn_cell::MAIN_WORLD, &host.scope().key(), object_type)
            .map_err(engine_failure)?;
        if crate::object_routes::version_of(&reader)? == start {
            return Ok((decision, source, snapshot, start));
        }
    }
    Err(crate::object_routes::snapshot_moved())
}

fn mirror_unlabeled<E: SqlEngine>(r: &norn_cell::StoreReader<'_, E>, object_type: &str) -> bool {
    crate::privacy::disclosure::mirror_unlabeled(r, object_type)
}

/// How `GET /v1/objects/{type}:profile` handles `object_type` under PRIVACY-1
/// and MANIFEST-MARK-1.
enum ProfilePlan {
    /// Unmarked mirror or unmarked loaded dataset: profile on the engine.
    Engine,
    /// Marked cell-stored type: profile natively over projected values.
    Native,
    /// Loaded dataset with at least one effective marked column: refuse before
    /// touching the engine.
    RefusedColumn(String),
}

fn decide_profile<E: SqlEngine>(
    host: &DevHost<E>,
    reader: &norn_cell::StoreReader<'_, E>,
    access: &dyn ObjectAccess,
    actor: Option<&str>,
    object_type: &str,
) -> Result<ProfilePlan, Refusal> {
    if !crate::object_routes::inherited_type_permitted(host, reader, access, actor, object_type)? {
        return Err(crate::authz::read_denied());
    }
    if let Some(current) = reader
        .dataset_manifest(norn_cell::MAIN_WORLD, object_type)
        .map_err(Refusal::host)?
    {
        let markings = reader
            .effective_dataset_markings(&current.manifest)
            .map_err(Refusal::host)?;
        if let Some((column, _)) = markings.into_iter().next() {
            return Ok(ProfilePlan::RefusedColumn(column));
        }
        return Ok(ProfilePlan::Engine);
    }
    if host.marking_catalog(reader)?.is_empty() || mirror_unlabeled(reader, object_type) {
        Ok(ProfilePlan::Engine)
    } else {
        Ok(ProfilePlan::Native)
    }
}

fn profile_exchange<E: SqlEngine>(
    store: &CellStore<E>,
    transport: &dyn Transport,
    tenant: &TenantId,
    source: &Source,
    call: &EngineCall,
    resumed: Option<EngineAnswer>,
) -> Result<norn_cell::analytics::ProfileResponse, Refusal> {
    use crate::object_routes::snapshot_moved;
    if matches!(&resumed, Some(a) if a.op == call.op && a.digest != call.digest) {
        return Err(snapshot_moved());
    }
    let world = mirror_world(source);
    let answer =
        exchange_from(store, transport, tenant, world, call, resumed).map_err(engine_failure)?;
    if answer.status != 200 {
        let err = refused(&answer.body);
        if matches!(err, CellError::ComputeRefused("core.compute.stale_input")) {
            return Err(snapshot_moved());
        }
        return Err(engine_failure(err));
    }
    decode(&answer.body).map_err(engine_failure)
}

/// HOST-READ-5 on the engine (D102/D136): authorized column profile.
///
/// # Errors
/// Denied (403), marked column (403), unknown type (404), stale (409), or engine error.
pub fn profile_objects<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    access: &dyn ObjectAccess,
    transport: &dyn Transport,
) -> Result<crate::object_profile::NornObjectProfile, Refusal> {
    use crate::object_routes::{not_found, snapshot_moved, version_of};
    use norn_cell::analytics::ProfileRequest;
    let resumed = transport.resumed();
    let resumed_profile = resumed.as_ref().is_some_and(|a| a.op == "profile");
    let native = || {
        if resumed_profile {
            return Err(snapshot_moved());
        }
        crate::object_profile::get_object_profile(host, scope, actor, object_type, access)
    };
    let native_only = {
        let guard = host.cell()?;
        let r = guard.store().read();
        r.dataset_manifest(norn_cell::MAIN_WORLD, object_type)
            .map_err(Refusal::host)?
            .is_none()
            && !host.marking_catalog(&r)?.is_empty()
            && !mirror_unlabeled(&r, object_type)
    };
    if native_only {
        return native();
    }
    let values = uniform_gate(host, scope, actor, object_type, access)?;
    let guard = host.cell()?;
    let store = guard.store();
    let (plan, source, _snapshot, start_version) = decided_source(host, store, object_type, |r| {
        decide_profile(host, r, access, actor, object_type)
    })?;
    match plan {
        ProfilePlan::Native => {
            drop(guard);
            return native();
        }
        ProfilePlan::RefusedColumn(column) => return Err(marked_column(&column)),
        ProfilePlan::Engine => {}
    }
    let declared = store
        .model()
        .effective_property_types(object_type)
        .map_err(|_unknown| not_found())?;
    let model_pin = store.model().model_hash().to_owned();
    let table = store.analytics_table(object_type).map_err(engine_failure)?;
    let tenant = TenantId::of_scope(&host.scope().key());
    let call = EngineCall::new(
        "profile",
        &ProfileRequest {
            tenant: tenant.clone(),
            source: source.clone(),
            columns: table.columns.iter().map(|c| c.id.clone()).collect(),
            model_pin: model_pin.clone(),
            cell_revision: format!("{start_version:?}"),
        },
    )
    .map_err(engine_failure)?;
    let profile = profile_exchange(store, transport, &tenant, &source, &call, resumed)?;
    let schema_pin = matches!(source, Source::Mirror { .. }).then_some(table.pin.as_str());
    if store.model().model_hash() != model_pin
        || version_of(&store.read())? != start_version
        || profile
            .provenance
            .verify(
                transport.capabilities().engine,
                &tenant,
                &source,
                &model_pin,
                schema_pin,
            )
            .is_err()
    {
        return Err(snapshot_moved());
    }
    let rows = if values { profile.rows } else { 0 };
    let properties = declared
        .iter()
        .map(|(property, declared_type)| {
            let column = profile
                .columns
                .iter()
                .find(|c| &c.column == property)
                .filter(|_| values);
            property_profile(property, declared_type.as_ref(), column, rows)
        })
        .collect::<Result<_, _>>()?;
    Ok(crate::object_profile::NornObjectProfile {
        object_type: object_type.to_owned(),
        rows,
        withheld_rows: if values { 0 } else { profile.rows },
        quarantined_rows: profile.quarantined,
        approximate: false,
        scan_limit: profile.rows,
        engine: profile.provenance.engine.as_str().to_owned(),
        properties,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use norn_cell::analytics::{PageRow, Value};
    use norn_ir::{MarkingId, MarkingIr, MarkingSeverity, MaskPolicy, RuntimeValue};

    use super::{DatasetMarks, queried};
    use crate::privacy::{NornMaskMode, PseudonymKey};
    use crate::scope::CellScope;

    fn marks(mask: MaskPolicy, key: Option<PseudonymKey>) -> DatasetMarks {
        let marking = MarkingIr {
            id: MarkingId("pii.name".into()),
            label: "Name".into(),
            severity: MarkingSeverity::High,
            category: "pii".into(),
            mask,
        };
        DatasetMarks {
            catalog: Arc::new(BTreeMap::from([("pii.name".to_owned(), marking)])),
            columns: BTreeMap::from([("customer".to_owned(), vec!["pii.name".to_owned()])]),
            key,
        }
    }

    fn row() -> PageRow {
        PageRow {
            id: "1".into(),
            version: 1,
            values: BTreeMap::from([
                ("customer".to_owned(), Value::Text("Ann Lee".into())),
                ("amount".to_owned(), Value::Number("12.5".into())),
            ]),
        }
    }

    /// MANIFEST-MARK-1: a marked dataset column reads as its mask says (an
    /// analyst sees a pseudonym); an unmarked one reads as stored.
    #[test]
    fn a_marked_dataset_column_reads_as_its_mask() {
        let scope = CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        };
        let key = PseudonymKey::derive(&[7_u8; 32], &scope).expect("key");
        let pseudonym = key.pseudonym("customer", &RuntimeValue::String("Ann Lee".into()));
        let read = queried(
            "bench.Line",
            "org_demo/dev",
            row(),
            true,
            &marks(
                MaskPolicy::Pseudonym {
                    subject: "customer".into(),
                },
                Some(key),
            ),
        )
        .expect("read");
        let values = read.values.as_ref().expect("values");
        assert_eq!(values["customer"], RuntimeValue::String(pseudonym));
        assert_eq!(values["amount"].canonical_json().expect("json"), b"12.5");
        assert_eq!(read.masked["customer"].mode, NornMaskMode::Pseudonym);
        assert!(!read.masked.contains_key("amount"));
        // A refused mask withholds the column.
        let refused = queried(
            "bench.Line",
            "org_demo/dev",
            row(),
            true,
            &marks(MaskPolicy::Refuse {}, None),
        )
        .expect("read");
        assert!(
            !refused
                .values
                .as_ref()
                .expect("values")
                .contains_key("customer")
        );
        assert_eq!(refused.withheld_properties, vec!["customer".to_owned()]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[allow(
        clippy::expect_used,
        reason = "linked-target analytics fallback unit tests"
    )]
    mod linked_target_fallback_tests {
        use std::collections::{BTreeMap, BTreeSet};
        use std::sync::atomic::{AtomicUsize, Ordering};

        use norn_cell::analytics::{
            AnalyticalEngineId, BucketTotals, EngineCapabilities, EvaluateRequest,
            EvaluateResponse, FrontierResponse, Grain, GroupKey, MemberRow, MembershipDigest,
            ReadSnapshot, SnapshotProvenance, Source,
        };
        use norn_cell::compute::{Engine, Freshness, QueryContext, RowVisibilityRole};
        use norn_cell::engine::NativeEngine;
        use norn_cell::{CellStore, MAIN_WORLD, Model, ObjectRecord, SqliteCell};
        use norn_checker::EffectiveCatalog;
        use norn_checker::entity_scopes::ScopedView;
        use norn_checker::metric::compute::{QuestionPlan, admit};
        use norn_ir::{
            ArtifactEnvelope, Decimal, MetricDefinition, ObjectTypeDef, QuestionIR, RuntimeValue,
        };
        use norn_kernel::authz::{
            self, ActorKind, Binding, ResourceInput, ScopeKey, UnboundProfile, VerifiedPrincipal,
        };
        use norn_kernel::cell_host::JsonObject;
        use norn_kernel::flow_turn::StepOutcome;
        use norn_kernel::{
            CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite, LinkKey,
            LinkMutation, LinkWrite, LogicalTime,
        };

        use super::super::{EngineAnswer, EngineCall, EngineQuestions, Transport};
        use crate::authz::{AccessRequest, Authorizer, ReadCapability, ReadRequest, read_denied};
        use crate::flow_question::{StepDisclosure, build_answered_output};
        use crate::host::{ActionCell, DevHost};
        use crate::question_routes::{
            AdHocQuestions, QuestionRuntime, QuestionSnapshot, admit_declared, answer_plan_inner,
        };
        use crate::refusal::Refusal;
        use crate::scope::CellScope;

        type TestCell = SqliteCell<RuntimeValue, JsonObject, JsonObject, NativeEngine>;

        struct StubAdHoc(EffectiveCatalog);

        impl QuestionRuntime<NativeEngine> for StubAdHoc {
            fn plan(&self, _: &str) -> Result<QuestionPlan, Refusal> {
                Err(Refusal::host("unused"))
            }
            fn snapshot(
                &self,
                _: &CellStore<NativeEngine>,
                _: &QuestionPlan,
                actor: &str,
            ) -> Result<QuestionSnapshot, Refusal> {
                Ok(QuestionSnapshot {
                    context: QueryContext {
                        world: MAIN_WORLD.to_owned(),
                        scope: "org_demo/dev".to_owned(),
                        population_pin: format!("linked-authz:{actor}"),
                        authorization_epoch: 1,
                        mapping_pin: "test:1".to_owned(),
                        now_ms: 10_000,
                        source_cursors: BTreeMap::new(),
                        watermarks: BTreeMap::new(),
                    },
                    cutoff: None,
                })
            }
            fn access(
                &self,
                scope: &CellScope,
                actor: &str,
                question: &str,
                capability: ReadCapability,
                row: Option<&ObjectRecord>,
            ) -> Result<authz::AccessRequest, Refusal> {
                let (object_type, id) = row.map_or_else(
                    || ("demo.Entry".to_owned(), question.to_owned()),
                    |rec| (rec.object_type.clone(), rec.id.clone()),
                );
                let scope_key = ScopeKey {
                    org: scope.org_id.clone(),
                    environment: Some(scope.environment_id.clone()),
                    tenant: None,
                    workspace: None,
                    business_unit: None,
                };
                let capability_name = match capability {
                    ReadCapability::Population => "norn.read.population",
                    ReadCapability::Values => "norn.read.values",
                    ReadCapability::Sources => "norn.read.sources",
                };
                Ok(authz::AccessRequest::new(
                    &VerifiedPrincipal::new(
                        actor.to_owned(),
                        ActorKind::User,
                        None,
                        vec!["member".to_owned()],
                        BTreeMap::new(),
                    ),
                    Some(scope_key.clone()),
                    capability_name,
                    "norn.read",
                    ResourceInput {
                        object_type,
                        id,
                        scope: scope_key,
                        attributes: BTreeMap::new(),
                    },
                    BTreeMap::new(),
                    Binding::Unbound(UnboundProfile::HostedAction),
                ))
            }
            fn collection_access(
                &self,
                scope: &CellScope,
                actor: &str,
                capability: ReadCapability,
                object_type: &str,
            ) -> Result<authz::AccessRequest, Refusal> {
                let scope_key = ScopeKey {
                    org: scope.org_id.clone(),
                    environment: Some(scope.environment_id.clone()),
                    tenant: None,
                    workspace: None,
                    business_unit: None,
                };
                let capability_name = match capability {
                    ReadCapability::Population => "norn.read.population",
                    ReadCapability::Values => "norn.read.values",
                    ReadCapability::Sources => "norn.read.sources",
                };
                Ok(authz::AccessRequest::new(
                    &VerifiedPrincipal::new(
                        actor.to_owned(),
                        ActorKind::User,
                        None,
                        vec!["member".to_owned()],
                        BTreeMap::new(),
                    ),
                    Some(scope_key.clone()),
                    capability_name,
                    "norn.read",
                    ResourceInput {
                        object_type: object_type.to_owned(),
                        id: object_type.to_owned(),
                        scope: scope_key,
                        attributes: BTreeMap::new(),
                    },
                    BTreeMap::new(),
                    Binding::Unbound(UnboundProfile::HostedAction),
                ))
            }
            fn min_disclosed_bucket(&self) -> usize {
                1
            }
            fn handle_key(&self) -> &[u8] {
                &[7_u8; 32]
            }
        }

        impl AdHocQuestions<NativeEngine> for StubAdHoc {
            fn definitions(&self) -> &[MetricDefinition] {
                &[]
            }
            fn catalog(&self) -> &EffectiveCatalog {
                &self.0
            }
            fn max_rows(&self) -> u32 {
                100
            }
            fn max_buckets(&self) -> usize {
                100
            }
            fn admit(
                &self,
                question: &QuestionIR,
                max_rows: u32,
            ) -> Result<QuestionPlan, Vec<norn_checker::Diagnostic>> {
                admit_declared::<NativeEngine>(self, question, max_rows)
            }
            fn unit_partition(&self, _metric: &str) -> Vec<String> {
                Vec::new()
            }
        }

        /// Row-conditional policy on `demo.Event`: unconditional on `demo.Entry`,
        /// allows `demo.Event` collection, `ALL_MEMBERS`, and `"e-ok"`, but denies
        /// `"e-sec"` via a row-level predicate (so `read_unconditional` is `false`
        /// for `demo.Event`).
        struct RowConditionalEventAuthz;

        impl Authorizer for RowConditionalEventAuthz {
            fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
                Ok(())
            }
            fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
                let res = request.access.resource();
                if res.object_type == "demo.Event" && res.id == "e-sec" {
                    return Err(read_denied());
                }
                Ok(())
            }
            fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
                request.access.resource().object_type == "demo.Entry"
            }
        }

        struct InlineLinkedTransport {
            evaluate_calls: AtomicUsize,
            schema_pin: String,
        }

        impl InlineLinkedTransport {
            fn evaluate_body(&self, req: EvaluateRequest) -> Option<String> {
                let Source::Mirror {
                    world,
                    table,
                    frontier,
                    scope,
                    ..
                } = req.source
                else {
                    return None;
                };
                let bucket = |day, total: &str, id: &str, coeff| {
                    let members = vec![MemberRow {
                        id: id.to_owned(),
                        version: 1,
                        amounts: vec![Some(coeff)],
                    }];
                    let digest = MembershipDigest::of(&members);
                    BucketTotals {
                        group: GroupKey::Period {
                            grain: Grain::Day,
                            day,
                        },
                        totals: vec![total.to_owned()],
                        magnitude: vec![total.to_owned()],
                        nulls: vec![0],
                        count: 1,
                        digest,
                        members: Some(members),
                    }
                };
                let resp = EvaluateResponse {
                    population: 2,
                    excluded: Vec::new(),
                    buckets: vec![
                        bucket(20_670, "10000000", "x-ok", 10_000_000),
                        bucket(20_671, "25000000", "x-sec", 25_000_000),
                    ],
                    unlinked: 0,
                    provenance: SnapshotProvenance {
                        engine: AnalyticalEngineId::DuckDb,
                        tenant: req.tenant,
                        snapshot: ReadSnapshot::Mirror {
                            world,
                            table,
                            frontier,
                            scope,
                            model_pin: req.model_pin,
                            schema_pin: self.schema_pin.clone(),
                        },
                        freshness: Freshness::Exact,
                    },
                };
                serde_json::to_string(&resp).ok()
            }
        }

        impl Transport for InlineLinkedTransport {
            fn capabilities(&self) -> EngineCapabilities {
                EngineCapabilities::of(AnalyticalEngineId::DuckDb)
            }
            fn resumed(&self) -> Option<EngineAnswer> {
                None
            }
            fn call(&self, call: &EngineCall) -> Option<EngineAnswer> {
                let body = match call.op.as_str() {
                    "frontier" => serde_json::to_string(&FrontierResponse { frontier: 1 }).ok()?,
                    "evaluate" => {
                        self.evaluate_calls.fetch_add(1, Ordering::SeqCst);
                        let req: EvaluateRequest = serde_json::from_str(&call.body).ok()?;
                        self.evaluate_body(req)?
                    }
                    _ => return None,
                };
                Some(EngineAnswer {
                    op: call.op.clone(),
                    digest: call.digest.clone(),
                    status: 200,
                    body,
                })
            }
        }

        fn linked_types() -> [ObjectTypeDef; 2] {
            [
                serde_json::from_value(serde_json::json!({
                    "name": "demo.Event",
                    "properties": [
                        {"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}}
                    ]
                }))
                .expect("event def"),
                serde_json::from_value(serde_json::json!({
                    "name": "demo.Entry",
                    "properties": [
                        {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}}
                    ],
                    "links": [
                        {"id": "event", "target": "demo.Event", "cardinality": {"to": "one", "from": "many"}}
                    ]
                }))
                .expect("entry def"),
            ]
        }

        fn linked_metric_and_question() -> (MetricDefinition, QuestionIR) {
            let time_dim: norn_ir::metric::DimensionPath = serde_json::from_value(
                serde_json::json!({"links": ["event"], "property": "occurred_at"}),
            )
            .expect("time dim");
            let metric: MetricDefinition = serde_json::from_value(serde_json::json!({
                "name": "entry_amount",
                "label": "Entry amount",
                "type": "simple",
                "type_params": {
                    "expr": "amount",
                    "metric_aggregation_params": {
                        "semantic_model": "demo.Entry",
                        "agg": "sum",
                        "agg_time_dimension": norn_checker::metric::field_name(&time_dim)
                    }
                },
                "x-norn": {
                    "irVersion": "0.1",
                    "timeDimension": {"links": ["event"], "property": "occurred_at"},
                    "additivity": {"kind": "additive"},
                    "owner": "demo",
                    "certified": false
                }
            }))
            .expect("metric");
            let question: QuestionIR = serde_json::from_value(serde_json::json!({
                "irVersion": "0.1",
                "name": "q.linked_entries",
                "objectSet": "demo.Entry",
                "aggregate": [{"metric": "entry_amount"}],
                "groupBy": [{"path": {"links": ["event"], "property": "occurred_at"}, "grain": "day"}],
                "window": {"start": "2026-08-01T00:00:00Z", "end": "2026-08-10T00:00:00Z"},
                "freshness": {"kind": "live", "maxAgeMs": 60000}
            }))
            .expect("question");
            (metric, question)
        }

        fn catalog_of(defs: &[ObjectTypeDef]) -> EffectiveCatalog {
            let envelopes: Vec<ArtifactEnvelope> = defs
                .iter()
                .map(|def| {
                    serde_json::from_value(serde_json::json!({
                        "irVersion": "0.1",
                        "artifactId": format!("{}.entity", def.name.as_str()),
                        "kind": "entity",
                        "namespace": "demo",
                        "name": def.name.as_str(),
                        "version": "0.1.0",
                        "lifecycle": "active",
                        "scope": {},
                        "dependencies": [],
                        "provenance": {"source": "system"},
                        "payload": {"entityVersion": "2.0", "objectType": def}
                    }))
                    .expect("artifact")
                })
                .collect();
            ScopedView::uniform(&envelopes, &BTreeSet::new()).into_catalog()
        }

        fn linked_plan_fixture_bounded(
            max_items: u32,
        ) -> ([ObjectTypeDef; 2], EffectiveCatalog, QuestionPlan) {
            let defs = linked_types();
            let catalog = catalog_of(&defs);
            let (metric, question) = linked_metric_and_question();
            let plan = admit(&[metric], &question, &catalog, max_items).expect("plan");
            (defs, catalog, plan)
        }

        fn linked_plan_fixture() -> ([ObjectTypeDef; 2], EffectiveCatalog, QuestionPlan) {
            linked_plan_fixture_bounded(100)
        }

        fn linked_fixture() -> (TestCell, EffectiveCatalog, QuestionPlan) {
            let (defs, catalog, plan) = linked_plan_fixture();
            let model = Model::from_definitions(&defs, &[]).expect("model");
            let store = CellStore::open_in_memory(model).expect("store");
            let mut cell = TestCell::new(
                store,
                "org_demo/dev".to_owned(),
                |cmd: &norn_kernel::Command<JsonObject>| cmd.payload.clone(),
            )
            .expect("cell");
            seed_linked_rows(&mut cell);
            (cell, catalog, plan)
        }

        fn seed_ok_only_linked_row(cell: &mut ActionCell<NativeEngine>) {
            cell.advance_to(LogicalTime::from_millis(1_000));
            cell.commit(CellCommit {
                writes: vec![
                    FactWrite {
                        key: FactKey::new("demo.Event", "e-ok"),
                        expected: FactVersion(0),
                        mutation: FactMutation::Put {
                            values: BTreeMap::from([(
                                "occurred_at".to_owned(),
                                RuntimeValue::from("2026-08-05T12:00:00Z"),
                            )]),
                        },
                    },
                    FactWrite {
                        key: FactKey::new("demo.Entry", "x-ok"),
                        expected: FactVersion(0),
                        mutation: FactMutation::Put {
                            values: BTreeMap::from([(
                                "amount".to_owned(),
                                RuntimeValue::Number("10".parse::<Decimal>().expect("dec")),
                            )]),
                        },
                    },
                ],
                links: vec![LinkWrite {
                    key: LinkKey::new(
                        FactKey::new("demo.Entry", "x-ok"),
                        "event",
                        FactKey::new("demo.Event", "e-ok"),
                    ),
                    expected: FactVersion(0),
                    mutation: LinkMutation::Add {
                        values: BTreeMap::new(),
                    },
                }],
                ..CellCommit::empty()
            })
            .expect("seed ok-only commit");
        }

        fn seed_linked_rows(cell: &mut TestCell) {
            let put = |ty: &str, id: &str, values| FactWrite {
                key: FactKey::new(ty, id),
                expected: FactVersion(0),
                mutation: FactMutation::Put { values },
            };
            let add_link = |src: &str, target: &str| LinkWrite {
                key: LinkKey::new(
                    FactKey::new("demo.Entry", src),
                    "event",
                    FactKey::new("demo.Event", target),
                ),
                expected: FactVersion(0),
                mutation: LinkMutation::Add {
                    values: BTreeMap::new(),
                },
            };
            cell.advance_to(LogicalTime::from_millis(1_000));
            cell.commit(CellCommit {
                writes: vec![
                    put(
                        "demo.Event",
                        "e-ok",
                        BTreeMap::from([(
                            "occurred_at".to_owned(),
                            RuntimeValue::from("2026-08-05T12:00:00Z"),
                        )]),
                    ),
                    put(
                        "demo.Event",
                        "e-sec",
                        BTreeMap::from([(
                            "occurred_at".to_owned(),
                            RuntimeValue::from("2026-08-06T12:00:00Z"),
                        )]),
                    ),
                    put(
                        "demo.Entry",
                        "x-ok",
                        BTreeMap::from([(
                            "amount".to_owned(),
                            RuntimeValue::Number("10".parse::<Decimal>().expect("dec")),
                        )]),
                    ),
                    put(
                        "demo.Entry",
                        "x-sec",
                        BTreeMap::from([(
                            "amount".to_owned(),
                            RuntimeValue::Number("25".parse::<Decimal>().expect("dec")),
                        )]),
                    ),
                ],
                links: vec![add_link("x-ok", "e-ok"), add_link("x-sec", "e-sec")],
                ..CellCommit::empty()
            })
            .expect("seed commit");
        }

        #[test]
        fn polymorphic_linked_target_is_refused_at_admission() {
            let [event_def, entry_def] = linked_types();
            let secret_def: ObjectTypeDef = serde_json::from_value(serde_json::json!({
                "name": "demo.SecretEvent",
                "extends": "demo.Event",
                "properties": []
            }))
            .expect("secret event def");
            let catalog = catalog_of(&[event_def, secret_def, entry_def]);
            let (metric, question) = linked_metric_and_question();
            let findings = admit(&[metric], &question, &catalog, 100)
                .expect_err("polymorphic base+subtype linked target must refuse admission");
            assert!(
                findings
                    .iter()
                    .any(|diag| diag.code.as_str() == "core.compute.unsupported_engine"),
                "expected core.compute.unsupported_engine, got {findings:?}"
            );
        }

        #[test]
        fn linked_target_analytics_falls_back_to_exact_on_denied_type_or_row() {
            let (cell, catalog, plan) = linked_fixture();
            let scope = CellScope {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
            };
            let schema_pin = cell
                .store()
                .analytics_table("demo.Entry")
                .expect("table")
                .pin;
            let inner = StubAdHoc(catalog);
            let context = QueryContext {
                world: MAIN_WORLD.to_owned(),
                scope: scope.key(),
                population_pin: "linked-authz".to_owned(),
                authorization_epoch: 1,
                mapping_pin: "test:1".to_owned(),
                now_ms: 10_000,
                source_cursors: BTreeMap::new(),
                watermarks: BTreeMap::new(),
            };

            // 1. Whole-type linked target `demo.Event` denied.
            let type_transport = InlineLinkedTransport {
                evaluate_calls: AtomicUsize::new(0),
                schema_pin: schema_pin.clone(),
            };
            let on_engine = EngineQuestions::new(&inner, &type_transport, &scope);
            let mut type_gate = |row: &ObjectRecord, role: RowVisibilityRole| {
                let is_linked = match role {
                    RowVisibilityRole::Grain | RowVisibilityRole::GrainProbe => false,
                    RowVisibilityRole::LinkedTarget | RowVisibilityRole::LinkedTargetProbe => true,
                };
                Ok(!(is_linked && row.object_type == "demo.Event"))
            };
            let type_res = on_engine
                .evaluate(cell.store(), &plan, context.clone(), &mut type_gate)
                .expect("linked-target whole-type denial falls back to exact evaluation");
            assert_eq!(type_res.engine, Engine::Cell);
            assert_eq!(type_transport.evaluate_calls.load(Ordering::SeqCst), 0);
            assert_eq!(type_res.rows, std::collections::BTreeMap::new());
            assert_eq!(type_res.unlinked, 2);

            // 2. ALL_MEMBERS granted on `demo.Event`, but row-level predicate denies `e-sec`.
            let row_transport = InlineLinkedTransport {
                evaluate_calls: AtomicUsize::new(0),
                schema_pin,
            };
            let on_engine_row = EngineQuestions::new(&inner, &row_transport, &scope);
            let mut row_gate = |row: &ObjectRecord, role: RowVisibilityRole| {
                Ok(!(role == RowVisibilityRole::LinkedTarget && row.id == "e-sec"))
            };
            let row_res = on_engine_row
                .evaluate(cell.store(), &plan, context, &mut row_gate)
                .expect("row-level target denial falls back to exact evaluation");
            assert_eq!(row_res.engine, Engine::Cell);
            assert_eq!(row_transport.evaluate_calls.load(Ordering::SeqCst), 1);
            assert_eq!(row_res.rows.len(), 1);
            assert_eq!(row_res.unlinked, 1);
            assert!(
                row_res
                    .rows
                    .values()
                    .all(|r| r.members.contains_key("x-ok"))
            );
        }

        struct CompactLinkedTransport {
            evaluate_calls: AtomicUsize,
            schema_pin: String,
        }

        impl CompactLinkedTransport {
            fn compact_bucket(day: i64, total: &str, id: &str, coeff: i64) -> BucketTotals {
                let members = vec![MemberRow {
                    id: id.to_owned(),
                    version: 1,
                    amounts: vec![Some(coeff)],
                }];
                BucketTotals {
                    group: GroupKey::Period {
                        grain: Grain::Day,
                        day,
                    },
                    totals: vec![total.to_owned()],
                    magnitude: vec![total.to_owned()],
                    nulls: vec![0],
                    count: 1,
                    digest: MembershipDigest::of(&members),
                    members: None,
                }
            }
        }

        impl Transport for CompactLinkedTransport {
            fn capabilities(&self) -> EngineCapabilities {
                EngineCapabilities::of(AnalyticalEngineId::DuckDb)
            }
            fn resumed(&self) -> Option<EngineAnswer> {
                None
            }
            fn call(&self, call: &EngineCall) -> Option<EngineAnswer> {
                let body = match call.op.as_str() {
                    "frontier" => serde_json::to_string(&FrontierResponse { frontier: 1 }).ok()?,
                    "evaluate" => {
                        self.evaluate_calls.fetch_add(1, Ordering::SeqCst);
                        let req: EvaluateRequest = serde_json::from_str(&call.body).ok()?;
                        let Source::Mirror {
                            world,
                            table,
                            frontier,
                            scope,
                            ..
                        } = req.source
                        else {
                            return None;
                        };
                        let resp = EvaluateResponse {
                            population: 2,
                            excluded: Vec::new(),
                            buckets: vec![
                                Self::compact_bucket(20_670, "10000000", "x-ok", 10_000_000),
                                Self::compact_bucket(20_671, "25000000", "x-sec", 25_000_000),
                            ],
                            unlinked: 0,
                            provenance: SnapshotProvenance {
                                engine: AnalyticalEngineId::DuckDb,
                                tenant: req.tenant,
                                snapshot: ReadSnapshot::Mirror {
                                    world,
                                    table,
                                    frontier,
                                    scope,
                                    model_pin: req.model_pin,
                                    schema_pin: self.schema_pin.clone(),
                                },
                                freshness: Freshness::Exact,
                            },
                        };
                        serde_json::to_string(&resp).ok()?
                    }
                    _ => return None,
                };
                Some(EngineAnswer {
                    op: call.op.clone(),
                    digest: call.digest.clone(),
                    status: 200,
                    body,
                })
            }
        }

        struct UnconditionalAllowAllAuthz {
            checked: std::sync::Arc<std::sync::Mutex<BTreeSet<(String, String)>>>,
        }

        impl Authorizer for UnconditionalAllowAllAuthz {
            fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
                Ok(())
            }
            fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
                let res = request.access.resource();
                if let Ok(mut guard) = self.checked.lock() {
                    guard.insert((res.object_type.clone(), res.id.clone()));
                }
                Ok(())
            }
            fn read_unconditional(&self, _request: &ReadRequest<'_>) -> bool {
                true
            }
        }

        fn seeded_host<A: Authorizer + 'static>(
            defs: &[ObjectTypeDef],
            scope: &CellScope,
            authz: A,
        ) -> DevHost<NativeEngine> {
            let store =
                CellStore::open_in_memory(Model::from_definitions(defs, &[]).expect("model"))
                    .expect("store");
            let mut cell = TestCell::new(
                store,
                scope.key(),
                |cmd: &norn_kernel::Command<JsonObject>| cmd.payload.clone(),
            )
            .expect("cell");
            seed_linked_rows(&mut cell);
            DevHost::from_store(cell.into_store(), scope.clone(), |cmd| cmd.payload.clone())
                .expect("host")
                .with_authorizer(authz)
        }

        #[test]
        fn ordinary_linked_time_query_above_exact_bound_answers_compactly_via_sidecar() {
            let (defs, catalog, plan) = linked_plan_fixture_bounded(1);
            let scope = CellScope {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
            };
            let checked = std::sync::Arc::new(std::sync::Mutex::new(BTreeSet::new()));
            let host = seeded_host(
                &defs,
                &scope,
                UnconditionalAllowAllAuthz {
                    checked: std::sync::Arc::clone(&checked),
                },
            );
            let schema_pin = host
                .cell()
                .expect("cell")
                .store()
                .analytics_table("demo.Entry")
                .expect("table")
                .pin;
            let inner = StubAdHoc(catalog);
            let transport = CompactLinkedTransport {
                evaluate_calls: AtomicUsize::new(0),
                schema_pin,
            };
            let on_engine = EngineQuestions::new(&inner, &transport, &scope);
            let eval = answer_plan_inner(
                &host,
                &on_engine,
                "viewer@demo",
                "q.linked_entries",
                &plan,
                &[7_u8; 32],
                None,
                false,
            )
            .expect("unconditional linked-time query above exact bound must succeed via sidecar");
            assert_eq!(transport.evaluate_calls.load(Ordering::SeqCst), 1);
            let live = eval.disclosed.live().expect("live result");
            assert_eq!(live.engine, Engine::Duckdb);
            assert_eq!(live.rows.len(), 2);
            let aug5 = live
                .rows
                .get("\"2026-08-05\"")
                .expect("2026-08-05 compact bucket");
            assert_eq!(aug5.bucket, RuntimeValue::from("2026-08-05"));
            assert_eq!(aug5.totals, vec!["10".parse::<Decimal>().expect("10")]);
            assert_eq!(aug5.member_count, Some(1));
            assert_eq!(aug5.members, std::collections::BTreeMap::new());
            assert!(aug5.membership_digest.is_some());
            let aug6 = live
                .rows
                .get("\"2026-08-06\"")
                .expect("2026-08-06 compact bucket");
            assert_eq!(aug6.bucket, RuntimeValue::from("2026-08-06"));
            assert_eq!(aug6.totals, vec!["25".parse::<Decimal>().expect("25")]);
            assert_eq!(aug6.member_count, Some(1));
            assert_eq!(aug6.members, std::collections::BTreeMap::new());
            assert!(aug6.membership_digest.is_some());
            {
                let recorded = checked.lock().expect("checked lock");
                assert!(
                    recorded.contains(&("demo.Event".to_owned(), "demo.Event".to_owned())),
                    "linked target collection grant must be checked: {recorded:?}"
                );
                assert!(
                    recorded.contains(&(
                        "demo.Event".to_owned(),
                        norn_cell::compute::ALL_MEMBERS.to_owned()
                    )),
                    "linked target ALL_MEMBERS must be checked: {recorded:?}"
                );
            }
            // Confirm the exact engine alone rejects this query above its bound.
            let exact_err = answer_plan_inner(
                &host,
                &inner,
                "viewer@demo",
                "q.linked_entries",
                &plan,
                &[7_u8; 32],
                None,
                false,
            )
            .err()
            .expect("exact engine must refuse above max_items");
            assert_eq!(exact_err.code, "core.compute.bound_exceeded");
        }

        #[test]
        fn row_conditional_linked_target_never_bypasses_verification_via_compact_sidecar() {
            let scope = CellScope {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
            };
            // Above exact scan bound: row-conditional policy on `demo.Event` (even with
            // unconditional `demo.Entry` and `ALL_MEMBERS` allowed by `read()`) must NOT
            // dispatch compact sidecar evaluation and must fail closed (`bound_exceeded`).
            let (defs_hi, catalog_hi, plan_hi) = linked_plan_fixture_bounded(1);
            let host_hi = seeded_host(&defs_hi, &scope, RowConditionalEventAuthz);
            let schema_pin_hi = host_hi
                .cell()
                .expect("cell")
                .store()
                .analytics_table("demo.Entry")
                .expect("table")
                .pin;
            let inner_hi = StubAdHoc(catalog_hi);
            let transport_hi = CompactLinkedTransport {
                evaluate_calls: AtomicUsize::new(0),
                schema_pin: schema_pin_hi,
            };
            let on_engine_hi = EngineQuestions::new(&inner_hi, &transport_hi, &scope);
            let refusal = answer_plan_inner(
                &host_hi,
                &on_engine_hi,
                "viewer@demo",
                "q.linked_entries",
                &plan_hi,
                &[7_u8; 32],
                None,
                false,
            )
            .err()
            .expect("row-conditional linked target must not return compact sidecar answer");
            assert_eq!(transport_hi.evaluate_calls.load(Ordering::SeqCst), 0);
            assert_eq!(refusal.code, "core.compute.bound_exceeded");

            // Within exact scan bound: falls back to exact cell engine and hides `e-sec`.
            let (defs_lo, catalog_lo, plan_lo) = linked_plan_fixture_bounded(100);
            let host_lo = seeded_host(&defs_lo, &scope, RowConditionalEventAuthz);
            let schema_pin_lo = host_lo
                .cell()
                .expect("cell")
                .store()
                .analytics_table("demo.Entry")
                .expect("table")
                .pin;
            let inner_lo = StubAdHoc(catalog_lo);
            let transport_lo = CompactLinkedTransport {
                evaluate_calls: AtomicUsize::new(0),
                schema_pin: schema_pin_lo,
            };
            let on_engine_lo = EngineQuestions::new(&inner_lo, &transport_lo, &scope);
            let eval = answer_plan_inner(
                &host_lo,
                &on_engine_lo,
                "viewer@demo",
                "q.linked_entries",
                &plan_lo,
                &[7_u8; 32],
                None,
                false,
            )
            .expect("within-bound row-conditional query falls back to exact cell verification");
            assert_eq!(transport_lo.evaluate_calls.load(Ordering::SeqCst), 0);
            let live = eval.disclosed.live().expect("live result");
            assert_eq!(live.engine, Engine::Cell);
            assert_eq!(live.rows.len(), 1);
            assert_eq!(live.unlinked, 1);
            assert!(live.rows.values().all(|r| r.members.contains_key("x-ok")));
        }

        #[test]
        fn row_conditional_linked_target_with_allowed_rows_answers_cleanly_via_exact_engine() {
            let (defs, catalog, plan) = linked_plan_fixture();
            let scope = CellScope {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
            };
            let store =
                CellStore::open_in_memory(Model::from_definitions(&defs, &[]).expect("model"))
                    .expect("store");
            let host = DevHost::from_store(store, scope.clone(), |cmd| cmd.payload.clone())
                .expect("host")
                .with_authorizer(RowConditionalEventAuthz);
            {
                let mut cell = host.cell().expect("cell");
                seed_ok_only_linked_row(&mut cell);
            }
            let schema_pin = host
                .cell()
                .expect("cell")
                .store()
                .analytics_table("demo.Entry")
                .expect("table")
                .pin;
            let inner = StubAdHoc(catalog);
            for for_step in [false, true] {
                let transport = InlineLinkedTransport {
                    evaluate_calls: AtomicUsize::new(0),
                    schema_pin: schema_pin.clone(),
                };
                let on_engine = EngineQuestions::new(&inner, &transport, &scope);
                let eval = answer_plan_inner(
                    &host,
                    &on_engine,
                    "viewer@demo",
                    "q.linked_entries",
                    &plan,
                    &[7_u8; 32],
                    None,
                    for_step,
                )
                .expect("linked-time evaluation succeeds via exact engine");
                assert_eq!(transport.evaluate_calls.load(Ordering::SeqCst), 0);
                assert!(
                    eval.all_values_authorized,
                    "non-unconditional linked probe must not poison linked_denied (for_step={for_step})"
                );
                assert_eq!(eval.evidence.disclosure, StepDisclosure::Clear);
                let live = eval.disclosed.live().expect("live result");
                assert_eq!(live.engine, Engine::Cell);
                assert_eq!(live.rows.len(), 1);
                assert_eq!(live.unlinked, 0);
                assert!(live.rows.values().all(|r| r.members.contains_key("x-ok")));
                let outcome =
                    build_answered_output("q.linked_entries", live).expect("answered output");
                assert!(
                    matches!(
                        &outcome,
                        StepOutcome::Output(out)
                            if out.get("status").and_then(RuntimeValue::as_str) == Some("Answered")
                    ),
                    "expected Answered outcome, got {outcome:?}"
                );
            }
        }

        struct RunSplitAuthz;

        impl Authorizer for RunSplitAuthz {
            fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
                Ok(())
            }
            fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
                if request.access.resource().object_type == "canon.SourceB" {
                    return Err(read_denied());
                }
                Ok(())
            }
            fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
                self.read(request).is_ok()
            }
        }

        struct RunSplitRuntime {
            grain: &'static str,
            catalog: EffectiveCatalog,
            cutoff: Option<norn_cell::KnowledgeCutoff>,
            min_disclosed: usize,
        }

        impl QuestionRuntime<NativeEngine> for RunSplitRuntime {
            fn plan(&self, _: &str) -> Result<QuestionPlan, Refusal> {
                Err(Refusal::host("unused"))
            }
            fn snapshot(
                &self,
                _: &CellStore<NativeEngine>,
                _: &QuestionPlan,
                actor: &str,
            ) -> Result<QuestionSnapshot, Refusal> {
                let now_ms = self
                    .cutoff
                    .map_or(10_000, |point| point.recorded_at.as_millis());
                Ok(QuestionSnapshot {
                    context: QueryContext {
                        world: MAIN_WORLD.to_owned(),
                        scope: "org_demo/dev".to_owned(),
                        population_pin: format!("run-split:{actor}"),
                        authorization_epoch: 1,
                        mapping_pin: "test:1".to_owned(),
                        now_ms,
                        source_cursors: BTreeMap::new(),
                        watermarks: BTreeMap::new(),
                    },
                    cutoff: self.cutoff,
                })
            }
            fn access(
                &self,
                scope: &CellScope,
                actor: &str,
                question: &str,
                capability: ReadCapability,
                row: Option<&ObjectRecord>,
            ) -> Result<authz::AccessRequest, Refusal> {
                let (object_type, id, attributes) = row.map_or_else(
                    || (self.grain.to_owned(), question.to_owned(), BTreeMap::new()),
                    |rec| {
                        let attrs = rec
                            .values
                            .iter()
                            .filter_map(|(k, v)| {
                                v.as_str()
                                    .map(|s| (k.clone(), authz::AttrValue::String(s.to_owned())))
                            })
                            .collect();
                        (rec.object_type.clone(), rec.id.clone(), attrs)
                    },
                );
                let scope_key = ScopeKey {
                    org: scope.org_id.clone(),
                    environment: Some(scope.environment_id.clone()),
                    tenant: None,
                    workspace: None,
                    business_unit: None,
                };
                let capability_name = match capability {
                    ReadCapability::Population => "norn.read.population",
                    ReadCapability::Values => "norn.read.values",
                    ReadCapability::Sources => "norn.read.sources",
                };
                Ok(authz::AccessRequest::new(
                    &VerifiedPrincipal::new(
                        actor.to_owned(),
                        ActorKind::User,
                        None,
                        vec!["member".to_owned()],
                        BTreeMap::new(),
                    ),
                    Some(scope_key.clone()),
                    capability_name,
                    "norn.read",
                    ResourceInput {
                        object_type,
                        id,
                        scope: scope_key,
                        attributes,
                    },
                    BTreeMap::new(),
                    Binding::Unbound(UnboundProfile::HostedAction),
                ))
            }
            fn collection_access(
                &self,
                scope: &CellScope,
                actor: &str,
                capability: ReadCapability,
                object_type: &str,
            ) -> Result<authz::AccessRequest, Refusal> {
                StubAdHoc(self.catalog.clone()).collection_access(
                    scope,
                    actor,
                    capability,
                    object_type,
                )
            }
            fn min_disclosed_bucket(&self) -> usize {
                self.min_disclosed
            }
            fn handle_key(&self) -> &[u8] {
                &[7_u8; 32]
            }
        }

        impl AdHocQuestions<NativeEngine> for RunSplitRuntime {
            fn definitions(&self) -> &[MetricDefinition] {
                &[]
            }
            fn catalog(&self) -> &EffectiveCatalog {
                &self.catalog
            }
            fn max_rows(&self) -> u32 {
                100
            }
            fn max_buckets(&self) -> usize {
                100
            }
            fn admit(
                &self,
                question: &QuestionIR,
                max_rows: u32,
            ) -> Result<QuestionPlan, Vec<norn_checker::Diagnostic>> {
                admit_declared::<NativeEngine>(self, question, max_rows)
            }
            fn unit_partition(&self, _metric: &str) -> Vec<String> {
                Vec::new()
            }
        }

        fn run_split_fixture(
            max_items: u32,
        ) -> ([ObjectTypeDef; 3], EffectiveCatalog, QuestionPlan) {
            let run_def: ObjectTypeDef = serde_json::from_value(serde_json::json!({
                "name": "ops.SampleRun",
                "properties": [
                    {"id": "status", "type": {"kind": "text"}},
                    {"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                    {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}}
                ]
            }))
            .expect("run def");
            let source_def = |name: &str| -> ObjectTypeDef {
                serde_json::from_value(serde_json::json!({
                    "name": name,
                    "properties": [
                        {"id": "label", "type": {"kind": "text"}}
                    ]
                }))
                .expect("source def")
            };
            let defs = [
                run_def,
                source_def("canon.SourceA"),
                source_def("canon.SourceB"),
            ];
            let catalog = catalog_of(&defs);
            let metric: MetricDefinition = serde_json::from_value(serde_json::json!({
                "name": "run_amount",
                "label": "Run amount",
                "type": "simple",
                "type_params": {
                    "expr": "amount",
                    "metric_aggregation_params": {
                        "semantic_model": "ops.SampleRun",
                        "agg": "sum",
                        "agg_time_dimension": "occurred_at"
                    }
                },
                "x-norn": {
                    "irVersion": "0.1",
                    "timeDimension": {"property": "occurred_at"},
                    "additivity": {"kind": "additive"},
                    "owner": "demo",
                    "certified": false
                }
            }))
            .expect("run metric");
            let question: QuestionIR = serde_json::from_value(serde_json::json!({
                "irVersion": "0.1",
                "name": "q.sample_runs",
                "objectSet": "ops.SampleRun",
                "aggregate": [{"metric": "run_amount"}],
                "groupBy": [{"path": {"property": "occurred_at"}, "grain": "day"}],
                "window": {"start": "2026-08-01T00:00:00Z", "end": "2026-08-10T00:00:00Z"},
                "freshness": {"kind": "live", "maxAgeMs": 60000}
            }))
            .expect("run question");
            let plan = admit(&[metric], &question, &catalog, max_items).expect("run plan");
            (defs, catalog, plan)
        }

        fn seed_two_run_split_host<A: Authorizer + 'static>(
            defs: &[ObjectTypeDef],
            scope: &CellScope,
            authz: A,
        ) -> (DevHost<NativeEngine>, norn_cell::KnowledgeCutoff) {
            use norn_cell::flow_run::RunQuestionRead;

            let store =
                CellStore::open_in_memory(Model::from_definitions(defs, &[]).expect("model"))
                    .expect("store");
            let host = DevHost::from_store(store, scope.clone(), |cmd| cmd.payload.clone())
                .expect("host")
                .with_authorizer(authz);
            let put_run = |id: &str, occurred_at: &str, amount: &str| FactWrite {
                key: FactKey::new("ops.SampleRun", id),
                expected: FactVersion(0),
                mutation: FactMutation::Put {
                    values: BTreeMap::from([
                        ("status".to_owned(), RuntimeValue::from("completed")),
                        ("occurred_at".to_owned(), RuntimeValue::from(occurred_at)),
                        (
                            "amount".to_owned(),
                            RuntimeValue::Number(amount.parse::<Decimal>().expect("dec")),
                        ),
                    ]),
                },
            };
            let cutoff = {
                let mut cell = host.cell().expect("cell");
                let recorded_at = LogicalTime::from_millis(1_000);
                cell.advance_to(recorded_at);
                let events = vec![
                    RunQuestionRead {
                        run_id: norn_cell::compute::ALL_MEMBERS.to_owned(),
                        object_type: "ops.SampleRun".to_owned(),
                        source_types: vec!["canon.SourceA".to_owned()],
                        requires_sources: false,
                    }
                    .event()
                    .expect("event A"),
                    RunQuestionRead {
                        run_id: "run-restricted".to_owned(),
                        object_type: "ops.SampleRun".to_owned(),
                        source_types: vec!["canon.SourceB".to_owned()],
                        requires_sources: false,
                    }
                    .event()
                    .expect("event B"),
                ];
                cell.attributed(events, |cell| {
                    cell.commit(CellCommit {
                        writes: vec![
                            put_run(
                                norn_cell::compute::ALL_MEMBERS,
                                "2026-08-05T12:00:00Z",
                                "10",
                            ),
                            put_run("run-restricted", "2026-08-06T12:00:00Z", "25"),
                        ],
                        ..CellCommit::empty()
                    })
                })
                .expect("commit two runs");
                let frontier = cell.store().read().head_commit_seq().expect("head");
                norn_cell::KnowledgeCutoff {
                    recorded_at,
                    frontier,
                }
            };
            (host, cutoff)
        }

        fn assert_single_readable_all_run(result: &norn_cell::compute::QueryResult) {
            assert_eq!(result.engine, Engine::Cell);
            assert_eq!(result.rows.len(), 1);
            let bucket = result
                .rows
                .get("\"2026-08-05\"")
                .expect("readable Run `:all` bucket");
            assert!(!bucket.suppressed);
            assert_eq!(bucket.value, Some("10".parse::<Decimal>().expect("10")));
            let member = bucket
                .members
                .get(norn_cell::compute::ALL_MEMBERS)
                .expect("Run `:all` member");
            assert!(!member.restricted);
            assert!(member.amounts.is_some());
            assert!(!result.rows.contains_key("\"2026-08-06\""));
        }

        fn run_split_eval(
            host: &DevHost<NativeEngine>,
            scope: &CellScope,
            catalog: &EffectiveCatalog,
            plan: &QuestionPlan,
            schema_pin: &str,
            cutoff: Option<norn_cell::KnowledgeCutoff>,
            for_step: bool,
        ) -> (
            Result<crate::flow_question::QuestionStepEval, Refusal>,
            usize,
        ) {
            let inner = RunSplitRuntime {
                grain: "ops.SampleRun",
                catalog: catalog.clone(),
                cutoff,
                min_disclosed: 3,
            };
            let transport = InlineLinkedTransport {
                evaluate_calls: AtomicUsize::new(0),
                schema_pin: schema_pin.to_owned(),
            };
            let on_engine = EngineQuestions::new(&inner, &transport, scope);
            let res = answer_plan_inner(
                host,
                &on_engine,
                "viewer@demo",
                "q.sample_runs",
                plan,
                &[7_u8; 32],
                None,
                for_step,
            );
            (res, transport.evaluate_calls.load(Ordering::SeqCst))
        }

        #[test]
        fn denied_grain_probe_falls_back_to_exact_for_live_and_historical_runs() {
            let scope = CellScope {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
            };
            let (defs, catalog, plan) = run_split_fixture(100);
            let (host, cutoff) = seed_two_run_split_host(&defs, &scope, RunSplitAuthz);
            let schema_pin = host
                .cell()
                .expect("cell")
                .store()
                .analytics_table("ops.SampleRun")
                .expect("table")
                .pin;

            for for_step in [false, true] {
                let (res, calls) =
                    run_split_eval(&host, &scope, &catalog, &plan, &schema_pin, None, for_step);
                let eval = res.expect("live two-Run split must fall back to exact evaluation");
                assert_eq!(calls, 0);
                assert!(eval.all_values_authorized);
                assert_single_readable_all_run(eval.disclosed.live().expect("live result"));
            }

            let (hist_res, hist_calls) = run_split_eval(
                &host,
                &scope,
                &catalog,
                &plan,
                &schema_pin,
                Some(cutoff),
                false,
            );
            let hist_eval =
                hist_res.expect("historical two-Run split must fall back to exact evaluation");
            assert_eq!(hist_calls, 0);
            assert!(hist_eval.all_values_authorized);
            assert_single_readable_all_run(
                &hist_eval.disclosed.historical().expect("historical").result,
            );

            let (_, _, bounded_plan) = run_split_fixture(1);
            for mode_cutoff in [None, Some(cutoff)] {
                let (res, calls) = run_split_eval(
                    &host,
                    &scope,
                    &catalog,
                    &bounded_plan,
                    &schema_pin,
                    mode_cutoff,
                    false,
                );
                let err = res
                    .err()
                    .expect("above exact scan bound must refuse, never return empty");
                assert_eq!(calls, 0);
                assert_eq!(err.code, "core.compute.bound_exceeded");
            }
        }

        /// Denies `Values` on synthetic `GrainProbe` (`gate_record` with empty
        /// attributes), denies unconditional linked-target probe so hosted
        /// analytics falls back to exact evaluation, and allows BOTH `Population`
        /// and `Values` on concrete row `":all"` (whose stored attributes carry
        /// `status = "completed"`).
        struct ProbeValuesDeniedFallbackAuthz;

        impl Authorizer for ProbeValuesDeniedFallbackAuthz {
            fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
                Ok(())
            }
            fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
                let res = request.access.resource();
                if request.capability == ReadCapability::Values
                    && res.object_type == "demo.Entry"
                    && res.id == norn_cell::compute::ALL_MEMBERS
                    && res.attributes.is_empty()
                {
                    return Err(read_denied());
                }
                Ok(())
            }
            fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
                request.access.resource().object_type == "demo.Entry"
                    && request.capability == ReadCapability::Population
            }
        }

        fn seed_entry_named_all_host(
            scope: &CellScope,
        ) -> (DevHost<NativeEngine>, EffectiveCatalog, QuestionPlan) {
            let [event_def, _] = linked_types();
            let entry_def: ObjectTypeDef = serde_json::from_value(serde_json::json!({
                "name": "demo.Entry",
                "properties": [
                    {"id": "status", "type": {"kind": "text"}},
                    {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}}
                ],
                "links": [
                    {"id": "event", "target": "demo.Event", "cardinality": {"to": "one", "from": "many"}}
                ]
            }))
            .expect("entry def");
            let defs = [event_def, entry_def];
            let catalog = catalog_of(&defs);
            let (metric, question) = linked_metric_and_question();
            let plan = admit(&[metric], &question, &catalog, 100).expect("plan");
            let store =
                CellStore::open_in_memory(Model::from_definitions(&defs, &[]).expect("model"))
                    .expect("store");
            let host = DevHost::from_store(store, scope.clone(), |cmd| cmd.payload.clone())
                .expect("host")
                .with_authorizer(ProbeValuesDeniedFallbackAuthz);
            {
                let mut cell = host.cell().expect("cell");
                cell.advance_to(LogicalTime::from_millis(1_000));
                cell.commit(CellCommit {
                    writes: vec![
                        FactWrite {
                            key: FactKey::new("demo.Event", "e-ok"),
                            expected: FactVersion(0),
                            mutation: FactMutation::Put {
                                values: BTreeMap::from([(
                                    "occurred_at".to_owned(),
                                    RuntimeValue::from("2026-08-05T12:00:00Z"),
                                )]),
                            },
                        },
                        FactWrite {
                            key: FactKey::new("demo.Entry", norn_cell::compute::ALL_MEMBERS),
                            expected: FactVersion(0),
                            mutation: FactMutation::Put {
                                values: BTreeMap::from([
                                    ("status".to_owned(), RuntimeValue::from("completed")),
                                    (
                                        "amount".to_owned(),
                                        RuntimeValue::Number("10".parse::<Decimal>().expect("dec")),
                                    ),
                                ]),
                            },
                        },
                    ],
                    links: vec![LinkWrite {
                        key: LinkKey::new(
                            FactKey::new("demo.Entry", norn_cell::compute::ALL_MEMBERS),
                            "event",
                            FactKey::new("demo.Event", "e-ok"),
                        ),
                        expected: FactVersion(0),
                        mutation: LinkMutation::Add {
                            values: BTreeMap::new(),
                        },
                    }],
                    ..CellCommit::empty()
                })
                .expect("seed `:all` entry");
            }
            (host, catalog, plan)
        }

        #[test]
        fn grain_probe_values_denial_never_suppresses_concrete_row_named_all_on_exact_fallback() {
            let scope = CellScope {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
            };
            let (host, catalog, plan) = seed_entry_named_all_host(&scope);
            let schema_pin = host
                .cell()
                .expect("cell")
                .store()
                .analytics_table("demo.Entry")
                .expect("table")
                .pin;
            let inner = RunSplitRuntime {
                grain: "demo.Entry",
                catalog,
                cutoff: None,
                min_disclosed: 3,
            };
            let transport = InlineLinkedTransport {
                evaluate_calls: AtomicUsize::new(0),
                schema_pin,
            };
            let on_engine = EngineQuestions::new(&inner, &transport, &scope);
            let eval = answer_plan_inner(
                &host,
                &on_engine,
                "viewer@demo",
                "q.linked_entries",
                &plan,
                &[7_u8; 32],
                None,
                false,
            )
            .expect("exact fallback must succeed without GrainProbe Values carryover");
            assert_eq!(transport.evaluate_calls.load(Ordering::SeqCst), 0);
            assert!(eval.all_values_authorized);
            assert_single_readable_all_run(eval.disclosed.live().expect("live result"));
        }

        fn commit_dataset_for(
            store: &mut CellStore<NativeEngine>,
            scope_key: &str,
            object_type: &str,
        ) -> (String, norn_cell::KnowledgeCutoff) {
            use norn_cell::analytics::{FileFormat, dataset_cache_id};
            use norn_cell::dataset_manifest::{
                DatasetManifest, MANIFEST_VERSION, ManifestCounts, ManifestFile, ManifestSource,
            };

            let table = store.analytics_table(object_type).expect("table");
            let binding = BTreeMap::new();
            let pins = store
                .dataset_pins(object_type, &binding, "mapping:test")
                .expect("pins");
            let markings = store
                .dataset_markings(object_type, &table)
                .expect("markings");
            let data_sha = "11".repeat(32);
            let held_sha = "22".repeat(32);
            let manifest = DatasetManifest {
                version: MANIFEST_VERSION.to_owned(),
                object_type: object_type.to_owned(),
                load: dataset_cache_id(&table, &data_sha, &held_sha),
                source: ManifestSource {
                    uri: "s3://uploads/demo/runs.csv".to_owned(),
                    sha256: "33".repeat(32),
                    format: FileFormat::Csv,
                    bytes: 64,
                },
                binding,
                table: table.clone(),
                pins,
                data: ManifestFile {
                    uri: "s3://datasets/demo/runs.parquet".to_owned(),
                    sha256: data_sha,
                    rows: 1,
                    bytes: 32,
                },
                held: ManifestFile {
                    uri: "s3://datasets/demo/runs.held.parquet".to_owned(),
                    sha256: held_sha,
                    rows: 0,
                    bytes: 0,
                },
                counts: ManifestCounts {
                    source: 1,
                    admitted: 1,
                    held: BTreeMap::new(),
                    findings: BTreeMap::new(),
                    held_by_rules: 0,
                },
                valid_time: Vec::new(),
                markings,
            };
            let (_, receipt) = store
                .commit_dataset_manifest(MAIN_WORLD, scope_key, 1_000, &manifest, None)
                .expect("commit dataset manifest");
            let cutoff = norn_cell::KnowledgeCutoff {
                recorded_at: LogicalTime::from_millis(receipt.body.logical_time),
                frontier: receipt.body.commit_seq,
            };
            (table.pin, cutoff)
        }

        #[test]
        fn denied_grain_probe_on_loaded_dataset_refuses_unsupported_engine() {
            let scope = CellScope {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
            };
            let (defs, catalog, plan) = run_split_fixture(100);
            let mut store =
                CellStore::open_in_memory(Model::from_definitions(&defs, &[]).expect("model"))
                    .expect("store");
            let (schema_pin, cutoff) =
                commit_dataset_for(&mut store, &scope.key(), "ops.SampleRun");
            let inner = RunSplitRuntime {
                grain: "ops.SampleRun",
                catalog,
                cutoff: None,
                min_disclosed: 3,
            };
            let transport = InlineLinkedTransport {
                evaluate_calls: AtomicUsize::new(0),
                schema_pin,
            };
            let on_engine = EngineQuestions::new(&inner, &transport, &scope);
            let context = QueryContext {
                world: MAIN_WORLD.to_owned(),
                scope: scope.key(),
                population_pin: "dataset-denied".to_owned(),
                authorization_epoch: 1,
                mapping_pin: "test:1".to_owned(),
                now_ms: 1_000,
                source_cursors: BTreeMap::new(),
                watermarks: BTreeMap::new(),
            };
            let mut deny_probe = |_: &ObjectRecord, _: RowVisibilityRole| Ok(false);
            let live_err = on_engine
                .evaluate(&store, &plan, context.clone(), &mut deny_probe)
                .expect_err("denied GrainProbe on loaded dataset must refuse");
            assert!(matches!(
                live_err,
                norn_cell::CellError::ComputeRefused(
                    norn_checker::metric::compute::UNSUPPORTED_ENGINE
                )
            ));
            let hist_err = on_engine
                .evaluate_known_at(&store, &plan, context, cutoff, &mut deny_probe)
                .expect_err("denied GrainProbe on historical loaded dataset must refuse");
            assert!(matches!(
                hist_err,
                norn_cell::CellError::ComputeRefused(
                    norn_checker::metric::compute::UNSUPPORTED_ENGINE
                )
            ));
            assert_eq!(transport.evaluate_calls.load(Ordering::SeqCst), 0);
        }

        #[test]
        fn linked_time_flow_step_on_loaded_dataset_refuses_unsupported_engine() {
            let scope = CellScope {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
            };
            let (defs, catalog, plan) = linked_plan_fixture();

            for dataset_type in ["demo.Entry", "demo.Event"] {
                let mut store =
                    CellStore::open_in_memory(Model::from_definitions(&defs, &[]).expect("model"))
                        .expect("store");
                let (_, cutoff) = commit_dataset_for(&mut store, &scope.key(), dataset_type);
                let schema_pin = store
                    .analytics_table("demo.Entry")
                    .expect("entry table")
                    .pin;
                let checked = std::sync::Arc::new(std::sync::Mutex::new(BTreeSet::new()));
                let host = DevHost::from_store(store, scope.clone(), |cmd| cmd.payload.clone())
                    .expect("host")
                    .with_authorizer(UnconditionalAllowAllAuthz { checked });

                for mode_cutoff in [None, Some(cutoff)] {
                    let inner = RunSplitRuntime {
                        grain: "demo.Entry",
                        catalog: catalog.clone(),
                        cutoff: mode_cutoff,
                        min_disclosed: 3,
                    };
                    let transport = InlineLinkedTransport {
                        evaluate_calls: AtomicUsize::new(0),
                        schema_pin: schema_pin.clone(),
                    };
                    let on_engine = EngineQuestions::new(&inner, &transport, &scope);
                    let err = answer_plan_inner(
                        &host,
                        &on_engine,
                        "viewer@demo",
                        "q.linked_entries",
                        &plan,
                        &[7_u8; 32],
                        None,
                        true,
                    )
                    .err()
                    .expect("linked-time flow step over loaded dataset must refuse");
                    assert_eq!(
                        err.code,
                        norn_checker::metric::compute::UNSUPPORTED_ENGINE,
                        "dataset on {dataset_type} (cutoff={mode_cutoff:?}) must refuse unsupported_engine"
                    );
                    assert_eq!(transport.evaluate_calls.load(Ordering::SeqCst), 0);
                }

                // Direct exact default runtime also refuses loaded datasets rather than
                // returning an empty exact answer.
                let exact_inner = RunSplitRuntime {
                    grain: "demo.Entry",
                    catalog: catalog.clone(),
                    cutoff: None,
                    min_disclosed: 3,
                };
                let exact_err = answer_plan_inner(
                    &host,
                    &exact_inner,
                    "viewer@demo",
                    "q.linked_entries",
                    &plan,
                    &[7_u8; 32],
                    None,
                    false,
                )
                .err()
                .expect("exact runtime over loaded dataset must refuse");
                assert_eq!(
                    exact_err.code,
                    norn_checker::metric::compute::UNSUPPORTED_ENGINE
                );
            }
        }

        fn item_subtype_fixture(
            max_items: u32,
        ) -> ([ObjectTypeDef; 2], EffectiveCatalog, QuestionPlan) {
            let item_def: ObjectTypeDef = serde_json::from_value(serde_json::json!({
                "name": "demo.Item",
                "properties": [
                    {"id": "tier", "type": {"kind": "text"}},
                    {"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                    {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}}
                ]
            }))
            .expect("item def");
            let derived_def: ObjectTypeDef = serde_json::from_value(serde_json::json!({
                "name": "demo.DerivedItem",
                "extends": "demo.Item",
                "properties": []
            }))
            .expect("derived item def");
            let defs = [item_def, derived_def];
            let catalog = catalog_of(&defs);
            let metric: MetricDefinition = serde_json::from_value(serde_json::json!({
                "name": "item_amount",
                "label": "Item amount",
                "type": "simple",
                "type_params": {
                    "expr": "amount",
                    "metric_aggregation_params": {
                        "semantic_model": "demo.Item",
                        "agg": "sum",
                        "agg_time_dimension": "occurred_at"
                    }
                },
                "x-norn": {
                    "irVersion": "0.1",
                    "timeDimension": {"property": "occurred_at"},
                    "additivity": {"kind": "additive"},
                    "owner": "demo",
                    "certified": false
                }
            }))
            .expect("item metric");
            let question: QuestionIR = serde_json::from_value(serde_json::json!({
                "irVersion": "0.1",
                "name": "q.items",
                "objectSet": "demo.Item",
                "aggregate": [{"metric": "item_amount"}],
                "groupBy": [{"path": {"property": "occurred_at"}, "grain": "day"}],
                "window": {"start": "2026-08-01T00:00:00Z", "end": "2026-08-10T00:00:00Z"},
                "freshness": {"kind": "live", "maxAgeMs": 60000}
            }))
            .expect("item question");
            let plan = admit(&[metric], &question, &catalog, max_items).expect("item plan");
            (defs, catalog, plan)
        }

        fn seed_item_subtype_host<A: Authorizer + 'static>(
            defs: &[ObjectTypeDef],
            scope: &CellScope,
            authz: A,
        ) -> (DevHost<NativeEngine>, norn_cell::KnowledgeCutoff) {
            let store =
                CellStore::open_in_memory(Model::from_definitions(defs, &[]).expect("model"))
                    .expect("store");
            let host = DevHost::from_store(store, scope.clone(), |cmd| cmd.payload.clone())
                .expect("host")
                .with_authorizer(authz);
            let cutoff = {
                let mut cell = host.cell().expect("cell");
                let recorded_at = LogicalTime::from_millis(1_000);
                cell.advance_to(recorded_at);
                cell.commit(CellCommit {
                    writes: vec![
                        FactWrite {
                            key: FactKey::new("demo.Item", "i-pub"),
                            expected: FactVersion(0),
                            mutation: FactMutation::Put {
                                values: BTreeMap::from([
                                    ("tier".to_owned(), RuntimeValue::from("public")),
                                    (
                                        "occurred_at".to_owned(),
                                        RuntimeValue::from("2026-08-05T12:00:00Z"),
                                    ),
                                    (
                                        "amount".to_owned(),
                                        RuntimeValue::Number("10".parse::<Decimal>().expect("10")),
                                    ),
                                ]),
                            },
                        },
                        FactWrite {
                            key: FactKey::new("demo.DerivedItem", "d-sec"),
                            expected: FactVersion(0),
                            mutation: FactMutation::Put {
                                values: BTreeMap::from([
                                    ("tier".to_owned(), RuntimeValue::from("secret")),
                                    (
                                        "occurred_at".to_owned(),
                                        RuntimeValue::from("2026-08-06T12:00:00Z"),
                                    ),
                                    (
                                        "amount".to_owned(),
                                        RuntimeValue::Number("20".parse::<Decimal>().expect("20")),
                                    ),
                                ]),
                            },
                        },
                    ],
                    ..CellCommit::empty()
                })
                .expect("commit base and subtype items");
                let frontier = cell.store().read().head_commit_seq().expect("head");
                norn_cell::KnowledgeCutoff {
                    recorded_at,
                    frontier,
                }
            };
            (host, cutoff)
        }

        struct ItemSidecarTransport {
            evaluate_calls: AtomicUsize,
            schema_pin: String,
            frontier: u64,
            compact: bool,
        }

        impl ItemSidecarTransport {
            fn buckets(&self) -> (u64, Vec<BucketTotals>) {
                if self.compact {
                    let pub_members = vec![MemberRow {
                        id: "i-pub".to_owned(),
                        version: 1,
                        amounts: vec![Some(50_000_000)],
                    }];
                    let sec_members = vec![MemberRow {
                        id: "d-sec".to_owned(),
                        version: 1,
                        amounts: vec![Some(20_000_000)],
                    }];
                    (
                        6,
                        vec![
                            BucketTotals {
                                group: GroupKey::Period {
                                    grain: Grain::Day,
                                    day: 20_670,
                                },
                                totals: vec!["50000000".to_owned()],
                                magnitude: vec!["50000000".to_owned()],
                                nulls: vec![0],
                                count: 5,
                                digest: MembershipDigest::of(&pub_members),
                                members: None,
                            },
                            BucketTotals {
                                group: GroupKey::Period {
                                    grain: Grain::Day,
                                    day: 20_671,
                                },
                                totals: vec!["20000000".to_owned()],
                                magnitude: vec!["20000000".to_owned()],
                                nulls: vec![0],
                                count: 1,
                                digest: MembershipDigest::of(&sec_members),
                                members: None,
                            },
                        ],
                    )
                } else {
                    let mk = |day: i64, total: &str, id: &str, coeff: i64| {
                        let members = vec![MemberRow {
                            id: id.to_owned(),
                            version: 1,
                            amounts: vec![Some(coeff)],
                        }];
                        BucketTotals {
                            group: GroupKey::Period {
                                grain: Grain::Day,
                                day,
                            },
                            totals: vec![total.to_owned()],
                            magnitude: vec![total.to_owned()],
                            nulls: vec![0],
                            count: 1,
                            digest: MembershipDigest::of(&members),
                            members: Some(members),
                        }
                    };
                    (
                        2,
                        vec![
                            mk(20_670, "10000000", "i-pub", 10_000_000),
                            mk(20_671, "20000000", "d-sec", 20_000_000),
                        ],
                    )
                }
            }
        }

        impl Transport for ItemSidecarTransport {
            fn capabilities(&self) -> EngineCapabilities {
                EngineCapabilities::of(AnalyticalEngineId::DuckDb)
            }
            fn resumed(&self) -> Option<EngineAnswer> {
                None
            }
            fn call(&self, call: &EngineCall) -> Option<EngineAnswer> {
                let body = match call.op.as_str() {
                    "frontier" => serde_json::to_string(&FrontierResponse {
                        frontier: self.frontier,
                    })
                    .ok()?,
                    "evaluate" => {
                        self.evaluate_calls.fetch_add(1, Ordering::SeqCst);
                        let req: EvaluateRequest = serde_json::from_str(&call.body).ok()?;
                        let snapshot = match req.source {
                            Source::Mirror {
                                world,
                                table,
                                frontier,
                                scope,
                                ..
                            } => ReadSnapshot::Mirror {
                                world,
                                table,
                                frontier,
                                scope,
                                model_pin: req.model_pin,
                                schema_pin: self.schema_pin.clone(),
                            },
                            Source::Dataset { table, load } => {
                                ReadSnapshot::Dataset { table, load }
                            }
                        };
                        let (population, buckets) = self.buckets();
                        let resp = EvaluateResponse {
                            population,
                            excluded: Vec::new(),
                            buckets,
                            unlinked: 0,
                            provenance: SnapshotProvenance {
                                engine: AnalyticalEngineId::DuckDb,
                                tenant: req.tenant,
                                snapshot,
                                freshness: Freshness::Exact,
                            },
                        };
                        serde_json::to_string(&resp).ok()?
                    }
                    _ => return None,
                };
                Some(EngineAnswer {
                    op: call.op.clone(),
                    digest: call.digest.clone(),
                    status: 200,
                    body,
                })
            }
        }

        /// Unconditional `Population` across `demo.Item` and `demo.DerivedItem`;
        /// `Values` denied on subtype `demo.DerivedItem` OR whenever `tier == "secret"`.
        struct SubtypeAndAttrValuesAuthz;

        impl Authorizer for SubtypeAndAttrValuesAuthz {
            fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
                Ok(())
            }
            fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
                let res = request.access.resource();
                let is_secret = matches!(
                    res.attributes.get("tier"),
                    Some(authz::AttrValue::String(tier)) if tier == "secret"
                );
                if request.capability == ReadCapability::Values
                    && (res.object_type == "demo.DerivedItem" || is_secret)
                {
                    return Err(read_denied());
                }
                Ok(())
            }
            fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
                request.capability == ReadCapability::Population
            }
        }

        /// Conditional `Population`: allows `demo.Item` collection/`ALL_MEMBERS`
        /// via `read()`, denies subtype `demo.DerivedItem` or `tier == "secret"`,
        /// and is NOT unconditional on the descendant or attribute.
        struct SubtypeConditionalPopAuthz {
            deny_derived_type: bool,
        }

        impl Authorizer for SubtypeConditionalPopAuthz {
            fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
                Ok(())
            }
            fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
                let res = request.access.resource();
                let is_secret = matches!(
                    res.attributes.get("tier"),
                    Some(authz::AttrValue::String(tier)) if tier == "secret"
                );
                if (self.deny_derived_type && res.object_type == "demo.DerivedItem") || is_secret {
                    return Err(read_denied());
                }
                Ok(())
            }
            fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
                self.deny_derived_type && request.access.resource().object_type == "demo.Item"
            }
        }

        fn eval_items_on_engine(
            host: &DevHost<NativeEngine>,
            scope: &CellScope,
            (catalog, plan, schema_pin): (&EffectiveCatalog, &QuestionPlan, &str),
            (actor, cutoff, compact): (&str, Option<norn_cell::KnowledgeCutoff>, bool),
        ) -> (
            Result<crate::flow_question::QuestionStepEval, Refusal>,
            usize,
        ) {
            let inner = RunSplitRuntime {
                grain: "demo.Item",
                catalog: catalog.clone(),
                cutoff,
                min_disclosed: 3,
            };
            let frontier = host
                .cell()
                .expect("cell")
                .store()
                .read()
                .head_commit_seq()
                .expect("head")
                .max(1);
            let transport = ItemSidecarTransport {
                evaluate_calls: AtomicUsize::new(0),
                schema_pin: schema_pin.to_owned(),
                frontier,
                compact,
            };
            let on_engine = EngineQuestions::new(&inner, &transport, scope);
            let res = answer_plan_inner(
                host,
                &on_engine,
                actor,
                "q.items",
                plan,
                &[7_u8; 32],
                None,
                false,
            );
            (res, transport.evaluate_calls.load(Ordering::SeqCst))
        }

        #[test]
        fn sidecar_listed_members_authorize_concrete_subtype_and_attributes() {
            let scope = CellScope {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
            };
            let (defs, catalog, inline_plan) = item_subtype_fixture(100);
            let (host, cutoff) = seed_item_subtype_host(&defs, &scope, SubtypeAndAttrValuesAuthz);
            let schema_pin = host
                .cell()
                .expect("cell")
                .store()
                .analytics_table("demo.Item")
                .expect("item table")
                .pin;

            // Listed members in `finish_answer` must be authorized using their
            // concrete subtype (`demo.DerivedItem`) and attributes (`tier = "secret"`),
            // matching exact evaluation for both live and historical answers.
            for mode_cutoff in [None, Some(cutoff)] {
                let (sidecar_res, calls) = eval_items_on_engine(
                    &host,
                    &scope,
                    (&catalog, &inline_plan, &schema_pin),
                    ("viewer@demo", mode_cutoff, false),
                );
                let sidecar = sidecar_res.expect("sidecar listed-member answer must succeed");
                assert_eq!(calls, 1);
                let inner = RunSplitRuntime {
                    grain: "demo.Item",
                    catalog: catalog.clone(),
                    cutoff: mode_cutoff,
                    min_disclosed: 3,
                };
                let exact = answer_plan_inner(
                    &host,
                    &inner,
                    "viewer@demo",
                    "q.items",
                    &inline_plan,
                    &[7_u8; 32],
                    None,
                    false,
                )
                .expect("exact answer must succeed");
                let sidecar_ans = sidecar.disclosed.as_answer().result();
                let exact_ans = exact.disclosed.as_answer().result();
                assert_eq!(sidecar_ans.engine, Engine::Duckdb);
                assert_eq!(exact_ans.engine, Engine::Cell);
                assert_eq!(sidecar_ans.rows, exact_ans.rows);

                let pub_bucket = sidecar_ans
                    .rows
                    .get("\"2026-08-05\"")
                    .expect("public item bucket");
                assert!(!pub_bucket.suppressed);
                assert_eq!(pub_bucket.value, Some("10".parse::<Decimal>().expect("10")));
                let pub_member = pub_bucket.members.get("i-pub").expect("i-pub");
                assert!(!pub_member.restricted && pub_member.amounts.is_some());

                let sec_bucket = sidecar_ans
                    .rows
                    .get("\"2026-08-06\"")
                    .expect("secret derived bucket");
                assert!(sec_bucket.suppressed);
                assert!(sec_bucket.value.is_none() && sec_bucket.totals.is_empty());
                let sec_member = sec_bucket.members.get("d-sec").expect("d-sec");
                assert!(sec_member.restricted && sec_member.amounts.is_none());
            }
        }

        #[test]
        fn sidecar_finish_answer_concrete_denial_falls_back_to_exact() {
            let scope = CellScope {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
            };
            let (defs, catalog, inline_plan) = item_subtype_fixture(100);
            let (host, _) = seed_item_subtype_host(&defs, &scope, SubtypeAndAttrValuesAuthz);
            let schema_pin = host
                .cell()
                .expect("cell")
                .store()
                .analytics_table("demo.Item")
                .expect("item table")
                .pin;
            let cell = host.cell().expect("cell");
            let inner = RunSplitRuntime {
                grain: "demo.Item",
                catalog,
                cutoff: None,
                min_disclosed: 3,
            };
            let transport = ItemSidecarTransport {
                evaluate_calls: AtomicUsize::new(0),
                schema_pin,
                frontier: 1,
                compact: false,
            };
            let on_engine = EngineQuestions::new(&inner, &transport, &scope);
            let context = QueryContext {
                world: MAIN_WORLD.to_owned(),
                scope: scope.key(),
                population_pin: "concrete-direct".to_owned(),
                authorization_epoch: 1,
                mapping_pin: "test:1".to_owned(),
                now_ms: 10_000,
                source_cursors: BTreeMap::new(),
                watermarks: BTreeMap::new(),
            };
            let mut seen_derived_attrs = false;
            let mut concrete_gate = |rec: &ObjectRecord, role: RowVisibilityRole| {
                if role == RowVisibilityRole::Grain
                    && rec.id == "d-sec"
                    && rec.object_type == "demo.DerivedItem"
                    && rec.values.get("tier") == Some(&RuntimeValue::from("secret"))
                {
                    seen_derived_attrs = true;
                    return Ok(false);
                }
                Ok(true)
            };
            let res = on_engine
                .evaluate(cell.store(), &inline_plan, context, &mut concrete_gate)
                .expect("concrete denial in finish_answer must fall back to exact");
            assert!(
                seen_derived_attrs,
                "finish_answer must pass concrete subtype and attributes"
            );
            assert_eq!(transport.evaluate_calls.load(Ordering::SeqCst), 1);
            assert_eq!(res.engine, Engine::Cell);
            assert_eq!(res.rows.len(), 1);
            assert!(res.rows.contains_key("\"2026-08-05\""));
        }

        #[test]
        fn compact_sidecar_requires_whole_population_across_grain_and_descendants() {
            let scope = CellScope {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
            };
            let (defs, catalog, inline_plan) = item_subtype_fixture(100);
            let (_, _, compact_plan) = item_subtype_fixture(1);

            for deny_derived_type in [true, false] {
                let (cond_host, _) = seed_item_subtype_host(
                    &defs,
                    &scope,
                    SubtypeConditionalPopAuthz { deny_derived_type },
                );
                let schema_pin = cond_host
                    .cell()
                    .expect("cell")
                    .store()
                    .analytics_table("demo.Item")
                    .expect("item table")
                    .pin;
                let (compact_res, compact_calls) = eval_items_on_engine(
                    &cond_host,
                    &scope,
                    (&catalog, &compact_plan, &schema_pin),
                    ("viewer@demo", None, true),
                );
                let compact_err = compact_res
                    .err()
                    .expect("conditional population must not use compact sidecar");
                assert_eq!(compact_calls, 0);
                assert_eq!(compact_err.code, "core.compute.bound_exceeded");

                let (inline_res, inline_calls) = eval_items_on_engine(
                    &cond_host,
                    &scope,
                    (&catalog, &inline_plan, &schema_pin),
                    ("viewer@demo", None, false),
                );
                let fallback =
                    inline_res.expect("within-bound conditional population falls back to exact");
                assert_eq!(inline_calls, 0);
                let live = fallback.disclosed.live().expect("live fallback");
                assert_eq!(live.engine, Engine::Cell);
                assert_eq!(live.rows.len(), 1);
                assert!(live.rows.contains_key("\"2026-08-05\""));
            }
        }

        #[test]
        fn restricted_compact_answer_clears_membership_digest_on_large_disclosed_bucket() {
            let scope = CellScope {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
            };
            let (defs, catalog, compact_plan) = item_subtype_fixture(1);

            // Restricted compact (`probe_withheld = true`): large bucket (`count = 5 >= 3`)
            // discloses its total/value while clearing value-bearing `membership_digest`;
            // small bucket (`count = 1 < 3`) is suppressed and also clears `membership_digest`.
            let (restricted_host, _) =
                seed_item_subtype_host(&defs, &scope, SubtypeAndAttrValuesAuthz);
            let schema_pin = restricted_host
                .cell()
                .expect("cell")
                .store()
                .analytics_table("demo.Item")
                .expect("item table")
                .pin;
            let (restricted_res, restricted_calls) = eval_items_on_engine(
                &restricted_host,
                &scope,
                (&catalog, &compact_plan, &schema_pin),
                ("viewer@demo", None, true),
            );
            let restricted = restricted_res.expect("restricted compact answer must succeed");
            assert_eq!(restricted_calls, 1);
            let restricted_live = restricted.disclosed.live().expect("restricted live");
            assert_eq!(restricted_live.engine, Engine::Duckdb);
            let large = restricted_live
                .rows
                .get("\"2026-08-05\"")
                .expect("large disclosed bucket");
            assert!(!large.suppressed);
            assert_eq!(large.member_count, Some(5));
            assert_eq!(large.value, Some("50".parse::<Decimal>().expect("50")));
            assert_eq!(large.totals, vec!["50".parse::<Decimal>().expect("50")]);
            assert!(
                large.membership_digest.is_none(),
                "restricted compact answer must clear membershipDigest even on large disclosed buckets"
            );
            let small = restricted_live
                .rows
                .get("\"2026-08-06\"")
                .expect("small suppressed bucket");
            assert!(small.suppressed);
            assert!(small.value.is_none() && small.totals.is_empty());
            assert!(small.membership_digest.is_none());

            // Unrestricted compact (`probe_withheld = false`): both buckets retain
            // `membership_digest`.
            let checked = std::sync::Arc::new(std::sync::Mutex::new(BTreeSet::new()));
            let (unrestricted_host, _) =
                seed_item_subtype_host(&defs, &scope, UnconditionalAllowAllAuthz { checked });
            let (unrestricted_res, unrestricted_calls) = eval_items_on_engine(
                &unrestricted_host,
                &scope,
                (&catalog, &compact_plan, &schema_pin),
                ("admin@demo", None, true),
            );
            let unrestricted = unrestricted_res.expect("unrestricted compact answer must succeed");
            assert_eq!(unrestricted_calls, 1);
            let unrestricted_live = unrestricted.disclosed.live().expect("unrestricted live");
            assert_eq!(unrestricted_live.engine, Engine::Duckdb);
            for bucket in unrestricted_live.rows.values() {
                assert!(!bucket.suppressed);
                assert!(
                    bucket.membership_digest.is_some(),
                    "unrestricted compact bucket must retain membershipDigest"
                );
            }
        }

        #[test]
        fn superseded_mirrored_member_version_falls_back_to_exact_on_ordinary_live_and_historical()
        {
            let scope = CellScope {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
            };
            let (defs, catalog, plan) = item_subtype_fixture(100);
            let (host, _) = seed_item_subtype_host(&defs, &scope, SubtypeAndAttrValuesAuthz);

            // Supersede `i-pub` from version 1 (`tier = "public"`) to version 2 (`tier = "secret"`).
            let cutoff_v2 = {
                let mut cell = host.cell().expect("cell");
                let recorded_at = LogicalTime::from_millis(2_000);
                cell.advance_to(recorded_at);
                cell.commit(CellCommit {
                    writes: vec![FactWrite {
                        key: FactKey::new("demo.Item", "i-pub"),
                        expected: FactVersion(1),
                        mutation: FactMutation::Put {
                            values: BTreeMap::from([
                                ("tier".to_owned(), RuntimeValue::from("secret")),
                                (
                                    "occurred_at".to_owned(),
                                    RuntimeValue::from("2026-08-05T12:00:00Z"),
                                ),
                                (
                                    "amount".to_owned(),
                                    RuntimeValue::Number("10".parse::<Decimal>().expect("10")),
                                ),
                            ]),
                        },
                    }],
                    ..CellCommit::empty()
                })
                .expect("supersede i-pub to secret version 2");
                let frontier = cell.store().read().head_commit_seq().expect("head");
                norn_cell::KnowledgeCutoff {
                    recorded_at,
                    frontier,
                }
            };
            let schema_pin = host
                .cell()
                .expect("cell")
                .store()
                .analytics_table("demo.Item")
                .expect("item table")
                .pin;

            // `ItemSidecarTransport` claims `i-pub` at superseded version 1; both live and
            // historical ordinary mirrored evaluation must reject it and fall back to exact
            // evaluation where version 2 (`tier = "secret"`) is withheld.
            for cutoff in [None, Some(cutoff_v2)] {
                let (res, calls) = eval_items_on_engine(
                    &host,
                    &scope,
                    (&catalog, &plan, &schema_pin),
                    ("viewer@demo", cutoff, false),
                );
                let answer = res.expect("superseded sidecar version falls back to exact");
                assert_eq!(calls, 1);
                let result = answer.disclosed.as_answer().result();
                assert_eq!(
                    result.engine,
                    Engine::Cell,
                    "superseded member version (cutoff={cutoff:?}) must fall back to exact cell"
                );
                let pub_bucket = result
                    .rows
                    .get("\"2026-08-05\"")
                    .expect("i-pub bucket present");
                assert!(
                    pub_bucket.suppressed,
                    "exact fallback sees secret v2 and suppresses single-member bucket"
                );
                let member = pub_bucket.members.get("i-pub").expect("i-pub member");
                assert_eq!(member.version, 2);
                assert!(member.restricted && member.amounts.is_none());
            }
        }

        #[test]
        fn inline_loaded_dataset_withholds_values_under_conditional_policy() {
            let scope = CellScope {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
            };
            let (defs, catalog, plan) = item_subtype_fixture(100);
            let mut store =
                CellStore::open_in_memory(Model::from_definitions(&defs, &[]).expect("model"))
                    .expect("store");
            let _ = commit_dataset_for(&mut store, &scope.key(), "demo.Item");
            let schema_pin = store.analytics_table("demo.Item").expect("item table").pin;
            let host = DevHost::from_store(store, scope.clone(), |cmd| cmd.payload.clone())
                .expect("host")
                .with_authorizer(SubtypeAndAttrValuesAuthz);

            // `SubtypeAndAttrValuesAuthz` permits empty-attribute `gate_record` for Values
            // but is NOT `read_unconditional` for Values (`probe_withheld = true`).
            // Inline loaded-dataset buckets must withhold all inline amounts rather than
            // disclosing them via synthetic empty-attribute records.
            let (res, calls) = eval_items_on_engine(
                &host,
                &scope,
                (&catalog, &plan, &schema_pin),
                ("viewer@demo", None, false),
            );
            let answer = res.expect("inline loaded-dataset answer succeeds with withheld values");
            assert_eq!(calls, 1);
            assert!(!answer.all_values_authorized);
            let live = answer.disclosed.live().expect("live dataset answer");
            assert_eq!(live.engine, Engine::Duckdb);
            assert_eq!(live.rows.len(), 2);
            for bucket in live.rows.values() {
                assert!(
                    bucket.suppressed,
                    "single-member inline dataset bucket must suppress under conditional Values"
                );
                assert!(bucket.value.is_none() && bucket.totals.is_empty());
                assert!(bucket.membership_digest.is_none());
                assert!(!bucket.members.is_empty());
                for member in bucket.members.values() {
                    assert!(
                        member.restricted && member.amounts.is_none(),
                        "inline loaded-dataset member must withhold amounts under conditional Values"
                    );
                }
            }
        }
    }
}
