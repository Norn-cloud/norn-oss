#![doc = " Unified portable transport-free [`CellRuntime`] shared by every Norn host"]
#![doc = " (`norn dev`, `norn serve`, `norn test`, and `norn-cell-rivet`)."]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use http::StatusCode;
use norn_cell::{HostStore, InstalledDefinitionInput, engine::SqlEngine};
use norn_ir::{ArtifactEnvelope, RuntimeObject};
use norn_kernel::Command;
use serde_json::{json, value::RawValue};

use crate::actions::{ActionAnswer, ActionQuery};
use crate::cell_definitions::{
    APPLY_PATH, DefinitionsApplied, DefinitionsPlan, PLAN_PATH, apply_definitions_internal,
    plan_definitions,
};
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
use crate::policy::{LocalActor, PolicyEngine, PolicyObjectAccess, with_actor};
use crate::privacy::{
    DisclosedDocument, DisclosedObjectQueryPage, DisclosedQueriedObject, NornRevealRequest,
    NornRevealed, reveal, serialize_disclosed,
};
use crate::provision::{PROVISION_PATH, TrustedBase, admit_submission, authorize, replay};
use crate::refusal::{Refusal, RefusalDiagnostic};
use crate::routes::{DefinitionsQuery, DefsResponse, get_defs};
use crate::scope::{CellScope, ScopeQuery};
use crate::view_routes::{NornViewRows, VIEW_PREFIX, query_view};

#[doc = " Deterministic default starting timestamp (`2026-01-01T00:00:00Z`)."]
pub const DEFAULT_LOCAL_CLOCK_MS: u64 = 1_767_225_600_000;

const LOCAL_OWNER_ACTOR: &str = "local:owner";
const PROVISIONED_DEFINITIONS_VERSION: u64 = 1;

#[doc = " Separate startup pack layers for [`CellRuntime`]."]
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalCellPacks<'a> {
    #[doc = " Trusted base artifacts (`--base`) provisioned into the initial revision."]
    pub base_artifacts: &'a [Box<RawValue>],
    #[doc = " Tenant app artifacts installed via `apply_definitions`."]
    pub app_artifacts: &'a [Box<RawValue>],
}

#[doc = " Transport-free HTTP request passed into [`CellRuntime::dispatch`]."]
#[derive(Debug, Clone, Default)]
pub struct HttpRequest {
    #[doc = " Uppercase HTTP method (`GET`, `POST`, ...)."]
    pub method: String,
    #[doc = " Request path without query string."]
    pub path: String,
    #[doc = " Raw query string (without leading `?`)."]
    pub query: String,
    #[doc = " Lowercase header names mapped to all values."]
    pub headers: BTreeMap<String, Vec<String>>,
    #[doc = " UTF-8 request body."]
    pub body: String,
}

impl HttpRequest {
    #[doc = " First value of lowercase header `name`."]
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .and_then(|values| values.first())
            .map(String::as_str)
    }

    #[doc = " Join all values of lowercase header `name` with `\", \"` (RFC 9110)."]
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

#[doc = " Transport-free HTTP response returned by [`CellRuntime::dispatch`]."]
#[derive(Debug, Clone)]
pub struct HttpResponse {
    #[doc = " HTTP status code."]
    pub status: u16,
    #[doc = " Response headers."]
    pub headers: Vec<(String, String)>,
    #[doc = " Response body text."]
    pub body: String,
}

impl HttpResponse {
    #[doc = " First value of response header `name` (case-insensitive)."]
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
    #[doc = " Construct a JSON response with `status` and serialized `body`."]
    #[must_use]
    pub fn json(status: u16, body: String) -> Self {
        Self {
            status,
            headers: vec![("content-type".to_owned(), "application/json".to_owned())],
            body,
        }
    }

    #[doc = " Construct a JSON response from a [`Refusal`]."]
    #[must_use]
    pub fn refusal(refusal: &Refusal) -> Self {
        let body = serde_json::to_string(refusal).unwrap_or_else(|_| {
            r#"{"code":"host.error","message":"failed to serialize refusal"}"#.to_owned()
        });
        Self::json(refusal.status, body)
    }

    #[doc = " Construct a JSON response from a sealed [`DisclosedDocument`]."]
    #[must_use]
    pub fn disclosed(document: &impl DisclosedDocument) -> Self {
        match serialize_disclosed(document) {
            Ok(body) => Self::json(200, body),
            Err(refusal) => Self::refusal(&refusal),
        }
    }

    #[doc = " Construct a 405 Method Not Allowed response."]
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

#[doc = " Portable, transport-free Norn cell runtime over any [`SqlEngine`]."]
pub struct CellRuntime<E: SqlEngine> {
    host: DevHost<E>,
    clock: ManualClock,
    policy: PolicyEngine,
    trusted_base: Option<TrustedBase>,
    issue_disclosure: Option<Arc<dyn IssueDisclosure>>,
    definitions_epoch: RwLock<()>,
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
    base: &[ArtifactEnvelope],
    clock_ms: u64,
) -> Result<HostStore<E>, Refusal> {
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
    let model = reopen_model(&admitted.canonical_set, Serving::ACTIONS)?;
    let input = InstalledDefinitionInput {
        canonical_set: admitted.canonical_set,
        registry: Vec::new(),
        receipt_sha256: admitted.receipt_sha256,
        admission_receipt: Some(admitted.receipt),
        readmission: None,
        diff: match seal {
            Some(policy) => json!({ "packSealPolicy": policy.fingerprint()? }),
            None => json!({}),
        },
        installed_at: clock_ms,
        layout: None,
    };
    HostStore::provision_definitions(engine, model, &input, &scope.key()).map_err(Refusal::host)
}

#[doc = " Lightweight active-pack metadata (~200 B SQLite row) read before touching"]
#[doc = " the 321 KB `canonical_set`, enabling O(1) cold-wake hits against"]
#[doc = " [`CompiledPackRegistry`](crate::pack_registry::CompiledPackRegistry)."]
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

fn open_or_provision_store<E: SqlEngine>(
    engine: E,
    seal: Option<&PackSeal>,
    scope: &CellScope,
    base: &[ArtifactEnvelope],
    clock_ms: u64,
) -> Result<(HostStore<E>, Option<Arc<CompiledPack>>), Refusal> {
    if seal.is_none()
        && matches!(HostStore::read_binding(&engine, "packSealPolicy"), Ok(None))
        && let Some((receipt_sha256, model_hash, ddl_hash)) = read_active_pack_metadata(&engine)
        && let Some(pack) =
            global_pack_registry().get_by_hashes(&receipt_sha256, &model_hash, &ddl_hash)
    {
        let store = HostStore::from_engine(engine, pack.model().clone()).map_err(Refusal::host)?;
        return Ok((store, Some(pack)));
    }
    if let Some(active) = HostStore::read_active_definitions(&engine).map_err(Refusal::host)? {
        let pin = HostStore::read_pack_seal(&engine, &active).map_err(Refusal::host)?;
        PackSeal::check_reopen(seal, pin.as_deref())?;
        if let Some(pack) = global_pack_registry().get_by_hashes(
            &active.receipt_sha256,
            &active.model_hash,
            &active.ddl_hash,
        ) {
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
    let store = provision_fresh_store(engine, seal, scope, base, clock_ms)?;
    let pack = intern_active_pack(&store);
    Ok((store, pack))
}

fn intern_active_pack<E: SqlEngine>(store: &HostStore<E>) -> Option<Arc<CompiledPack>> {
    let active = store.read().installed_definitions(None).ok()??;
    let model = store.model();
    if let Some(pack) = global_pack_registry().get_by_hashes(
        &active.receipt_sha256,
        model.model_hash(),
        model.ddl_hash(),
    ) {
        return Some(pack);
    }
    let retained = kernel_set::retained_artifacts(&active.canonical_set).ok()?;
    Some(global_pack_registry().get_or_compile(model.clone(), &active, &retained))
}

fn encode_apply_body(artifacts: &[Box<RawValue>], expected_version: u64) -> String {
    let items: Vec<&str> = artifacts.iter().map(|raw| raw.get()).collect();
    format!(
        r#"{{"artifacts":[{}],"expectedVersion":{expected_version}}}"#,
        items.join(",")
    )
}

impl<E: SqlEngine> CellRuntime<E> {
    #[doc = " Open or provision a [`CellRuntime`] over `engine` for `scope`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns a [`Refusal`] when scope admission, store opening, pack seal,"]
    #[doc = " or initial definition installation fails."]
    pub fn open_engine(
        engine: E,
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
        seal: Option<PackSeal>,
    ) -> Result<Self, Refusal> {
        scope.admit(Some(&scope.org_id), Some(&scope.environment_id))?;
        let base = decode_base_artifacts(packs.base_artifacts)?;
        let (store, compiled_pack) =
            open_or_provision_store(engine, seal.as_ref(), &scope, &base, clock_ms)?;
        let policy = PolicyEngine::new();
        if let Some(pack) = &compiled_pack {
            policy.set_snapshot(pack.policy_snapshot())?;
        } else {
            policy.refresh(&store)?;
        }
        let mut host = DevHost::from_store(store, scope.clone(), echo_payload)?
            .with_authorizer(policy.clone());
        if let Some(pack) = compiled_pack {
            host = host.with_compiled_pack(pack);
        }
        if let Some(seal) = seal {
            host = host.with_pack_seal(seal);
        }
        let runtime = Self {
            host,
            clock: ManualClock::at(clock_ms),
            policy,
            trusted_base: None,
            issue_disclosure: None,
            definitions_epoch: RwLock::new(()),
        };
        if !packs.app_artifacts.is_empty() {
            let expected = runtime.active_definitions_version()?.unwrap_or(1);
            let body = encode_apply_body(packs.app_artifacts, expected);
            let owner = LocalActor::owner(LOCAL_OWNER_ACTOR);
            let sq = ScopeQuery {
                org_id: Some(scope.org_id),
                environment_id: Some(scope.environment_id),
            };
            let _applied = runtime.apply_definitions(&sq, Some(&owner), &body)?;
        }
        Ok(runtime)
    }

    #[doc = " Attach a compiled-in [`TrustedBase`] used by `POST /v1/cell:provision`."]
    #[must_use]
    pub fn with_trusted_base(mut self, base: TrustedBase) -> Self {
        self.trusted_base = Some(base);
        self
    }

    #[doc = " Attach an [`IssueDisclosure`] adapter for keyed receipt handles on"]
    #[doc = " Agent Self-Reporting routes (`/v1/issues*` and MCP `report_issue`)."]
    #[must_use]
    pub fn with_issue_disclosure(mut self, disclosure: Arc<dyn IssueDisclosure>) -> Self {
        self.issue_disclosure = Some(disclosure);
        self
    }

    #[doc = " Physical scope of this cell."]
    #[must_use]
    pub const fn scope(&self) -> &CellScope {
        self.host.scope()
    }

    #[doc = " Underlying [`DevHost`]."]
    #[must_use]
    pub const fn host(&self) -> &DevHost<E> {
        &self.host
    }

    #[doc = " Current logical clock timestamp in epoch milliseconds."]
    #[must_use]
    pub fn clock_ms(&self) -> u64 {
        self.clock.now().as_millis()
    }

    #[doc = " Advance the logical clock by `delta_ms` milliseconds."]
    #[must_use]
    pub fn advance_clock(&self, delta_ms: u64) -> u64 {
        let next = self.clock.now().as_millis().saturating_add(delta_ms);
        self.clock.advance_to(next);
        self.clock.now().as_millis()
    }

    #[doc = " Advance the logical clock monotonically to at least `target_ms`."]
    #[must_use]
    pub fn advance_clock_to(&self, target_ms: u64) -> u64 {
        self.clock.advance_to(target_ms);
        self.clock.now().as_millis()
    }

    #[doc = " Earliest timestamp (in epoch ms) at which any pending v2 action timer is"]
    #[doc = " eligible to fire, or `None` when none is pending."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Store or lock failure."]
    pub fn next_due_timer(&self) -> Result<Option<u64>, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        crate::actions::timers::next_due(&self.host)
    }

    #[doc = " Deliver up to a bounded batch of eligible due v2 action timers at the"]
    #[doc = " runtime's current logical clock."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Store or lock failure outside individual timer delivery refusals."]
    pub fn run_due_timers(&self) -> Result<crate::actions::timers::DueWork, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        crate::actions::timers::run_due(&self.host, self.clock.now())
    }

    #[doc = " Active installed definitions version, if any."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Store or lock failure."]
    pub fn active_definitions_version(&self) -> Result<Option<u64>, Refusal> {
        self.host.active_definitions_version()
    }

    #[doc = " Current committed ledger head sequence number, if readable."]
    #[must_use]
    pub fn head_commit_seq(&self) -> Option<u64> {
        self.host
            .cell()
            .ok()
            .and_then(|cell| cell.owner().read().head_commit_seq().ok())
    }

    #[doc = " Active definitions version once anything beyond boot provisioning is installed."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Store or lock failure."]
    pub fn installed_app_definitions_version(&self) -> Result<Option<u64>, Refusal> {
        Ok(self
            .active_definitions_version()?
            .filter(|version| *version > PROVISIONED_DEFINITIONS_VERSION))
    }

    #[doc = " Refresh compiled policy rules from the active definitions in the store,"]
    #[doc = " reusing or interning the process-wide content-addressed [`CompiledPack`]."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Store or lock failure."]
    pub fn refresh_policies(&self) -> Result<(), Refusal> {
        let cell = self.host.cell()?;
        if let Some(pack) = intern_active_pack(cell.owner()) {
            self.policy.set_snapshot(pack.policy_snapshot())?;
            self.host.set_compiled_pack(Some(pack));
            return Ok(());
        }
        self.host.set_compiled_pack(None);
        self.policy.refresh(cell.owner())
    }

    #[doc = " Release tenant-private transient caches and shrink SQLite memory"]
    #[doc = " (`PRAGMA shrink_memory`) on idle or actor sleep transitions."]
    pub fn shrink_memory(&self) {
        self.host.shrink_memory();
    }

    #[doc = " `GET /v1/defs` / `GET /v1/definitions`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, authorization, or store refusal."]
    pub fn get_defs(
        &self,
        query: &DefinitionsQuery,
        actor: Option<&LocalActor>,
    ) -> Result<DefsResponse, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        with_actor(actor, || get_defs(&self.host, query, actor_id))
    }

    #[doc = " `POST /v1/cell/definitions:plan`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, authorization, checker, or live-law refusal."]
    pub fn plan_definitions(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<DefinitionsPlan, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        with_actor(actor, || {
            plan_definitions(&self.host, scope, actor_id, body)
        })
    }

    #[doc = " `POST /v1/cell/definitions:apply`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, authorization, checker, version conflict, or live-law refusal."]
    pub fn apply_definitions(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<DefinitionsApplied, Refusal> {
        let _epoch = self.definitions_epoch.write().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        let now_ms = self.clock_ms();
        let applied = with_actor(actor, || {
            apply_definitions_internal(&self.host, scope, actor_id, body, now_ms, true)
        })?;
        self.refresh_policies()?;
        Ok(applied)
    }

    #[doc = " `GET /v1/objects/{type}/{id}`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, authorization, or not-found refusal."]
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
            get_queried_object(&self.host, scope, actor_id, object_type, id, &access)
        })
    }

    #[doc = " `GET /v1/objects/{type}`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, authorization, or invalid-query refusal."]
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
            get_object_query(&self.host, scope, actor_id, object_type, query, &access)
        })
    }

    #[doc = " `GET /v1/views/{viewId}`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, authorization, or view execution refusal."]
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

    #[doc = " `GET /v1/labels`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, authorization, or store refusal."]
    pub fn get_labels(
        &self,
        query: &LabelsQuery,
        actor: Option<&LocalActor>,
    ) -> Result<NornLabelsCatalog, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        with_actor(actor, || get_labels(&self.host, query, actor_id))
    }

    #[doc = " `POST /v1/issues/report`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, authorization, validation, receipt-binding, rate-limit, or store refusal."]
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

    #[doc = " `GET /v1/issues`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, authorization, query-validation, or store refusal."]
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

    #[doc = " `GET /v1/issues/{id}`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, authorization, not-found, or store refusal."]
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

    #[doc = " `POST /v1/objects/{type}/{id}:reveal`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, authorization, or reveal refusal."]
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
        with_actor(actor, || {
            reveal(
                &self.host,
                scope,
                actor_id,
                (object_type, id),
                request,
                &access,
            )
        })
    }

    #[doc = " Dispatch a v2 action request (`/v2/actions/{id}[/capability|preflight|definitions|snapshot]`)."]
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

    #[doc = " Execute the same installed action as HTTP and return its typed receipt."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns the original scoped authorization, input or kernel refusal."]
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
                if let Some(hosted) = crate::actions::v2::pinned(&self.host)? {
                    return crate::actions::v2::native::call_pinned(
                        &self.host,
                        &hosted,
                        actor_id,
                        action_id,
                        body,
                        self.clock_ms(),
                        query.version,
                    )
                    .map(ActionAnswer::Receipt);
                }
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

    #[doc = " Dispatch a transport-free HTTP request through the unified v2 host router."]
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
                        json!({ "ready": true, "definitionsVersion": version }).to_string(),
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
            return if method == "POST" {
                encode_json_result(self.apply_definitions(scope, actor, &req.body))
            } else {
                HttpResponse::method_not_allowed("POST")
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
        if let Some(raw_view) = path.strip_prefix(VIEW_PREFIX) {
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
        if let Some(rest) = path.strip_prefix("/v1/objects/") {
            return self.dispatch_objects(method, rest, scope, params, actor, &req.body);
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
        let result = with_actor(actor, || {
            authorize(&self.policy, self.host.scope(), scope, actor_id)?;
            let admitted = admit_submission(base, self.host.scope(), body)?;
            replay(&self.host, base, &admitted)
        });
        encode_json_result(result)
    }

    fn dispatch_objects(
        &self,
        method: &str,
        rest: &str,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> HttpResponse {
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
                };
                match self.query_objects(scope, actor, &object_type, &query) {
                    Ok(page) => HttpResponse::disclosed(&page),
                    Err(refusal) => HttpResponse::refusal(&refusal),
                }
            }
            [raw_type, raw_id] if !raw_type.is_empty() && !raw_id.is_empty() => {
                if let Some(raw_reveal_id) = raw_id.strip_suffix(":reveal") {
                    return self.dispatch_reveal(
                        method,
                        scope,
                        actor,
                        raw_type,
                        raw_reveal_id,
                        body,
                    );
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
                match self.get_object(scope, actor, &object_type, &id) {
                    Ok(doc) => HttpResponse::disclosed(&doc),
                    Err(refusal) => HttpResponse::refusal(&refusal),
                }
            }
            [raw_type, raw_id, "reveal"] if !raw_type.is_empty() && !raw_id.is_empty() => {
                self.dispatch_reveal(method, scope, actor, raw_type, raw_id, body)
            }
            _ => HttpResponse::refusal(&Refusal::new(
                StatusCode::NOT_FOUND,
                "route.not_found",
                "unknown object route",
                "expected /v1/objects/{type}[/{id}[:reveal]]",
            )),
        }
    }

    fn dispatch_reveal(
        &self,
        method: &str,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        raw_type: &str,
        raw_id: &str,
        body: &str,
    ) -> HttpResponse {
        if method != "POST" {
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
        let req: NornRevealRequest = match serde_json::from_str(body) {
            Ok(r) => r,
            Err(err) => return HttpResponse::refusal(&Refusal::invalid(err.to_string())),
        };
        encode_json_result(self.reveal(scope, actor, &object_type, &id, &req))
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
        let mut session = match crate::mcp::Session::new(vec![tool], &binding) {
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
    #[doc = " Boot an in-memory native cell runtime."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, store, or definition admission failure."]
    pub fn open_in_memory(
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
    ) -> Result<Self, Refusal> {
        let engine = norn_cell::engine::NativeEngine::open_in_memory().map_err(Refusal::host)?;
        Self::open_engine(engine, scope, clock_ms, packs, None)
    }

    #[doc = " Boot or reopen a file-backed native cell runtime."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, store, or definition admission failure."]
    pub fn open_file(
        db_path: &std::path::Path,
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
    ) -> Result<Self, Refusal> {
        let engine =
            norn_cell::engine::NativeEngine::open(db_path, norn_cell::StoreOptions::default())
                .map_err(Refusal::host)?;
        Self::open_engine(engine, scope, clock_ms, packs, None)
    }

    #[doc = " Boot or reopen a WAL-mode durable native cell runtime."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, store, or definition admission failure."]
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
        let engine =
            norn_cell::engine::NativeEngine::open(db_path, options).map_err(Refusal::host)?;
        Self::open_engine(engine, scope, clock_ms, packs, None)
    }

    #[doc = " Boot or reopen a sealed WAL-mode durable native cell runtime."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, seal, store, or definition admission failure."]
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
        let engine =
            norn_cell::engine::NativeEngine::open(db_path, options).map_err(Refusal::host)?;
        Self::open_engine(engine, scope, clock_ms, packs, Some(policy))
    }

    #[doc = " Perform an online SQLite backup from `source` to `target`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns a host refusal if the SQLite backup fails."]
    pub fn backup_file(source: &std::path::Path, target: &std::path::Path) -> Result<(), Refusal> {
        let engine =
            norn_cell::engine::NativeEngine::open_read_only(source).map_err(Refusal::host)?;
        engine.backup_to_file(target).map_err(Refusal::host)
    }

    #[doc = " Fold the WAL into the main database file and truncate it."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns a host refusal on checkpoint failure."]
    pub fn checkpoint_wal(&self) -> Result<(), Refusal> {
        self.checkpoint_wal_truncate().map(|_stats| ())
    }

    #[doc = " Run a non-blocking `PASSIVE` WAL checkpoint while the server is live,"]
    #[doc = " holding only a shared definitions-epoch read lock so concurrent readers"]
    #[doc = " and writers are not stalled by an exclusive epoch barrier."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns a host refusal on open transaction or `SQLite` failure."]
    pub fn checkpoint_wal_passive(&self) -> Result<norn_cell::WalCheckpoint, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let cell = self.host.cell()?;
        cell.owner().checkpoint_wal_passive().map_err(Refusal::host)
    }

    #[doc = " Fold the write-ahead log into the main database file and truncate it,"]
    #[doc = " returning the post-checkpoint WAL frame counts."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns a host refusal on open transaction, blocking reader, or `SQLite` failure."]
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

#[doc = " Percent-decode a URL path segment without converting `+` into space."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Invalid percent escape or non-UTF-8 byte sequence."]
pub fn percent_decode_path(raw: &str) -> Result<String, String> {
    percent_decode(raw, false)
}

#[doc = " Percent-decode a URL query component (converting `+` to space)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Invalid percent escape or non-UTF-8 byte sequence."]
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

#[doc = " Parse an HTTP query string into a key-value map."]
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
