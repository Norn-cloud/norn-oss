//! QUESTION-STEP-1 end-to-end integration tests through the DO fetch dispatch:
//! generic read-only `norn.question@1` perform steps in flows with
//! `RequiredSources` freshness enforcement, `PRIVACY-1`/`PRIVACY-3`/
//! `PRIVACY-4` disclosure/markings refusal, `STEP-PIN-1` pin verification and
//! run-start drift detection, and no authority escalation from prior deciders.

use crate::hosted::request as http_request;
use crate::hosted::root;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use crate::governed::GovernedCommit as _;
use norn_api::analytics_routes::{
    EngineAnswer, EngineCall, ExportQuery, Transport, export_objects, profile_objects,
};
use norn_api::authz::{AccessRequest, Authorizer, Operation, ReadCapability, ReadRequest};
use norn_api::definition_routes::DefinitionKinds;
use norn_api::flow_question::question_step_codes;
use norn_api::host::DevHost;
use norn_api::object_routes::ObjectAccess;
use norn_api::refusal::Refusal;
use norn_api::scope::{CellScope, ScopeQuery};
use norn_api::timers::{DueWork, next_due};
use norn_cell::analytics::{
    AnalyticalEngineId, EngineCapabilities, FrontierResponse, ProfileRequest, ProfileResponse,
    ReadSnapshot, SnapshotProvenance, Source,
};
use norn_cell::compute::{ALL_MEMBERS, Freshness};
use norn_cell::engine::NativeEngine;
use norn_cell::flow_run::RunStarter;
use norn_cell::{
    CellStore, CommitBatch, FactWriteRow, InstalledDefinitionInput, LinkChange, MAIN_WORLD, Model,
    ObjectRecord, StoreOptions,
};
use norn_cell_do::connect::Connect;
use norn_cell_do::policy::{CallerSlot, DEMO_GRANTS, ReadPolicy, collection_access};
use norn_cell_do::principal::{FIXTURE_ROLES, FixturePrincipals};
use norn_cell_do::questions::DerivedQuestions;
use norn_cell_do::run_due_with_runtime;
use norn_cell_do::server::{self, Response};
use norn_cell_do::tenant::{Served, Tenant};
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use norn_kernel::authz::{
    self, ActorKind, AuthzSchema, CapabilityGrant, Pdp, PdpDecision, ResourceInput, ScopeKey,
};
use norn_kernel::{
    ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest, FactKey,
};
use norn_testkit::expect_test::expect;
use serde_json::{Value, json};

const SCOPE: &str = "orgId=org_demo&environmentId=dev";
const ADMIN: Option<&str> = Some("Bearer fixture:admin@demo");
const MEMBER: Option<&str> = Some("Bearer fixture:member@demo");
/// Starts runs and reads its own run object, but is denied read access on
/// `canon.OrderLine` (the question's grain).
const BLIND: Option<&str> = Some("Bearer fixture:blind@demo");
/// Holds Population (not Values) on `canon.OrderLine`, and Population+Values on
/// Run objects.
const PARTIAL: Option<&str> = Some("Bearer fixture:partial@demo");
/// Holds collection-level Population+Values on `canon.OrderLine` and full Run
/// permissions, but is denied row-level (`ALL_MEMBERS`/row) access on
/// `canon.OrderLine`.
const ROW_BLIND: Option<&str> = Some("Bearer fixture:row_blind@demo");
/// Holds collection-level and synthetic `ALL_MEMBERS` `read()` clearance on
/// `canon.OrderLine` plus full Run permissions, but `read_unconditional()`
/// returns `false` on `canon.OrderLine` (row-conditional policy).
const ROW_CONDITIONAL: Option<&str> = Some("Bearer fixture:row_cond@demo");
/// Holds `canon.OrderLine` and Run grants, but is denied read access on
/// `canon.Delivery` (used to verify per-run isolation from later unrelated runs).
const ORDER_ONLY: Option<&str> = Some("Bearer fixture:order_only@demo");
/// Holds `admin` role (eligible to decide `ask_review` on `ops.decide_then_question`)
/// and direct Run grants, but is denied read access on `canon.OrderLine`.
const BLIND_ADMIN: Option<&str> = Some("Bearer fixture:blind_admin@demo");
/// Holds `Population + Values` on `demo.BaseOrder` and Run types, but is denied
/// read access on concrete subtypes `demo.SecretOrder` and `demo.TimedOrder`.
const BASE_ONLY: Option<&str> = Some("Bearer fixture:base_only@demo");

const TEST_FIXTURES: &[(&str, &[&str])] = &[
    ("admin@demo", &["admin"]),
    ("member@demo", &["member"]),
    ("blind@demo", &["member"]),
    ("partial@demo", &["member"]),
    ("row_blind@demo", &["member"]),
    ("row_cond@demo", &["member"]),
    ("order_only@demo", &["member"]),
    ("blind_admin@demo", &["admin"]),
    ("base_only@demo", &["member"]),
];

const T0: u64 = 1_794_484_800_000;
const T0_SECS: u64 = T0 / 1_000;
const SANDBOX_HOSTS: &str = "erpnext.example";
const GUARD_RUN: &str = "ops.QuestionGuardRun";
const TRANSITIVE_RUN: &str = "ops.TransitiveGuardRun";
const QUESTION_ID: &str = "freshness.order_line_qty";
const RUN_A_QUESTION_ID: &str = "freshness.run_a_weight";
const GUARD_FLOW_ID: &str = "ops.question_guard";
const TRANSITIVE_FLOW_ID: &str = "ops.transitive_guard";
const DECIDE_FLOW_ID: &str = "ops.decide_then_question";
const TIMER_FLOW_ID: &str = "ops.timer_question_guard";
const MELT: &str = "constitution.Melt";
const MELT_ACTION: &str = "constitution.melt.convert";

const QUESTION_GUARD_IR: &str =
    include_str!("../../../tools/norn-ts/fixtures/flows/question-guard.ir.json");
const DECIDE_THEN_QUESTION_IR: &str =
    include_str!("../../../tools/norn-ts/fixtures/flows/decide-then-question.ir.json");
const TIMER_QUESTION_GUARD_IR: &str =
    include_str!("../../../tools/norn-ts/fixtures/flows/timer-question-guard.ir.json");

const ERPNEXT_CONFIG: &str = r#"[
  {"id": "erpnext.rest", "system": "erpnext", "label": "ERPNext REST",
   "connector": "erpnext.rest.connector", "mapping": "erpnext.rest.mapping",
   "instance": "sandbox", "baseUrl": "http://erpnext.example:8000",
   "orgId": "org_demo", "environmentId": "dev", "secretRefs": ["erpnext_rest_token"],
   "headers": {"X-Frappe-Site-Name": "frontend"}}
]"#;

const ERPNEXT_ALT_CONFIG: &str = r#"[
  {"id": "erpnext.rest", "system": "erpnext", "label": "ERPNext REST",
   "connector": "erpnext.alt.connector", "mapping": "erpnext.rest.mapping",
   "instance": "sandbox", "baseUrl": "http://erpnext.example:8000",
   "orgId": "org_demo", "environmentId": "dev", "secretRefs": ["erpnext_rest_token"],
   "headers": {"X-Frappe-Site-Name": "frontend"}}
]"#;

#[allow(
    clippy::expect_used,
    reason = "integration test fixture and assertions"
)]
fn load_artifact(path: &str) -> ArtifactEnvelope {
    serde_json::from_str(&std::fs::read_to_string(root().join(path)).expect(path)).expect(path)
}

fn scope_key() -> ScopeKey {
    norn_cell_do::policy::scope_key(&crate::hosted::scope("org_demo", "dev"))
}

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn catalog_artifacts(with_erpnext: bool, with_markings: bool) -> Vec<ArtifactEnvelope> {
    let systems: &[&str] = if with_erpnext { &["erpnext"] } else { &[] };
    let mut set = crate::source_freshness::tests::catalog_artifacts(systems);
    if with_markings {
        set.push(load_artifact(
            "registry/privacy/artifacts/privacy.markings.entity.json",
        ));
    }
    let constitution: Value = serde_json::from_str(include_str!(
        "../../norn-cell/tests/fixtures/constitution.json"
    ))
    .expect("constitution fixture");
    for doc in constitution["withLoss"].as_array().unwrap() {
        let envelope: ArtifactEnvelope = serde_json::from_value(doc.clone()).expect("melt");
        set.push(envelope);
    }
    set
}

/// `ReadPolicy` extended with Cedar action grants for `constitution.melt.convert`
/// and a per-subject read denial on `canon.OrderLine` for `blind@demo`.
struct QuestionTestPolicy {
    reads: ReadPolicy,
    action_pdp: Pdp,
    caller: Arc<CallerSlot>,
}

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
impl QuestionTestPolicy {
    fn compile(store: &CellStore<NativeEngine>, scope: &CellScope) -> Self {
        let reads =
            ReadPolicy::compile(store.model().object_types(), scope, &DEMO_GRANTS).expect("reads");
        let caller = reads.caller();
        let types: Vec<_> = store
            .model()
            .object_types()
            .filter(|object_type| object_type.name.as_str() == MELT)
            .cloned()
            .collect();
        let interfaces: Vec<_> = store.model().interfaces().cloned().collect();
        let constitution: Value = serde_json::from_str(include_str!(
            "../../norn-cell/tests/fixtures/constitution.json"
        ))
        .expect("constitution");
        let action: norn_ir::ActionRoot =
            serde_json::from_value(constitution["withLoss"][2]["payload"].clone()).unwrap();
        let projection = norn_projections::project_cedar_schema(
            &types,
            &interfaces,
            std::slice::from_ref(&action),
        );
        let host = norn_projections::project_host_access_schema(&types);
        let schema =
            AuthzSchema::from_projected_cedarschema_fragments(&[&projection.schema, &host])
                .expect("schema");
        let access: norn_ir::access::AccessIr = serde_json::from_value(json!({
            "accessVersion": "0.1",
            "policyId": "test.question.steps",
            "rules": [
                {"ruleId": "convert", "actions": [MELT_ACTION], "resourceType": MELT,
                 "scope": {"dimensions": ["org", "environment"]}, "allOf": []},
                {"ruleId": "read_melt", "actions": ["norn.read"], "resourceType": MELT,
                 "scope": {"dimensions": ["org", "environment"]}, "allOf": []}
            ]
        }))
        .unwrap();
        let grants: Vec<CapabilityGrant> = ["admin@demo", "member@demo"]
            .into_iter()
            .map(|subject| CapabilityGrant {
                subject_id: subject.into(),
                actor_kind: ActorKind::User,
                agent_session_id: None,
                scope: Some(scope_key()),
                capabilities: vec![MELT_ACTION.into(), "norn.read".into()],
                binding: None,
            })
            .collect();
        let action_pdp = Pdp::new(authz::compile(&schema, &access).unwrap(), &grants).unwrap();
        Self {
            reads,
            action_pdp,
            caller,
        }
    }

    fn decide_action(
        &self,
        action: &str,
        target: &FactKey,
        denial: ActionDenial,
    ) -> Result<(), ActionDenial> {
        let Some(caller) = self.caller.current().filter(|c| !c.roles.is_empty()) else {
            return Err(denial);
        };
        let req = authz::AccessRequest::new(
            &authz::VerifiedPrincipal::new(
                caller.subject_id,
                ActorKind::User,
                None,
                caller.roles,
                BTreeMap::new(),
            ),
            Some(scope_key()),
            action,
            action,
            ResourceInput {
                object_type: target.object_type.as_str().into(),
                id: target.key.clone(),
                scope: scope_key(),
                attributes: BTreeMap::new(),
            },
            BTreeMap::new(),
            authz::Binding::Unbound(authz::UnboundProfile::HostedAction),
        );
        match self.action_pdp.decide(&req) {
            PdpDecision::Allow => Ok(()),
            PdpDecision::Deny(_) => Err(denial),
        }
    }
}

impl Authorizer for QuestionTestPolicy {
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        if matches!(request.operation, Operation::CallAction(_)) && request.actor.is_some() {
            return Ok(());
        }
        self.reads.authorize(request)
    }

    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        if let Some(current) = self.caller.current() {
            let ty = request.access.resource().object_type.as_str();
            if ty == "ops.run_summary" || ty == "ops.base_run_summary" {
                return Ok(());
            }
            if ty == "canon.OrderLine"
                && (current.subject_id == "blind@demo"
                    || current.subject_id == "blind_admin@demo"
                    || (current.subject_id == "partial@demo"
                        && request.capability == ReadCapability::Values)
                    || (current.subject_id == "row_blind@demo"
                        && request.access.resource().id != "canon.OrderLine"))
            {
                return Err(norn_api::authz::read_denied());
            }
            if ty == "demo.Event"
                && (current.subject_id == "blind@demo"
                    || (current.subject_id == "partial@demo"
                        && request.capability == ReadCapability::Values)
                    || (current.subject_id == "row_blind@demo"
                        && request.access.resource().id != "demo.Event"))
            {
                return Err(norn_api::authz::read_denied());
            }
            if ty == "canon.Delivery" && current.subject_id == "order_only@demo" {
                return Err(norn_api::authz::read_denied());
            }
            if ty == "demo.SecretOrder" && current.subject_id == "base_only@demo" {
                return Err(norn_api::authz::read_denied());
            }
            if ty == "demo.TimedOrder"
                && (current.subject_id == "base_only@demo"
                    || (current.subject_id == "partial@demo"
                        && request.capability == ReadCapability::Values)
                    || (current.subject_id == "row_blind@demo"
                        && request.access.resource().id != "demo.TimedOrder"))
            {
                return Err(norn_api::authz::read_denied());
            }
        }
        self.reads.read(request)
    }

    fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
        let subject = request.access.principal().subject_id.as_str();
        let ty = request.access.resource().object_type.as_str();
        if subject == "row_cond@demo" && ty == "canon.OrderLine" {
            return false;
        }
        if subject == "row_blind@demo"
            && matches!(ty, "canon.OrderLine" | "demo.Event" | "demo.TimedOrder")
        {
            return false;
        }
        self.read(request).is_ok()
    }

    fn model_changed(&self, object_types: &[norn_ir::ObjectTypeDef]) {
        self.reads.model_changed(object_types);
    }

    fn admits_model(&self, object_types: &[norn_ir::ObjectTypeDef]) -> Result<(), Refusal> {
        self.reads.admits_model(object_types)
    }

    fn verified_principal(&self, actor: &str) -> Option<RunStarter> {
        self.reads.verified_principal(actor)
    }

    fn action(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.decide_action(
            &request.action.action_id,
            request.target,
            ActionDenial::Forbidden {
                reason: norn_api::refusal::codes::AUTHZ_DENIED.into(),
            },
        )
    }

    fn action_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.decide_action("norn.read", request.target, ActionDenial::Invisible)
    }

    fn action_read_type(
        &self,
        request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        self.decide_action(
            "norn.read",
            &FactKey::new(request.object_type.as_str(), "collection"),
            ActionDenial::Invisible,
        )
    }
}

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test fixture and assertions"
)]
fn commit_marked_order_line(
    store: &mut CellStore<NativeEngine>,
    scope: &CellScope,
    logical_time: u64,
) {
    crate::source_freshness::tests::commit_order_line(
        store,
        scope,
        logical_time,
        "order-marked-1",
        "42",
        vec![
            RuntimeValue::from_json(json!({
                "type": "observation.recorded",
                "mapped": [{
                    "objectType": "canon.OrderLine",
                    "key": "order-marked-1",
                    "propertyProvenance": {
                        "quantity": { "markings": ["pii.contact"] }
                    }
                }]
            }))
            .unwrap(),
        ],
    );
}

#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn make_guard_flow_measurable(artifacts: &mut [Value], run_type: &str) {
    let props = artifacts[0]["payload"]["objectType"]["properties"]
        .as_array_mut()
        .unwrap();
    props.push(json!({
        "id": "occurred_at",
        "type": { "kind": "timestamp", "timezone": "utc" }
    }));
    props.push(json!({
        "id": "weight",
        "type": {
            "kind": "decimal",
            "scale": 2,
            "additivity": { "kind": "additive" }
        }
    }));
    let rule = &mut artifacts[1]["payload"];
    rule["inputSchema"]["properties"]["slice"]["properties"]["run"]["properties"]["occurred_at"] =
        json!({ "type": "string" });
    rule["inputSchema"]["properties"]["slice"]["properties"]["run"]["properties"]["weight"] =
        json!({ "type": "number" });
    rule["outputSchema"]["properties"]["facts"]["items"]["properties"]["values"]["properties"]["occurred_at"] =
        json!({ "type": "string" });
    rule["outputSchema"]["properties"]["facts"]["items"]["properties"]["values"]["properties"]["weight"] =
        json!({ "type": "number" });
    let rules = rule["graph"]["nodes"][1]["content"]["rules"]
        .as_array_mut()
        .unwrap();
    let start_row = rules
        .iter_mut()
        .find(|entry| entry["_id"] == "started/start/1")
        .unwrap();
    start_row["o_facts"] = json!(
        "[{op: 'create', objectType: 'ops.QuestionGuardRun', key: event.runId, values: {run_id: event.runId, status: 'started', occurred_at: '2026-08-06T12:00:00Z', weight: 1}}, {op: 'transition', objectType: 'ops.QuestionGuardRun', key: event.runId, lifecycle: 'status', transition: 'to_awaiting_perform_check_question'}]"
            .replace(GUARD_RUN, run_type)
    );
}

#[allow(
    clippy::expect_used,
    reason = "reopen SQLite store under its active installed model"
)]
fn open_store_with_active_model(db_path: &std::path::Path) -> CellStore<NativeEngine> {
    let engine = NativeEngine::open(db_path, StoreOptions::default()).expect("open engine");
    let active = CellStore::read_active_definitions(&engine)
        .expect("read active definitions")
        .expect("installed definitions");
    let artifacts = norn_api::kernel_set::retained_artifacts(&active.canonical_set)
        .expect("retained artifacts");
    let model = norn_api::kernel_set::serving_model_installed(&artifacts, &active.model_hash)
        .expect("serving model");
    CellStore::from_engine(engine, model).expect("reopen store")
}

struct QuestionFixture<'a> {
    id: &'a str,
    grain: &'a str,
    metric: &'a str,
    group_by: Value,
    window: Value,
    max_age_ms: u64,
    expected_version: Option<u64>,
    filter: Option<Value>,
}

struct QuestionCell {
    host: DevHost<NativeEngine>,
    principals: FixturePrincipals,
    caller: Arc<CallerSlot>,
    derived: DerivedQuestions,
    kinds: DefinitionKinds,
    scope: CellScope,
}

#[derive(Clone, Copy)]
enum ConfiguredDrift {
    AddConnection,
    ReplaceConnector,
}

type PreCommitHook<'a> = &'a dyn Fn(&mut CellStore<NativeEngine>, &CellScope);

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
impl QuestionCell {
    fn open(with_erpnext: bool, with_markings: bool) -> Self {
        Self::open_with(with_erpnext, with_markings, None, &[], None)
    }

    fn with_synced_guard() -> Self {
        let cell = Self::open(true, false);
        cell.install_order_line_question(60_000, None);
        cell.install_guard_flow(None);
        cell.sync_erpnext(T0);
        cell
    }

    fn with_synced_review() -> Self {
        let cell = Self::open(true, false);
        cell.install_order_line_question(60_000, None);
        cell.install_decide_then_question_flow();
        cell.sync_erpnext(T0);
        cell
    }

    fn open_with(
        with_erpnext: bool,
        with_markings: bool,
        db_path: Option<&std::path::Path>,
        extra_artifacts: &[ArtifactEnvelope],
        pre_commit: Option<PreCommitHook<'_>>,
    ) -> Self {
        static ERPNEXT: OnceLock<(Model, InstalledDefinitionInput)> = OnceLock::new();
        let prepare = || {
            let mut artifacts = catalog_artifacts(with_erpnext, with_markings);
            artifacts.extend(extra_artifacts.iter().cloned());
            crate::source_freshness::tests::admit_and_build_install(&artifacts, 1)
        };
        let (model, input) = if with_erpnext && !with_markings && extra_artifacts.is_empty() {
            ERPNEXT.get_or_init(prepare).clone()
        } else {
            prepare()
        };
        let scope = crate::hosted::scope("org_demo", "dev");
        let mut store = match db_path {
            Some(path) => {
                CellStore::open(path, model.clone(), StoreOptions::default()).expect("store")
            }
            None => CellStore::open_in_memory(model.clone()).expect("store"),
        };
        store
            .install_definitions(model, input, Some(0), &scope.key())
            .expect("install");
        if with_markings {
            commit_marked_order_line(&mut store, &scope, T0);
        }
        if let Some(hook) = pre_commit {
            hook(&mut store, &scope);
        }
        Self::from_store(store, scope)
    }

    fn from_store(store: CellStore<NativeEngine>, scope: CellScope) -> Self {
        let policy = QuestionTestPolicy::compile(&store, &scope);
        let caller = Arc::clone(&policy.caller);
        let principals = FixturePrincipals::new(TEST_FIXTURES, Arc::clone(&caller));
        let host = DevHost::from_store(store, scope.clone(), |cmd| cmd.payload.clone())
            .expect("host")
            .with_authorizer(policy);
        let derived = DerivedQuestions::new([7; 32], scope.clone());
        let kinds = DefinitionKinds::default()
            .with_roles(["viewer", "member", "admin", "owner"])
            .with_restater(norn_api::definition_routes::checker_restatement)
            .with_builtins(norn_cell::builtin_registered);
        Self {
            host,
            principals,
            caller,
            derived,
            kinds,
            scope,
        }
    }

    fn reopen_at(db_path: &std::path::Path) -> Self {
        let scope = crate::hosted::scope("org_demo", "dev");
        let store = open_store_with_active_model(db_path);
        Self::from_store(store, scope)
    }

    fn call_at(
        &self,
        method: &str,
        path: &str,
        query: &str,
        auth: Option<&str>,
        body: &str,
        now_secs: u64,
    ) -> (u16, Value) {
        let runtime = self
            .derived
            .questions_at(&self.host, now_secs.saturating_mul(1_000))
            .expect("runtime");
        let req = http_request(method, path, query, auth, now_secs, body);
        let Response { status, body } = server::handle_all(
            &self.host,
            &self.principals,
            Some(&runtime),
            &self.kinds,
            &req,
        );
        (status, serde_json::from_str(&body).unwrap())
    }

    fn call(&self, method: &str, path: &str, auth: Option<&str>, body: &str) -> (u16, Value) {
        self.call_at(method, path, SCOPE, auth, body, T0_SECS.saturating_add(5))
    }

    fn get(&self, path: &str, auth: Option<&str>) -> (u16, Value) {
        self.call("GET", path, auth, "")
    }

    fn post(&self, path: &str, auth: Option<&str>, body: &Value) -> (u16, Value) {
        self.call("POST", path, auth, &body.to_string())
    }

    fn start(&self, flow: &str, run: &str, auth: Option<&str>) -> (u16, Value) {
        self.start_at(flow, run, auth, T0_SECS.saturating_add(5))
    }

    fn start_at(&self, flow: &str, run: &str, auth: Option<&str>, now: u64) -> (u16, Value) {
        let body = json!({ "flow": flow, "runId": run });
        self.call_at("POST", "/v1/runs", SCOPE, auth, &body.to_string(), now)
    }

    fn assert_linked_target_gate(
        &self,
        grain: &str,
        link: &str,
        denied: [(&str, Option<&str>); 3],
        admin_run: &str,
    ) {
        let metric = self.metric_name(grain, "amount", Some(link));
        self.install_august_question(
            grain,
            &metric,
            &json!({"links": [link], "property": "occurred_at"}),
        );
        self.install_guard_flow(None);

        for (run_id, starter) in denied {
            let (st, run) = self.start(GUARD_FLOW_ID, run_id, starter);
            assert_eq!(st, 201, "{run}");
            assert_eq!(
                run["state"],
                json!("failed_denied"),
                "{run_id} must settle Denied without linked target clearance: {run}"
            );
        }

        let (st, admin_run) =
            self.start_at(GUARD_FLOW_ID, admin_run, ADMIN, T0_SECS.saturating_add(6));
        assert_eq!(st, 201, "{admin_run}");
        assert_eq!(admin_run["state"], json!("completed"), "{admin_run}");
    }

    fn metric_name(&self, grain: &str, expression: &str, time_link: Option<&str>) -> String {
        let (status, doc) = self.get("/v1/questions:metrics", ADMIN);
        assert_eq!(status, 200, "{doc}");
        doc["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|metric| {
                metric["objectType"] == grain
                    && metric["expression"] == expression
                    && time_link.is_none_or(|link| metric["timeLinks"] == json!([link]))
            })
            .expect("derived metric")["name"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn install_order_line_question(&self, max_age_ms: u64, expected_version: Option<u64>) -> Value {
        self.install_order_line_question_with_filter(max_age_ms, expected_version, None)
    }

    fn install_order_line_question_with_filter(
        &self,
        max_age_ms: u64,
        expected_version: Option<u64>,
        filter: Option<Value>,
    ) -> Value {
        self.install_standard_question(
            (QUESTION_ID, "canon.OrderLine"),
            "quantity",
            "due_at",
            max_age_ms,
            expected_version,
            filter,
        )
    }

    fn install_standard_question(
        &self,
        (id, grain): (&str, &str),
        expression: &str,
        day: &str,
        max_age_ms: u64,
        expected_version: Option<u64>,
        filter: Option<Value>,
    ) -> Value {
        let metric = self.metric_name(grain, expression, None);
        let mut group_by = vec![json!({"path": {"property": day}, "grain": "day"})];
        if matches!(grain, "canon.OrderLine" | "canon.Delivery") {
            group_by.extend(
                ["unit", "currency"].map(|property| json!({"path": {"property": property}})),
            );
        }
        self.install_question(QuestionFixture {
            id,
            grain,
            metric: &metric,
            group_by: json!(group_by),
            window: json!({"start": "2026-01-01T00:00:00Z", "end": "2027-01-01T00:00:00Z"}),
            max_age_ms,
            expected_version,
            filter,
        })
    }

    fn install_august_question(&self, grain: &str, metric: &str, path: &Value) {
        self.install_question(QuestionFixture {
            id: QUESTION_ID,
            grain,
            metric,
            group_by: json!([{ "path": path, "grain": "day" }]),
            window: json!({ "start": "2026-08-01T00:00:00Z", "end": "2026-08-10T00:00:00Z" }),
            max_age_ms: 60_000,
            expected_version: None,
            filter: None,
        });
    }

    fn install_question(&self, fixture: QuestionFixture<'_>) -> Value {
        let QuestionFixture {
            id,
            grain,
            metric,
            group_by,
            window,
            max_age_ms,
            expected_version,
            filter,
        } = fixture;
        let mut payload = json!({
            "irVersion": "0.1",
            "name": id,
            "objectSet": grain,
            "calendar": "iso_utc",
            "aggregate": [{"metric": metric}],
            "groupBy": group_by,
            "window": window,
            "freshness": {"kind": "live", "maxAgeMs": max_age_ms}
        });
        if let Some(filters) = filter {
            payload["filter"] = filters;
        }
        let mut body = json!({
            "kind": "question",
            "id": id,
            "payload": payload,
        });
        if let Some(version) = expected_version {
            body["expectedVersion"] = json!(version);
        }
        let (status, installed) = self.post("/v1/definitions:install", ADMIN, &body);
        assert_eq!(status, 200, "{installed}");
        installed
    }

    fn install_run_summary(&self, id: &str, sql: &str, materialized: bool) {
        let (status, compiled) = self.post(
            "/v1/transforms:compile",
            ADMIN,
            &json!({"id": id, "title": "Run summary", "version": "0.1.0", "sql": sql}),
        );
        assert_eq!(status, 200, "{compiled}");
        assert_eq!(compiled["admitted"], true, "{compiled}");
        let mut document = compiled["artifact"].clone();
        if materialized {
            document["payload"]["maintenance"] = json!("materialized");
            document["payload"]["refresh"] = json!({"policy": "manual"});
        }
        let artifact = serde_json::from_value(document).expect("transform artifact");
        self.host
            .install_artifacts(&[artifact], T0.saturating_add(5_500))
            .expect("install transform");
    }

    fn install_flow(&self, flow_id: &str, title: &str, artifacts: &[Value]) {
        let mut body = json!({
            "kind": "flow",
            "id": flow_id,
            "payload": {
                "flow": { "id": flow_id, "version": "1.0.0", "title": title },
                "artifacts": artifacts,
            }
        });
        let (status, admitted) = self.post("/v1/definitions:admit", ADMIN, &body);
        assert_eq!(status, 200, "{admitted}");
        assert_eq!(admitted["admitted"], json!(true), "{admitted}");
        body["signoff"] = json!({ "restatementSha256": admitted["restatementSha256"] });
        let (status, installed) = self.post("/v1/definitions:install", ADMIN, &body);
        assert_eq!(status, 200, "{installed}");
    }

    fn install_guard_flow(&self, pin_expr: Option<&str>) {
        let schema = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["artifactId", "version"],
            "properties": {
                "artifactId": { "type": "string" },
                "version": { "type": "string" },
                "digest": { "type": "string" },
                "definitionsVersion": { "type": "integer" }
            }
        });
        self.install_guard_flow_with_input(pin_expr.map(|pin| ("pin", pin, schema)));
    }

    fn install_guard_flow_with_input(&self, input: Option<(&str, &str, Value)>) {
        let mut artifacts: Vec<Value> = serde_json::from_str(QUESTION_GUARD_IR).unwrap();
        if let Some((field, expression, schema)) = input {
            let rule = &mut artifacts[1]["payload"];
            let rules = rule["graph"]["nodes"][1]["content"]["rules"]
                .as_array_mut()
                .unwrap();
            let start_row = rules
                .iter_mut()
                .find(|row| row["_id"] == "started/start/1")
                .unwrap();
            start_row["o_commands"] = json!(format!(
                "[{{kind: 'perform', runId: event.runId, step: 'check_question', function: 'norn.question', functionVersion: '1', idempotencyKey: event.runId + ':check_question', attempt: 1, input: {{check_question: {{question: '{QUESTION_ID}', {field}: {expression}}}}}}}]"
            ));
            rule["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]["properties"]
                ["check_question"]["properties"][field] = schema;
        }
        self.install_flow(GUARD_FLOW_ID, "Guard a melt with a question", &artifacts);
    }

    fn install_decide_then_question_flow(&self) {
        let artifacts: Vec<Value> = serde_json::from_str(DECIDE_THEN_QUESTION_IR).unwrap();
        self.install_flow(DECIDE_FLOW_ID, "Decide then read a question", &artifacts);
    }

    fn install_timer_question_guard_flow(&self) {
        let artifacts: Vec<Value> = serde_json::from_str(TIMER_QUESTION_GUARD_IR).unwrap();
        self.install_flow(
            TIMER_FLOW_ID,
            "Sleep then guard a melt with a question",
            &artifacts,
        );
    }

    /// Install a new definitions revision that modifies only `artifact_id`
    /// (bumping its version to `new_version`), leaving the retained question
    /// and entity `model_hash` completely unchanged.
    fn upgrade_artifact_version(&self, artifact_id: &str, new_version: &str) {
        let active = self
            .host
            .active_definitions()
            .expect("active")
            .expect("installed");
        let mut artifacts =
            norn_api::kernel_set::retained_artifacts(&active.canonical_set).expect("retained");
        let target = artifacts
            .iter_mut()
            .find(|artifact| artifact.artifact_id == artifact_id)
            .expect("target artifact");
        new_version.clone_into(&mut target.version);

        let (model, input) = crate::source_freshness::tests::admit_and_build_install(
            &artifacts,
            T0.saturating_add(5_000).saturating_add(active.version),
        );
        let upgraded = self
            .host
            .install_definitions(model, input, Some(active.version))
            .expect("upgrade artifact");
        assert_eq!(
            upgraded.model_hash, active.model_hash,
            "dependency-only upgrade must keep model_hash unchanged"
        );
    }

    fn upgrade_erpnext_mapping(&self) {
        self.upgrade_artifact_version("erpnext.rest.mapping", "0.2.1");
    }

    fn install_guard_flow_storing_stale_failure(&self, measurable: bool) {
        let mut artifacts: Vec<Value> = serde_json::from_str(QUESTION_GUARD_IR).unwrap();
        let failure_schema = json!({
            "additionalProperties": false,
            "properties": {
                "_tag": { "type": "string" },
                "code": { "type": "string" },
                "freshness": { "type": "string" },
                "complete": { "type": "boolean" },
                "sources": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["_tag"],
            "type": "object"
        });
        artifacts[0]["payload"]["objectType"]["properties"][2]["type"]["schema"]["properties"]["failure"] =
            failure_schema.clone();
        artifacts[1]["payload"]["inputSchema"]["properties"]["slice"]["properties"]["run"]["properties"]
            ["slots"]["properties"]["failure"] = failure_schema.clone();
        artifacts[1]["payload"]["outputSchema"]["properties"]["facts"]["items"]["properties"]["value"]
            ["properties"]["failure"] = failure_schema;

        let rules = artifacts[1]["payload"]["graph"]["nodes"][1]["content"]["rules"]
            .as_array_mut()
            .unwrap();
        let stale_row = rules
            .iter_mut()
            .find(|entry| entry["_id"] == "awaiting_perform_check_question/failure/1")
            .unwrap();
        stale_row["o_facts"] = json!(
            "[{op: 'set', objectType: 'ops.QuestionGuardRun', key: slice.run.run_id, property: 'slots', value: {failure: event.failure}}, {op: 'transition', objectType: 'ops.QuestionGuardRun', key: slice.run.run_id, lifecycle: 'status', transition: 'to_failed_refused'}]"
        );
        if measurable {
            make_guard_flow_measurable(&mut artifacts, GUARD_RUN);
        }
        self.install_flow(GUARD_FLOW_ID, "Guard a melt with a question", &artifacts);
    }

    fn install_measurable_guard_flow(&self) {
        let mut artifacts: Vec<Value> = serde_json::from_str(QUESTION_GUARD_IR).unwrap();
        make_guard_flow_measurable(&mut artifacts, GUARD_RUN);
        self.install_flow(GUARD_FLOW_ID, "Guard a melt with a question", &artifacts);
    }

    fn install_run_a_question(&self) {
        self.install_standard_question(
            (RUN_A_QUESTION_ID, GUARD_RUN),
            "weight",
            "occurred_at",
            60_000,
            None,
            None,
        );
    }

    fn install_transitive_flow(&self) {
        let rewritten = QUESTION_GUARD_IR
            .replace("ops.QuestionGuardRun", "ops.TransitiveGuardRun")
            .replace("ops.question_guard", TRANSITIVE_FLOW_ID)
            .replace(QUESTION_ID, RUN_A_QUESTION_ID)
            .replace("'melt-7'", "'melt-8'");
        let mut artifacts: Vec<Value> = serde_json::from_str(&rewritten).unwrap();
        make_guard_flow_measurable(&mut artifacts, TRANSITIVE_RUN);
        self.install_flow(TRANSITIVE_FLOW_ID, "Read Run A transitively", &artifacts);
    }

    /// Run due work on the real production alarm/timer wake entrypoint
    /// (`norn_cell_do::run_due_with_runtime`) with NO active HTTP request in
    /// `self.caller`.
    fn run_due(&self, now_ms: u64) -> DueWork {
        assert_eq!(self.caller.current(), None);
        let runtime = self
            .derived
            .questions_at(&self.host, now_ms)
            .expect("runtime");
        run_due_with_runtime(
            &self.host,
            &self.caller,
            FIXTURE_ROLES,
            Some(&runtime),
            now_ms,
        )
        .expect("run_due_with_runtime")
    }

    fn install_delivery_question(&self, expected_version: u64) {
        self.install_standard_question(
            (QUESTION_ID, "canon.Delivery"),
            "quantity",
            "occurred_at",
            60_000,
            Some(expected_version),
            None,
        );
    }

    fn sync_erpnext(&self, now_ms: u64) {
        self.sync_erpnext_with(ERPNEXT_CONFIG, now_ms, false);
    }

    fn sync_erpnext_with(&self, config_json: &str, now_ms: u64, advance_keyset: bool) {
        let doc: Value = serde_json::from_str(
            &std::fs::read_to_string(
                root().join("fixtures/connectors/rest/erpnext.responses.json"),
            )
            .expect("responses"),
        )
        .expect("json");
        let pages: BTreeMap<String, (u16, Value)> = doc["pages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                let mut body = p["body"].clone();
                if advance_keyset
                    && let Some(rows) = body.get_mut("data").and_then(Value::as_array_mut)
                {
                    for row in rows {
                        if let Some(modified) = row.get("modified").and_then(Value::as_str) {
                            let bumped = modified.replacen("2026-", "2027-", 1);
                            row["modified"] = json!(bumped);
                        }
                    }
                }
                (
                    p["dataset"].as_str().unwrap().to_owned(),
                    (u16::try_from(p["status"].as_u64().unwrap()).unwrap(), body),
                )
            })
            .collect();
        crate::source_freshness::tests::sync_erpnext_host(
            &self.host,
            &self.scope,
            config_json,
            now_ms,
            pages,
        );
    }

    fn melt_status(&self) -> u16 {
        self.get("/v1/objects/constitution.Melt/melt-7", ADMIN).0
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GuardOutcome {
    Denied,
    Stale,
    Converted,
}

#[derive(Default)]
struct GuardModel {
    last_sync: Option<u64>,
    converted: bool,
}

impl GuardModel {
    fn start(&mut self, now: u64, can_read: bool) -> GuardOutcome {
        if !can_read {
            return GuardOutcome::Denied;
        }
        if self
            .last_sync
            .is_none_or(|synced| now.saturating_sub(synced) > 60)
        {
            return GuardOutcome::Stale;
        }
        self.converted = true;
        GuardOutcome::Converted
    }
}

#[test]
#[allow(
    clippy::expect_used,
    reason = "each generated case copies the installed fixture"
)]
fn question_guard_follows_the_sync_and_authority_model() {
    let directory = tempfile::tempdir().expect("fixture directory");
    let seed_path = directory.path().join("seed.sqlite");
    {
        let cell = QuestionCell::open_with(true, false, Some(&seed_path), &[], None);
        cell.install_order_line_question(60_000, None);
        cell.install_guard_flow(None);
    }
    crate::hosted::assert_hegel(2, |tc| {
        use norn_testkit::hegel::generators::integers;

        let case = tempfile::tempdir_in(directory.path()).expect("case directory");
        let path = case.path().join("cell.sqlite");
        std::fs::copy(&seed_path, &path).expect("copy installed question and flow");
        let cell = QuestionCell::reopen_at(&path);
        let fresh = tc.draw(integers::<u64>().min_value(5).max_value(59));
        let stale = tc.draw(integers::<u64>().min_value(61).max_value(180));
        let resync = stale.saturating_add(1);

        let mut model = GuardModel::default();
        for (run_id, age, can_read, sync) in [
            ("unsynced", 5, true, None),
            ("current-blind", fresh, false, Some(0_u64)),
            ("aged-blind", stale, false, None),
            ("aged", stale, true, None),
            (
                "refreshed",
                resync.saturating_add(fresh),
                true,
                Some(resync),
            ),
        ] {
            if let Some(at) = sync {
                let ms = T0.saturating_add(at.saturating_mul(1_000));
                cell.sync_erpnext_with(ERPNEXT_CONFIG, ms, model.last_sync.is_some());
                model.last_sync = Some(at);
            }
            let expected = model.start(age, can_read);
            let caller = if can_read { ADMIN } else { BLIND };
            assert_guard_settlement(&cell, run_id, T0_SECS.saturating_add(age), caller, expected);
            assert_eq!(
                cell.melt_status(),
                if model.converted { 200 } else { 404 },
                "{run_id}"
            );
            assert_eq!(cell.caller.current(), None);
        }
    });
}

fn assert_guard_settlement(
    cell: &QuestionCell,
    run_id: &str,
    now: u64,
    caller: Option<&str>,
    expected: GuardOutcome,
) {
    let (status, run) = cell.start_at(GUARD_FLOW_ID, run_id, caller, now);
    assert_eq!(status, 201, "{run_id}: {run}");
    let state = if expected == GuardOutcome::Denied {
        "failed_denied"
    } else {
        "completed"
    };
    assert_eq!(run.get("state"), Some(&json!(state)), "{run_id}: {run}");
    assert_eq!(run.get("terminal"), Some(&json!(true)), "{run_id}: {run}");
    let path = format!("/v1/objects/{GUARD_RUN}/{run_id}");
    let (status, object) = cell.call_at("GET", &path, SCOPE, caller, "", now);
    assert_eq!(status, 200, "{run_id}: {object}");
    match expected {
        GuardOutcome::Denied => {
            assert_eq!(
                object.pointer("/values/slots/failure"),
                Some(&json!({"_tag": "Denied"}))
            );
            assert!(
                object.pointer("/values/slots/bindings").is_none(),
                "{object}"
            );
        }
        GuardOutcome::Stale | GuardOutcome::Converted => {
            let outcome = if expected == GuardOutcome::Stale {
                "withheld_stale"
            } else {
                "converted"
            };
            assert_eq!(
                object.pointer("/values/slots/result/outcome"),
                Some(&json!(outcome)),
                "{object}"
            );
        }
    }
    if expected == GuardOutcome::Converted {
        assert!(
            object
                .pointer("/values/slots/result/queryPin")
                .and_then(Value::as_str)
                .is_some_and(|pin| !pin.is_empty()),
            "{object}"
        );
        assert_guard_reader_clearance(cell, run_id, now);
    }
}

fn assert_guard_reader_clearance(cell: &QuestionCell, run: &str, now: u64) {
    let path = format!("/v1/objects/{GUARD_RUN}/{run}");
    for (auth, expected) in [(BLIND, 404), (PARTIAL, 200)] {
        let (status, object) = cell.call_at("GET", &path, SCOPE, auth, "", now);
        assert_eq!(status, expected, "{object}");
        if expected == 200 {
            assert_object_is_withheld(&object);
        }
        let (status, history) =
            cell.call_at("GET", &format!("{path}/history"), SCOPE, auth, "", now);
        assert_eq!(status, 404, "{history}");
    }
    assert_list_hides_run(cell, GUARD_RUN, run, BLIND);
}

fn assert_object_is_withheld(object: &Value) {
    assert_eq!(object.get("withheld"), Some(&json!(true)), "{object}");
    assert!(object.get("values").is_none_or(Value::is_null), "{object}");
}

fn assert_list_hides_run(cell: &QuestionCell, grain: &str, run: &str, auth: Option<&str>) {
    let (status, list) = cell.get(&format!("/v1/objects/{grain}"), auth);
    assert_eq!(status, 200, "{list}");
    assert!(
        list.get("records")
            .and_then(Value::as_array)
            .is_some_and(|rows| {
                rows.iter()
                    .all(|row| row.get("id").and_then(Value::as_str) != Some(run))
            }),
        "{list}"
    );
}

#[test]
fn question_guard_refuses_markings_and_mismatched_pin() {
    for (run_id, pin, state, failure) in [
        ("marked", None, "failed_denied", json!({"_tag": "Denied"})),
        (
            "pin-mismatch",
            Some("{artifactId: 'freshness.order_line_qty', version: '99'}"),
            "failed_refused",
            json!({"_tag": "Refused", "code": question_step_codes::PIN_MISMATCH}),
        ),
    ] {
        let cell = QuestionCell::open(pin.is_some(), pin.is_none());
        cell.install_order_line_question(60_000, None);
        cell.install_guard_flow(pin);
        if pin.is_some() {
            cell.sync_erpnext(T0);
        }
        assert_guard_failure(&cell, run_id, ADMIN, state, &failure);
    }
}

#[track_caller]
fn assert_guard_failure(
    cell: &QuestionCell,
    run_id: &str,
    auth: Option<&str>,
    state: &str,
    failure: &Value,
) {
    let (status, run) = cell.start(GUARD_FLOW_ID, run_id, auth);
    assert_eq!(status, 201, "{run_id}: {run}");
    assert_eq!(run.get("state"), Some(&json!(state)), "{run_id}: {run}");
    let (status, object) = cell.get(&format!("/v1/objects/ops.QuestionGuardRun/{run_id}"), auth);
    assert_eq!(status, 200, "{object}");
    assert_eq!(
        object.pointer("/values/slots/failure"),
        Some(failure),
        "{object}"
    );
    assert_eq!(cell.melt_status(), 404, "{run_id}");
}

fn assert_run_state((status, run): (u16, Value), expected_status: u16, state: &str) {
    assert_eq!(status, expected_status, "{run}");
    assert_eq!(run.get("state"), Some(&json!(state)), "{run}");
}

fn assert_parked_decide(cell: &QuestionCell, run: &str, starter: Option<&str>) {
    assert_run_state(
        cell.start(DECIDE_FLOW_ID, run, starter),
        201,
        "awaiting_perform_ask_review",
    );
}

#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn approval_path(cell: &QuestionCell, approver: Option<&str>, strict: bool) -> (String, String) {
    let (_, page) = cell.call_at(
        "GET",
        "/v1/decisions",
        &format!("{SCOPE}&state=pending"),
        approver,
        "",
        T0_SECS.saturating_add(6),
    );
    if strict {
        assert_eq!(page["total"], 1, "{page}");
    }
    let id = page["items"][0]["id"].as_str().unwrap();
    (format!("/v1/decisions/{id}:decide"), id.to_owned())
}

fn approve(cell: &QuestionCell, path: &str, approver: Option<&str>, now: u64) -> Value {
    let (status, decided) = cell.call_at(
        "POST",
        path,
        SCOPE,
        approver,
        &json!({ "choice": "approve", "idempotencyKey": "approve" }).to_string(),
        now,
    );
    assert_eq!(status, 200, "{decided}");
    decided
}

fn assert_approval_settles_definition_changed(cell: &QuestionCell, run_id: &str, strict: bool) {
    let (path, _) = approval_path(cell, ADMIN, strict);
    let decided = approve(cell, &path, ADMIN, T0_SECS.saturating_add(6));
    assert_eq!(
        decided.pointer("/run/state"),
        Some(&json!("failed_refused")),
        "{decided}"
    );
    if strict {
        assert_eq!(cell.melt_status(), 404, "{run_id}");
    }
    let (_, object) = cell.get(
        &format!("/v1/objects/ops.DecideThenQuestionRun/{run_id}"),
        ADMIN,
    );
    assert_eq!(
        object.pointer("/values/slots/failure"),
        Some(&definition_changed()),
        "{object}"
    );
}

type ParkedDrift = (
    &'static str,
    Option<fn() -> QuestionCell>,
    fn(&QuestionCell),
);

fn prepare_parked_drift(cell: &QuestionCell) {
    cell.install_order_line_question(60_000, None);
    cell.install_decide_then_question_flow();
    cell.sync_erpnext(T0);
}

/// Each pinned input independently fences a parked step when a decider wakes it.
#[test]
#[allow(
    clippy::expect_used,
    reason = "the first two cases copy the same synced fixture"
)]
fn approval_cannot_drive_a_question_after_pinned_inputs_drift() {
    let directory = tempfile::tempdir().expect("fixture directory");
    let seed_path = directory.path().join("seed.sqlite");
    {
        let cell = QuestionCell::open_with(true, false, Some(&seed_path), &[], None);
        prepare_parked_drift(&cell);
    }

    let changes: [ParkedDrift; 4] = [
        ("retained-question", None, |cell| {
            cell.install_order_line_question(30_000, Some(1));
        }),
        (
            "mapping-dependency",
            None,
            QuestionCell::upgrade_erpnext_mapping,
        ),
        ("persisted-connector", Some(bound_connector_cell), |cell| {
            cell.upgrade_artifact_version("erpnext.bound.connector", "0.1.1");
        }),
        (
            "persisted-binding",
            Some(|| {
                QuestionCell::open_with(
                    true,
                    false,
                    None,
                    std::slice::from_ref(&alt_connector()),
                    None,
                )
            }),
            rebind_to_alt_connector,
        ),
    ];
    for (case, open, drift) in changes {
        let cell = if let Some(open) = open {
            let cell = open();
            prepare_parked_drift(&cell);
            cell
        } else {
            let path = directory.path().join(format!("{case}.sqlite"));
            std::fs::copy(&seed_path, &path).expect("copy synced fixture");
            QuestionCell::reopen_at(&path)
        };
        assert_parked_decide(&cell, case, MEMBER);
        drift(&cell);
        assert_approval_settles_definition_changed(&cell, case, true);
    }
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn prior_decider_cannot_escalate_subsequent_question_step() {
    let cell = QuestionCell::with_synced_review();

    assert_parked_decide(&cell, "q-no-escalate-1", BLIND);
    let (path, _) = approval_path(&cell, ADMIN, true);
    let decided = approve(&cell, &path, ADMIN, T0_SECS.saturating_add(6));
    assert_eq!(decided["run"]["state"], json!("failed_denied"), "{decided}");
    assert_eq!(cell.melt_status(), 404);

    let (_, run_obj) = cell.get(
        "/v1/objects/ops.DecideThenQuestionRun/q-no-escalate-1",
        BLIND,
    );
    assert_eq!(
        run_obj["values"]["slots"]["failure"],
        json!({ "_tag": "Denied" }),
        "{run_obj}"
    );
    assert_eq!(cell.caller.current(), None);
}

struct TestObjectAccess;

impl ObjectAccess for TestObjectAccess {
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&ObjectRecord>,
    ) -> Result<authz::AccessRequest, Refusal> {
        let mut req = collection_access(scope, actor, capability, object_type);
        if let Some(row) = row {
            req.resource_mut().object_type.clone_from(&row.object_type);
            req.resource_mut().id.clone_from(&row.id);
        }
        Ok(req)
    }
}

struct PanicTransport;

impl Transport for PanicTransport {
    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities::of(AnalyticalEngineId::DuckDb)
    }
    fn resumed(&self) -> Option<EngineAnswer> {
        None
    }
    fn call(&self, _call: &EngineCall) -> Option<EngineAnswer> {
        None
    }
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn unsynced_source_visibility_depends_on_starter_and_reader() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_guard_flow_storing_stale_failure(false);
    for (run_id, starter, sees_source) in [("member", MEMBER, false), ("admin", ADMIN, true)] {
        let (status, run) = cell.start(GUARD_FLOW_ID, run_id, starter);
        assert_eq!(status, 201, "{run}");
        assert_eq!(run["state"], "failed_refused", "{run}");
        let (status, object) = cell.get(&format!("/v1/objects/{GUARD_RUN}/{run_id}"), starter);
        assert_eq!(status, 200, "{object}");
        let failure = &object["values"]["slots"]["failure"];
        assert_eq!(failure["_tag"], "StaleSource", "{object}");
        assert_eq!(
            !failure["sources"].as_array().unwrap().is_empty(),
            sees_source,
            "{object}"
        );
    }
    assert_run_point_read(&cell, GUARD_RUN, "admin", MEMBER, 404);
}

/// The authorized starter sees the specific override refusal. A starter
/// without Values cannot infer which admitted predicates the override collides with.
#[test]
fn question_override_refusals_respect_starter_clearance() {
    use question_step_codes::{INVALID_PARAM, UNSUPPORTED_PARAMS};

    for (field, expression, filter, code) in [
        (
            "status",
            "{status: 'cancelled'}",
            Some(json!([{
                "path": { "property": "status" }, "operator": "eq", "value": "promised"
            }])),
            INVALID_PARAM,
        ),
        ("unit", "{unit: 'g'}", None, UNSUPPORTED_PARAMS),
    ] {
        let cell = QuestionCell::open(true, false);
        cell.install_order_line_question_with_filter(60_000, None, filter);
        cell.install_guard_flow_with_input(Some((
            "params",
            expression,
            json!({
                "type": "object", "additionalProperties": false,
                "required": [field], "properties": { (field): { "type": "string" } }
            }),
        )));
        cell.sync_erpnext(T0);

        assert_guard_failure(
            &cell,
            "override-admin",
            ADMIN,
            "failed_refused",
            &json!({ "_tag": "Refused", "code": code }),
        );
        assert_guard_failure(
            &cell,
            "override-blind",
            BLIND,
            "failed_denied",
            &json!({ "_tag": "Denied" }),
        );
    }
}

#[test]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn timer_driven_question_to_action_flow_completes_on_wake_without_http_retry() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_timer_question_guard_flow();
    cell.sync_erpnext(T0);

    let start_s = T0_SECS.saturating_add(5);
    let (status, started) = cell.start_at(TIMER_FLOW_ID, "q-timer-1", ADMIN, start_s);
    assert_eq!(status, 201, "{started}");
    assert_eq!(started["state"], json!("sleeping_wait_sync"), "{started}");
    assert_eq!(started["terminal"], json!(false));
    assert_eq!(cell.melt_status(), 404);
    assert_eq!(cell.caller.current(), None);

    let due = next_due(&cell.host).expect("next_due").expect("timer due");
    assert_eq!(due, start_s.saturating_mul(1_000).saturating_add(10_000));

    // Advance clock to the timer deadline and run ONLY the background alarm
    // wake path (zero HTTP retry!).
    let work = cell.run_due(due);
    assert_eq!(work.timers, 1, "{work:#?}");
    assert!(
        work.steps >= 1,
        "question step must dispatch on wake: {work:#?}"
    );
    assert!(work.failed.is_empty(), "{work:#?}");
    assert_eq!(work.next, None, "{work:#?}");
    assert_eq!(cell.caller.current(), None);

    // Downstream action committed and run completed purely from alarm wake.
    assert_eq!(cell.melt_status(), 200);
    let (status, run_doc) = cell.get("/v1/runs/q-timer-1", ADMIN);
    assert_eq!(status, 200, "{run_doc}");
    assert_eq!(run_doc["state"], json!("completed"), "{run_doc}");
    assert_eq!(run_doc["terminal"], json!(true));

    let (status, run_obj) = cell.get("/v1/objects/ops.TimerQuestionGuardRun/q-timer-1", ADMIN);
    assert_eq!(status, 200, "{run_obj}");
    assert_eq!(
        run_obj["values"]["slots"]["result"]["outcome"],
        json!("converted"),
        "{run_obj}"
    );
    assert!(
        !run_obj["values"]["slots"]["result"]["queryPin"]
            .as_str()
            .unwrap_or_default()
            .is_empty(),
        "Answered queryPin must be populated after timer wake: {run_obj}"
    );
}

fn assert_run_question_rows(cell: &QuestionCell, id: &str, auth: Option<&str>, expected: usize) {
    let (status, answer) = cell.get(&format!("/v1/questions/{id}/answer"), auth);
    assert_eq!(status, 200, "{auth:?} {id}: {answer}");
    assert_eq!(
        answer
            .get("rows")
            .and_then(Value::as_object)
            .map(serde_json::Map::len),
        Some(expected),
        "{auth:?} {id}: {answer}"
    );
}

/// A run reading another run inherits the latter's read and source requirements.
#[test]
fn inherited_clearance_follows_transitive_question_results() {
    let next = T0_SECS.saturating_add(6);
    let object_path = "/v1/objects/ops.TransitiveGuardRun/transitive";
    let question = "test.transitive_run_count";
    for synced in [true, false] {
        let cell = QuestionCell::open(true, false);
        cell.install_order_line_question(60_000, None);
        let first_state = if synced {
            cell.install_measurable_guard_flow();
            "completed"
        } else {
            cell.install_guard_flow_storing_stale_failure(true);
            "failed_refused"
        };
        cell.install_run_a_question();
        cell.install_transitive_flow();
        if synced {
            cell.install_standard_question(
                (question, TRANSITIVE_RUN),
                "weight",
                "occurred_at",
                60_000,
                None,
                None,
            );
            cell.sync_erpnext(T0);
        }

        for (flow, run_id, now, state) in [
            (
                GUARD_FLOW_ID,
                "source-run",
                T0_SECS.saturating_add(5),
                first_state,
            ),
            (TRANSITIVE_FLOW_ID, "transitive", next, "completed"),
        ] {
            let (status, run) = cell.start_at(flow, run_id, ADMIN, now);
            assert_eq!(status, 201, "{run}");
            assert_eq!(run.get("state"), Some(&json!(state)), "{run}");
        }
        let readers: &[(&str, Option<&str>, u16)] = if synced {
            &[("blind", BLIND, 404), ("partial", PARTIAL, 200)]
        } else {
            &[("member", MEMBER, 404)]
        };
        for path in [object_path, "/v1/runs/transitive"] {
            assert_eq!(cell.get(path, ADMIN).0, 200, "{path}");
        }
        for &(label, reader, expected) in readers {
            let (status, object) = cell.get(object_path, reader);
            assert_eq!(status, expected, "{label}: {object}");
            if status == 200 {
                assert_object_is_withheld(&object);
            }
            assert_eq!(cell.get("/v1/runs/transitive", reader).0, 404, "{label}");
            assert_eq!(
                call_export(&cell, TRANSITIVE_RUN, reader)
                    .err()
                    .map(|err| err.status),
                Some(403),
                "{label}"
            );
            if synced {
                assert_run_question_rows(&cell, question, reader, 0);
            }
        }
        if synced {
            assert_list_hides_run(&cell, TRANSITIVE_RUN, "transitive", BLIND);
            assert_eq!(cell.get(&format!("{object_path}/history"), BLIND).0, 404);
            assert_run_question_rows(&cell, question, ADMIN, 1);
        }
    }
}

#[test]
fn persisted_question_clearance_matches_every_reader_route() {
    use std::fmt::Write as _;
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_measurable_guard_flow();
    cell.install_run_a_question();
    cell.sync_erpnext(T0);

    let run_id = "reader-matrix";
    let (status, run) = cell.start(GUARD_FLOW_ID, run_id, ADMIN);
    assert_eq!(status, 201, "{run}");
    assert_eq!(run.get("state"), Some(&json!("completed")), "{run}");
    assert_eq!(cell.melt_status(), 200);
    let path = format!("/v1/objects/{GUARD_RUN}/{run_id}");

    let mut routes = String::new();
    for (reader, auth, retry) in [
        ("admin", ADMIN, true),
        ("member", MEMBER, false),
        ("blind", BLIND, false),
        ("partial", PARTIAL, false),
        ("row blind", ROW_BLIND, true),
        ("row conditional", ROW_CONDITIONAL, true),
    ] {
        let (object_status, object) = cell.get(&path, auth);
        let run_status = cell.get("/v1/runs/reader-matrix", auth).0;
        if auth == PARTIAL {
            assert_object_is_withheld(&object);
        }
        assert!(writeln!(routes, "{reader}: object {object_status}, run {run_status}").is_ok());
        if retry {
            let (status, _) = cell.start_at(GUARD_FLOW_ID, run_id, auth, T0_SECS.saturating_add(6));
            assert!(writeln!(routes, "  retry {status}").is_ok());
        }
        if matches!(auth, BLIND | PARTIAL | ROW_BLIND | ROW_CONDITIONAL) {
            assert_eq!(
                cell.get(&format!("{path}/history"), auth).0,
                404,
                "{reader}"
            );
        }
        if matches!(auth, BLIND | ROW_BLIND | ROW_CONDITIONAL) {
            assert_list_hides_run(&cell, GUARD_RUN, run_id, auth);
        }
        if matches!(auth, BLIND | PARTIAL) {
            assert_eq!(
                call_export(&cell, GUARD_RUN, auth)
                    .err()
                    .map(|err| err.status),
                Some(403),
                "{reader}"
            );
            assert_run_question_rows(&cell, RUN_A_QUESTION_ID, auth, 0);
        }
    }
    assert_run_question_rows(&cell, RUN_A_QUESTION_ID, ADMIN, 1);
    expect![[r"
        admin: object 200, run 200
          retry 200
        member: object 200, run 200
        blind: object 404, run 404
        partial: object 200, run 404
        row blind: object 404, run 404
          retry 409
        row conditional: object 404, run 404
          retry 409
    "]]
    .assert_eq(&routes);
}

/// The persisted report for a connection bound to the `ERPNext` mapping.
fn connection_record(id: &str, label: &str, connector: &str) -> BTreeMap<String, RuntimeValue> {
    record(json!({
        "id": id, "system": "erpnext", "label": label, "target": "http://erpnext.example:8000",
        "auth": "api_key", "status": "ok", "last_sync_started_at": "2026-08-06T12:00:00Z",
        "last_sync_ended_at": null, "last_trigger": "manual", "watermark": "{}",
        "rows_read": 0, "rows_landed": 0, "rows_quarantined": 0, "quarantine_reasons": "{}",
        "last_error_code": null, "last_error_message": null, "connector_id": connector,
        "source_schema_id": "erpnext.rest.source", "mapping_id": "erpnext.rest.mapping",
    }))
}

#[allow(
    clippy::expect_used,
    reason = "integration test fixture and assertions"
)]
fn commit_bound_connection(store: &mut CellStore<NativeEngine>, scope: &CellScope) {
    store
        .commit(&CommitBatch {
            world: MAIN_WORLD.into(),
            scope: scope.key(),
            logical_time: T0,
            writes: vec![FactWriteRow::Put {
                object_type: "source.Connection".into(),
                key: "erpnext.bound".into(),
                values: connection_record(
                    "erpnext.bound",
                    "Bound ERPNext",
                    "erpnext.bound.connector",
                ),
            }],
            ..CommitBatch::default()
        })
        .expect("commit bound source.Connection");
}

/// A cell holding a connector artifact (`erpnext.bound.connector`) bound
/// solely through the persisted `source.Connection` record
/// [`commit_bound_connection`] writes.
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture"
)]
fn bound_connector_cell() -> QuestionCell {
    let mut extra_conn: ArtifactEnvelope =
        load_artifact("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json");
    "erpnext.bound.connector".clone_into(&mut extra_conn.artifact_id);
    "Bound connector".clone_into(&mut extra_conn.name);
    extra_conn.dependencies.clear();
    let mut payload_json =
        serde_json::to_value(extra_conn.payload.to_json_value()).expect("payload json");
    payload_json["extensions"] = json!({});
    payload_json["mappings"] = json!([]);
    extra_conn.payload = norn_ir::ArtifactPayload::from_kind_json(
        &extra_conn.kind(),
        serde_json::from_value(payload_json).expect("rewritten connector json"),
    )
    .expect("rewritten connector payload");
    QuestionCell::open_with(
        true,
        false,
        None,
        std::slice::from_ref(&extra_conn),
        Some(&commit_bound_connection),
    )
}

const TWO_ERPNEXT_CONNS: &str = r#"[
  {"id": "erpnext.rest", "system": "erpnext", "label": "ERPNext Primary",
   "connector": "erpnext.rest.connector", "mapping": "erpnext.rest.mapping",
   "instance": "primary", "baseUrl": "http://erpnext.example:8000",
   "orgId": "org_demo", "environmentId": "dev", "secretRefs": ["erpnext_rest_token"]},
  {"id": "erpnext.secondary", "system": "erpnext", "label": "ERPNext Secondary",
   "connector": "erpnext.rest.connector", "mapping": "erpnext.rest.mapping",
   "instance": "secondary", "baseUrl": "http://erpnext.example:8000",
   "orgId": "org_demo", "environmentId": "dev", "secretRefs": ["erpnext_rest_token"]}
]"#;

#[allow(
    clippy::unwrap_used,
    reason = "integration test fixture and assertions"
)]
fn serve_cell(
    tenant: &mut Tenant<NativeEngine>,
    connect: &mut Connect,
    principals: &FixturePrincipals,
    method: &str,
    path: &str,
    body: &str,
    now_ms: u64,
) -> Response {
    let now_secs = now_ms.checked_div(1_000).unwrap();
    match tenant.serve(
        Some(connect),
        principals,
        &http_request(method, path, SCOPE, ADMIN, now_secs, body),
        now_ms,
    ) {
        Served::Cell(resp) => resp,
        Served::Connect(_) => Response {
            status: 500,
            body: "unexpected connect response".to_owned(),
        },
    }
}

/// Opens the demo scope's hosted `Tenant` over the cell stored at `db`, with
/// its fixture principals and the `Connect` variables the connection configs
/// read.
#[allow(clippy::expect_used, reason = "integration test fixture")]
fn open_hosted_tenant(db: PathBuf) -> (CellScope, Tenant<NativeEngine>, FixturePrincipals, String) {
    let scope = crate::hosted::scope("org_demo", "dev");
    let tenant = Tenant::open(
        scope.clone(),
        &DEMO_GRANTS,
        Box::new(move || {
            NativeEngine::open(&db, StoreOptions::default()).map_err(|e| e.to_string())
        }),
        Some(&[7; 32]),
    )
    .expect("tenant open");
    let principals = FixturePrincipals::new(TEST_FIXTURES, tenant.caller());
    let vars = json!({
        "NORN_SECRET_ERPNEXT_REST_TOKEN": "key:secret",
        "NORN_SOURCE_ALLOWED_HOSTS": SANDBOX_HOSTS,
    })
    .to_string();
    (scope, tenant, principals, vars)
}

/// Starts a `TIMER_FLOW_ID` run named `run_id` on the hosted tenant.
fn start_timer_run(
    tenant: &mut Tenant<NativeEngine>,
    connect: &mut Connect,
    principals: &FixturePrincipals,
    run_id: &str,
) -> Response {
    serve_cell(
        tenant,
        connect,
        principals,
        "POST",
        "/v1/runs",
        &json!({ "flow": TIMER_FLOW_ID, "runId": run_id }).to_string(),
        T0_SECS.saturating_add(5).saturating_mul(1_000),
    )
}

/// Reads the `TIMER_FLOW_ID` run `run_id` from the hosted tenant at `now_ms`.
#[allow(
    clippy::unwrap_used,
    reason = "integration test fixture and assertions"
)]
fn read_timer_run(
    tenant: &mut Tenant<NativeEngine>,
    connect: &mut Connect,
    principals: &FixturePrincipals,
    run_id: &str,
    now_ms: u64,
) -> Value {
    let resp = serve_cell(
        tenant,
        connect,
        principals,
        "GET",
        &format!("/v1/objects/ops.TimerQuestionGuardRun/{run_id}"),
        "",
        now_ms,
    );
    assert_eq!(resp.status, 200, "{run_id}: {}", resp.body);
    serde_json::from_str(&resp.body).unwrap()
}

/// The hosted wake uses configured bindings at both the start and the alarm.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn configured_timer_wake_settles_against_the_start_binding() {
    for (change, start, wake, readback, failure) in [
        (
            None,
            TWO_ERPNEXT_CONNS,
            TWO_ERPNEXT_CONNS,
            TWO_ERPNEXT_CONNS,
            false,
        ),
        (
            Some(ConfiguredDrift::AddConnection),
            ERPNEXT_CONFIG,
            TWO_ERPNEXT_CONNS,
            ERPNEXT_CONFIG,
            true,
        ),
        (
            Some(ConfiguredDrift::ReplaceConnector),
            ERPNEXT_CONFIG,
            ERPNEXT_ALT_CONFIG,
            ERPNEXT_ALT_CONFIG,
            true,
        ),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dir.path().join("cell.sqlite");
        {
            let extra = if matches!(change, Some(ConfiguredDrift::ReplaceConnector)) {
                vec![alt_connector()]
            } else {
                vec![]
            };
            let seed = QuestionCell::open_with(true, false, Some(&db), &extra, None);
            seed.install_order_line_question(60_000, None);
            seed.install_timer_question_guard_flow();
            if !matches!(change, Some(ConfiguredDrift::ReplaceConnector)) {
                seed.sync_erpnext(T0);
            }
        }
        let (scope, mut tenant, principals, vars) = open_hosted_tenant(db);
        let mut start = Connect::new(&scope, start, &vars).expect("start binding");
        let wake = Connect::new(&scope, wake, &vars).expect("wake binding");
        let mut readback = Connect::new(&scope, readback, &vars).expect("readback binding");
        let started = start_timer_run(&mut tenant, &mut start, &principals, "configured");
        assert_eq!(started.status, 201, "{}", started.body);
        let started = crate::hosted::json_of(&started);
        assert_eq!(started["state"], "sleeping_wait_sync", "{started}");
        let due = tenant.next_due().expect("next_due").expect("timer due");
        let work = tenant.run_due(Some(&wake), due).expect("run_due");
        assert_eq!(work.timers, 1, "{work:#?}");
        assert!(work.steps >= 1, "{work:#?}");
        if !matches!(change, Some(ConfiguredDrift::AddConnection)) {
            assert!(work.failed.is_empty(), "{work:#?}");
        }
        let object = read_timer_run(&mut tenant, &mut readback, &principals, "configured", due);
        if failure {
            assert_eq!(
                object["values"]["slots"]["failure"],
                definition_changed(),
                "{object}"
            );
        } else {
            assert_eq!(
                object["values"]["slots"]["result"]["outcome"], "withheld_stale",
                "{object}"
            );
            let melt = serve_cell(
                &mut tenant,
                &mut readback,
                &principals,
                "GET",
                "/v1/objects/constitution.Melt/melt-7",
                "",
                due,
            );
            assert_eq!(melt.status, 404, "{}", melt.body);
        }
    }
}

fn definition_changed() -> Value {
    json!({ "_tag": "Refused", "code": question_step_codes::DEFINITION_CHANGED })
}

struct MockProfileTransport {
    schema_pin: String,
}

#[allow(
    clippy::unwrap_used,
    reason = "integration test fixture and assertions"
)]
impl Transport for MockProfileTransport {
    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities::of(AnalyticalEngineId::DuckDb)
    }

    fn resumed(&self) -> Option<EngineAnswer> {
        None
    }

    fn call(&self, call: &EngineCall) -> Option<EngineAnswer> {
        let body = match call.op.as_str() {
            "frontier" => serde_json::to_string(&FrontierResponse { frontier: u64::MAX }).unwrap(),
            "profile" => {
                let req: ProfileRequest = serde_json::from_str(&call.body).unwrap();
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
                    Source::Dataset { .. } => return None,
                };
                serde_json::to_string(&ProfileResponse {
                    rows: 1,
                    quarantined: 0,
                    columns: Vec::new(),
                    provenance: SnapshotProvenance {
                        engine: AnalyticalEngineId::DuckDb,
                        tenant: req.tenant,
                        snapshot,
                        freshness: Freshness::Exact,
                    },
                })
                .unwrap()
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

fn scope_query() -> ScopeQuery {
    ScopeQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
    }
}

fn call_profile(
    cell: &QuestionCell,
    object_type: &str,
    auth: Option<&str>,
    transport: &dyn Transport,
) -> Result<norn_api::object_profile::NornObjectProfile, Refusal> {
    let scope_q = scope_query();
    let _req = norn_cell_do::principal::RequestScope::new(&cell.principals);
    let actor =
        norn_cell_do::principal::PrincipalResolver::resolve(&cell.principals, auth, T0_SECS);
    profile_objects(
        &cell.host,
        &scope_q,
        actor.as_deref(),
        object_type,
        &TestObjectAccess,
        transport,
    )
}

fn assert_summary_rows(cell: &QuestionCell, path: &str) {
    let (status, document) = cell.get(path, ADMIN);
    assert_eq!(status, 200, "{document}");
    assert_eq!(
        document.get("rows").and_then(Value::as_array).map(Vec::len),
        Some(1),
        "{document}"
    );
}

fn call_export(cell: &QuestionCell, object_type: &str, auth: Option<&str>) -> Result<(), Refusal> {
    let export_query = ExportQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
        columns: "status".to_owned(),
        format: Some("jsonl".to_owned()),
    };
    let _req = norn_cell_do::principal::RequestScope::new(&cell.principals);
    let actor =
        norn_cell_do::principal::PrincipalResolver::resolve(&cell.principals, auth, T0_SECS);
    export_objects(
        &cell.host,
        &export_query,
        actor.as_deref(),
        object_type,
        &TestObjectAccess,
        &PanicTransport,
    )
}

/// (Inherited `RunQuestionRead` clearance on transform reads
/// and analytical object profiles): a caller with direct Run grants lacking
/// inherited question source grants (`BLIND`, `PARTIAL`) is refused with 403
/// on both `GET /v1/transforms/{id}/rows` and `profile_objects`, while a
/// caller holding inherited grants (`ADMIN`) is allowed on both.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn transform_reads_and_analytical_profile_enforce_inherited_question_clearance() {
    let cell = QuestionCell::with_synced_guard();

    let (status, run) = cell.start(GUARD_FLOW_ID, "q-tf-prof-1", ADMIN);
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("completed"), "{run}");

    cell.install_run_summary(
        "ops.run_summary",
        r#"SELECT r.run_id AS run_id, r.status AS status FROM "ops.QuestionGuardRun" r"#,
        false,
    );
    let path = "/v1/transforms/ops.run_summary/rows";
    for reader in [BLIND, PARTIAL] {
        assert_eq!(cell.get(path, reader).0, 403, "{reader:?}");
        let denied = call_profile(&cell, GUARD_RUN, reader, &PanicTransport)
            .expect_err("profile must refuse");
        assert_eq!(denied.status, 403, "{reader:?}: {denied:?}");
    }
    assert_summary_rows(&cell, path);
    let schema_pin = cell
        .host
        .analytics_tables()
        .expect("tables")
        .into_iter()
        .find(|t| t.name == "ops.QuestionGuardRun")
        .expect("run table")
        .pin;
    let admin_prof = call_profile(
        &cell,
        "ops.QuestionGuardRun",
        ADMIN,
        &MockProfileTransport { schema_pin },
    )
    .expect("ADMIN analytical profile must succeed");
    assert_eq!(admin_prof.rows, 1);
}

/// A second connector artifact, `erpnext.alt.connector`, that
/// `ERPNEXT_ALT_CONFIG` binds in place of `erpnext.rest.connector`.
fn alt_connector() -> ArtifactEnvelope {
    let mut alt_conn =
        load_artifact("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json");
    "erpnext.alt.connector".clone_into(&mut alt_conn.artifact_id);
    "Alt ERPNext connector".clone_into(&mut alt_conn.name);
    alt_conn
}

/// Re-binds ONLY the persisted `source.Connection` row (`erpnext.rest.mapping`
/// -> `erpnext.alt.connector`) without touching definitions or connector
/// artifact versions, and checks the definitions version did not move.
#[allow(
    clippy::expect_used,
    reason = "integration test fixture and assertions"
)]
fn rebind_to_alt_connector(cell: &QuestionCell) {
    let defs_ver_before = cell
        .host
        .active_definitions_version()
        .expect("defs version")
        .expect("installed");
    cell.sync_erpnext_with(ERPNEXT_ALT_CONFIG, T0.saturating_add(5_500), true);
    assert_eq!(
        cell.host
            .active_definitions_version()
            .expect("defs version")
            .expect("installed"),
        defs_ver_before,
        "binding-only drift must not bump definitions version"
    );
}

fn assert_run_point_read(
    cell: &QuestionCell,
    object_type: &str,
    run_id: &str,
    auth: Option<&str>,
    expected: u16,
) {
    assert_eq!(cell.get(&format!("/v1/runs/{run_id}"), auth).0, expected);
    assert_eq!(
        cell.get(&format!("/v1/objects/{object_type}/{run_id}"), auth)
            .0,
        expected
    );
}

#[test]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn point_reads_use_persisted_per_run_settlement_evidence_without_later_run_taint() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_measurable_guard_flow();
    cell.install_run_a_question();
    cell.install_transitive_flow();
    cell.sync_erpnext(T0);

    let (status, first_run) = cell.start(GUARD_FLOW_ID, "q-iso-a", ADMIN);
    assert_eq!(status, 201, "{first_run}");
    assert_eq!(first_run["state"], json!("completed"), "{first_run}");

    let (status, transitive_run) = cell.start_at(
        TRANSITIVE_FLOW_ID,
        "q-iso-trans",
        ADMIN,
        T0_SECS.saturating_add(6),
    );
    assert_eq!(status, 201, "{transitive_run}");
    assert_eq!(
        transitive_run["state"],
        json!("completed"),
        "{transitive_run}"
    );

    // Update the question to read a second restricted source (`canon.Delivery`)
    // and run a later unrelated Run B of the SAME `ops.QuestionGuardRun` type.
    cell.install_delivery_question(1);
    let (status, later_run) =
        cell.start_at(GUARD_FLOW_ID, "q-iso-b", ADMIN, T0_SECS.saturating_add(7));
    assert_eq!(status, 201, "{later_run}");

    // (a) Transitive inheritance still denies BLIND on Run T point reads.
    assert_run_point_read(&cell, "ops.TransitiveGuardRun", "q-iso-trans", BLIND, 404);

    // (b) ORDER_ONLY is denied on Run B (`canon.Delivery`) and on whole-type
    // reads over `ops.QuestionGuardRun`, yet still reads Run A and Run T by ID.
    assert_run_point_read(&cell, "ops.QuestionGuardRun", "q-iso-b", ADMIN, 200);
    assert_run_point_read(&cell, "ops.QuestionGuardRun", "q-iso-b", ORDER_ONLY, 404);
    assert_run_point_read(&cell, "ops.QuestionGuardRun", "q-iso-a", ORDER_ONLY, 200);
    assert_run_point_read(
        &cell,
        "ops.TransitiveGuardRun",
        "q-iso-trans",
        ORDER_ONLY,
        200,
    );
    assert_eq!(
        call_export(&cell, "ops.QuestionGuardRun", ORDER_ONLY)
            .expect_err("whole-type export must deny ORDER_ONLY")
            .status,
        403
    );
    assert_eq!(
        call_profile(&cell, "ops.QuestionGuardRun", ORDER_ONLY, &PanicTransport)
            .expect_err("whole-type profile must deny ORDER_ONLY")
            .status,
        403
    );
}

fn entity(name: &str, object: Value, dependency: Option<&str>) -> ArtifactEnvelope {
    let (Some((namespace, _)), Value::Object(mut object)) = (name.split_once('.'), object) else {
        unreachable!("entity fixture requires a qualified name and an object");
    };
    object.insert("name".into(), json!(name));
    let dependencies = dependency.into_iter().map(|id| json!({
        "artifactId": format!("{id}.entity"), "kind": "entity", "required": true, "version": "0.1.0"
    })).collect::<Vec<_>>();
    let Ok(entity) = serde_json::from_value(json!({
        "irVersion": "0.1", "artifactId": format!("{name}.entity"), "kind": "entity",
        "namespace": namespace, "name": name, "version": "0.1.0", "lifecycle": "active", "scope": {},
        "dependencies": dependencies, "provenance": { "source": "system" },
        "payload": {"entityVersion": "2.0", "objectType": object}
    })) else {
        unreachable!("invalid entity fixture: {name}");
    };
    entity
}

fn occurred_at() -> Value {
    json!({"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}})
}

fn amount() -> Value {
    json!({"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}})
}

fn linked_time_artifacts() -> Vec<ArtifactEnvelope> {
    vec![
        entity("demo.Event", json!({"properties": [occurred_at()]}), None),
        linked_grain("demo.Entry", "event", "demo.Event", Some("demo.Event")),
    ]
}

fn linked_grain(
    grain: &str,
    link: &str,
    target: &str,
    dependency: Option<&str>,
) -> ArtifactEnvelope {
    entity(
        grain,
        json!({
            "properties": [amount()],
            "links": [{"id": link, "target": target, "cardinality": {"to": "one", "from": "many"}}]
        }),
        dependency,
    )
}

fn subtype(name: &str, base: &str, properties: &Value) -> ArtifactEnvelope {
    entity(
        name,
        json!({"extends": base, "properties": properties}),
        Some(base),
    )
}

fn record(value: Value) -> BTreeMap<String, RuntimeValue> {
    let Ok(RuntimeValue::Object(values)) = RuntimeValue::from_json(value) else {
        unreachable!("fixture must be a record");
    };
    values
}

fn put(object_type: &str, key: &str, values: Value) -> FactWriteRow {
    FactWriteRow::Put {
        object_type: object_type.into(),
        key: key.into(),
        values: record(values),
    }
}

fn link(
    object_type: &str,
    property: &str,
    source: &str,
    target_type: &str,
    target: &str,
) -> LinkChange {
    LinkChange::Add {
        object_type: object_type.into(),
        link: property.into(),
        source: source.into(),
        target: target.into(),
        values: BTreeMap::new(),
        target_type: Some(target_type.into()),
    }
}

fn seed_records(
    store: &mut CellStore<NativeEngine>,
    scope: &CellScope,
    writes: Vec<FactWriteRow>,
    links: Vec<LinkChange>,
) {
    let committed = store.commit(&CommitBatch {
        world: MAIN_WORLD.into(),
        scope: scope.key(),
        logical_time: T0,
        writes,
        links,
        ..CommitBatch::default()
    });
    assert!(committed.is_ok(), "{committed:?}");
}

fn commit_linked_time_records(store: &mut CellStore<NativeEngine>, scope: &CellScope) {
    seed_records(
        store,
        scope,
        vec![
            put(
                "demo.Event",
                "ev-1",
                json!({"occurred_at": "2026-08-06T12:00:00Z"}),
            ),
            put("demo.Entry", "en-1", json!({"amount": 25})),
        ],
        vec![link("demo.Entry", "event", "en-1", "demo.Event", "ev-1")],
    );
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "linked-time target row gate test"
)]
fn linked_time_targets_require_collection_value_and_row_clearance() {
    type Setup = (
        Vec<ArtifactEnvelope>,
        PreCommitHook<'static>,
        &'static str,
        &'static str,
        Option<&'static str>,
    );
    let cases: [Setup; 2] = [
        (
            linked_time_artifacts(),
            &commit_linked_time_records,
            "demo.Entry",
            "event",
            BLIND,
        ),
        (
            subtype_linked_order_artifacts(),
            &commit_subtype_linked_orders,
            "demo.BaseOrder",
            "parent_order",
            BASE_ONLY,
        ),
    ];
    for (artifacts, commit, grain, link, no_population) in cases {
        let cell = QuestionCell::open_with(false, false, None, &artifacts, Some(commit));
        cell.assert_linked_target_gate(
            grain,
            link,
            [
                ("no-population", no_population),
                ("no-values", PARTIAL),
                ("no-rows", ROW_BLIND),
            ],
            "clear",
        );
    }
}

#[allow(clippy::expect_used, reason = "second connection fixture commit")]
fn commit_second_erpnext_connection_at(db_path: &std::path::Path) {
    use norn_kernel::{
        CellCommit, CellHost as _, FactMutation, FactVersion, FactWrite, LogicalTime,
    };
    let store = open_store_with_active_model(db_path);
    let mut cell = norn_cell::SqliteCell::<
        RuntimeValue,
        norn_kernel::cell_host::JsonObject,
        norn_kernel::cell_host::JsonObject,
        NativeEngine,
    >::new(
        store,
        "org_demo/dev".to_owned(),
        |cmd: &norn_kernel::Command<norn_kernel::cell_host::JsonObject>| cmd.payload.clone(),
    )
    .expect("sqlite cell");
    cell.advance_to(LogicalTime::from_millis(T0.saturating_add(5_500)));
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new("source.Connection", "erpnext.rest.second"),
            expected: FactVersion(0),
            mutation: FactMutation::Put {
                values: connection_record(
                    "erpnext.rest.second",
                    "ERPNext Second",
                    "erpnext.rest.connector",
                ),
            },
        }],
        ..CellCommit::empty()
    })
    .expect("commit second connection");
}

#[test]
#[allow(clippy::expect_used, reason = "second connection drift test")]
fn second_connection_to_same_connector_drifts_in_flight_question_step() {
    const CASE: &str = "second-connection-to-same-connector";
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("cell.sqlite");
    {
        let cell = QuestionCell::open_with(true, false, Some(&db), &[], None);
        cell.install_order_line_question(60_000, None);
        cell.install_decide_then_question_flow();
        cell.sync_erpnext(T0);
        assert_parked_decide(&cell, CASE, MEMBER);
    }

    // Add a second `source.Connection` bound to the EXACT SAME connector + mapping.
    commit_second_erpnext_connection_at(&db);

    let cell = QuestionCell::reopen_at(&db);
    assert_approval_settles_definition_changed(&cell, CASE, false);
}

#[allow(clippy::expect_used, reason = "base entity fixture")]
fn base_guard_run_entity() -> ArtifactEnvelope {
    entity(
        "ops.BaseGuardRun",
        json!({
            "properties": [{"id": "audit_tag", "type": { "kind": "text" }, "constraints": {"nullable": true}}]
        }),
        None,
    )
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "base-type read regression with Run subtype"
)]
fn base_type_reads_and_bulk_clearance_inherit_from_run_subtype() {
    let base_entity = base_guard_run_entity();
    let cell = QuestionCell::open_with(true, false, None, &[base_entity], None);
    cell.install_order_line_question(60_000, None);

    let mut flow_arts: Vec<Value> = serde_json::from_str(QUESTION_GUARD_IR).unwrap();
    flow_arts[0]["payload"]["objectType"]["extends"] = json!("ops.BaseGuardRun");
    flow_arts[0]["dependencies"] = json!([{
        "artifactId": "ops.BaseGuardRun.entity",
        "kind": "entity",
        "required": true,
        "version": "0.1.0"
    }]);
    cell.install_flow(GUARD_FLOW_ID, "Guard a melt with a question", &flow_arts);
    cell.sync_erpnext(T0);

    let (status, run) = cell.start(GUARD_FLOW_ID, "q-sub-1", ADMIN);
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("completed"), "{run}");

    assert_eq!(
        cell.get("/v1/objects/ops.BaseGuardRun/q-sub-1", BLIND).0,
        404
    );
    let (st, blind_list) = cell.get("/v1/objects/ops.BaseGuardRun", BLIND);
    assert_eq!(st, 200, "{blind_list}");
    assert!(
        blind_list["records"].as_array().unwrap().is_empty(),
        "{blind_list}"
    );
    assert_eq!(
        cell.get("/v1/objects/ops.BaseGuardRun/q-sub-1", ADMIN).0,
        200
    );
    assert_eq!(
        call_export(&cell, "ops.BaseGuardRun", BLIND)
            .expect_err("base-type export must deny BLIND")
            .status,
        403
    );
    assert_eq!(
        call_profile(&cell, "ops.BaseGuardRun", BLIND, &PanicTransport)
            .expect_err("base-type profile must deny BLIND")
            .status,
        403
    );
    cell.install_run_summary(
        "ops.base_run_summary",
        r#"SELECT r.id AS id FROM "ops.BaseGuardRun" r"#,
        false,
    );
    let path = "/v1/transforms/ops.base_run_summary/rows";
    assert_eq!(cell.get(path, BLIND).0, 403);
    assert_summary_rows(&cell, path);
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "decider exact replay Run read gate test"
)]
fn decider_exact_replay_gates_run_state_while_preserving_receipt() {
    let cell = QuestionCell::with_synced_review();

    assert_parked_decide(&cell, "q-replay-gate-1", ADMIN);
    let (path, decision_id) = approval_path(&cell, BLIND_ADMIN, true);
    let first = approve(&cell, &path, BLIND_ADMIN, T0_SECS.saturating_add(6));
    assert_eq!(first["outcome"], json!("decided"), "{first}");
    assert_ne!(first["run"]["state"], json!("completed"), "{first}");

    let (st, admin_run) = cell.get("/v1/runs/q-replay-gate-1", ADMIN);
    assert_eq!(st, 200, "{admin_run}");
    assert_eq!(admin_run["state"], json!("completed"), "{admin_run}");

    let replayed = approve(&cell, &path, BLIND_ADMIN, T0_SECS.saturating_add(7));
    assert_eq!(replayed["outcome"], json!("replayed"), "{replayed}");
    assert_eq!(replayed["decision"]["id"], json!(decision_id));
    assert_eq!(replayed["decision"]["choice"], json!("approve"));
    assert!(
        replayed["receipt"]["receiptHash"]
            .as_str()
            .is_some_and(|h| !h.is_empty()),
        "decider receipt must be preserved on replay: {replayed}"
    );
    assert!(
        replayed["run"]["state"].is_null(),
        "decider exact replay must gate run.state to null: {replayed}"
    );
}

struct CountingObjectAccess {
    row_checks: std::sync::atomic::AtomicUsize,
}

impl ObjectAccess for CountingObjectAccess {
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        if row.is_some_and(|r| r.id != ALL_MEMBERS) {
            self.row_checks
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        TestObjectAccess.access(scope, actor, capability, object_type, row)
    }
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "transform pre-scan inherited authorization test"
)]
fn transform_read_and_refresh_check_inherited_authz_before_scanning_rows() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let cell = QuestionCell::with_synced_guard();

    let (status, run) = cell.start(GUARD_FLOW_ID, "q-prescan-1", ADMIN);
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("completed"), "{run}");

    cell.install_run_summary(
        "ops.run_summary",
        r#"SELECT r.run_id AS run_id, r.status AS status FROM "ops.QuestionGuardRun" r"#,
        true,
    );

    let scope_q = scope_query();
    let now = norn_kernel::LogicalTime::from_millis(T0.saturating_add(10_000));
    let counting = CountingObjectAccess {
        row_checks: AtomicUsize::new(0),
    };
    {
        let _req = norn_cell_do::principal::RequestScope::new(&cell.principals);
        let blind_actor =
            norn_cell_do::principal::PrincipalResolver::resolve(&cell.principals, BLIND, T0_SECS);
        let read_err = norn_api::transform_routes::get_transform_rows(
            &cell.host,
            &scope_q,
            blind_actor.as_deref(),
            "ops.run_summary",
            &norn_api::transform_routes::TransformRowsParams::default(),
            &counting,
            now,
        )
        .expect_err("BLIND transform read must deny");
        assert_eq!(read_err.status, 403);
        let refresh_err = norn_api::transform_routes::refresh_transform(
            &cell.host,
            &scope_q,
            blind_actor.as_deref(),
            "ops.run_summary",
            &counting,
            now,
        )
        .expect_err("BLIND transform refresh must deny");
        assert_eq!(refresh_err.status, 403);
    }
    assert_eq!(
        counting.row_checks.load(Ordering::SeqCst),
        0,
        "inherited authorization must deny BEFORE scanning any input rows"
    );

    let _req = norn_cell_do::principal::RequestScope::new(&cell.principals);
    let admin_actor =
        norn_cell_do::principal::PrincipalResolver::resolve(&cell.principals, ADMIN, T0_SECS);
    norn_api::transform_routes::refresh_transform(
        &cell.host,
        &scope_q,
        admin_actor.as_deref(),
        "ops.run_summary",
        &counting,
        now,
    )
    .expect("ADMIN refresh succeeds");
    assert!(counting.row_checks.load(Ordering::SeqCst) > 0);
}

fn subtype_linked_order_artifacts() -> Vec<ArtifactEnvelope> {
    vec![
        linked_grain("demo.BaseOrder", "parent_order", "demo.TimedOrder", None),
        subtype("demo.TimedOrder", "demo.BaseOrder", &json!([occurred_at()])),
    ]
}

fn commit_subtype_linked_orders(store: &mut CellStore<NativeEngine>, scope: &CellScope) {
    seed_records(
        store,
        scope,
        vec![
            put(
                "demo.TimedOrder",
                "ord-timed-1",
                json!({"occurred_at": "2026-08-06T12:00:00Z", "amount": 5}),
            ),
            put("demo.BaseOrder", "ord-child-1", json!({"amount": 30})),
        ],
        vec![link(
            "demo.BaseOrder",
            "parent_order",
            "ord-child-1",
            "demo.TimedOrder",
            "ord-timed-1",
        )],
    );
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "keyed revision hash test"
)]
fn step_answer_keys_non_genesis_revision_hash_even_for_world_values_starter() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("cell.sqlite");
    let (commits, observed_hash) = {
        let cell = QuestionCell::open_with(true, false, Some(&db), &[], None);
        cell.install_order_line_question(60_000, None);
        cell.install_guard_flow(None);
        cell.sync_erpnext(T0);

        let (status, run) = cell.start(GUARD_FLOW_ID, "q-keyed-rev-1", ADMIN);
        assert_eq!(status, 201, "{run}");
        assert_eq!(run["state"], json!("completed"), "{run}");

        let (hist_st, hist_doc) = cell.get(
            "/v1/objects/ops.QuestionGuardRun/q-keyed-rev-1/history",
            ORDER_ONLY,
        );
        assert_eq!(hist_st, 200, "{hist_doc}");
        let rev = hist_doc["versions"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|v| v["values"]["slots"]["bindings"]["ans"]["revision"].as_object())
            .expect("persisted Answered.revision in run history");
        let seq = rev["seq"].as_u64().expect("seq");
        let commits = rev["commits"].as_u64().expect("commits");
        let observed_hash = rev["hash"].as_str().expect("hash").to_owned();
        assert!(
            seq > 0 && commits > 0,
            "expected non-genesis revision: {rev:?}"
        );
        (commits, observed_hash)
    };
    let store = open_store_with_active_model(&db);
    let raw_head = store
        .read()
        .receipt_at(commits)
        .expect("receipt lookup")
        .expect("receipt at answered commit")
        .body
        .ledger_head;
    assert_ne!(
        observed_hash, raw_head,
        "persisted step answer must never store raw ledger head hash"
    );
    assert_eq!(
        observed_hash,
        norn_cell::compute::lineage::keyed_revision_handle(&[7_u8; 32], &raw_head),
        "persisted step answer must store the keyed revision handle"
    );
}

fn secret_subtype_order_artifacts() -> Vec<ArtifactEnvelope> {
    vec![
        entity(
            "demo.BaseOrder",
            json!({"properties": [occurred_at(), amount()]}),
            None,
        ),
        subtype("demo.SecretOrder", "demo.BaseOrder", &json!([])),
    ]
}

fn commit_secret_subtype_order(store: &mut CellStore<NativeEngine>, scope: &CellScope) {
    seed_records(
        store,
        scope,
        vec![put(
            "demo.SecretOrder",
            "sec-ord-1",
            json!({"occurred_at": "2026-08-06T12:00:00Z", "amount": 77}),
        )],
        vec![],
    );
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "concrete subtype settlement evidence test"
)]
fn settled_run_from_restricted_concrete_subtype_denies_base_type_only_reader() {
    let extra = secret_subtype_order_artifacts();
    let cell = QuestionCell::open_with(
        false,
        false,
        None,
        &extra,
        Some(&commit_secret_subtype_order),
    );
    let metric = cell.metric_name("demo.BaseOrder", "amount", None);
    cell.install_august_question(
        "demo.BaseOrder",
        &metric,
        &json!({"property": "occurred_at"}),
    );
    cell.install_guard_flow(None);

    let (st, run) = cell.start(GUARD_FLOW_ID, "q-concrete-sub-1", ADMIN);
    assert_eq!(st, 201, "{run}");
    assert_eq!(run["state"], json!("completed"), "{run}");

    assert_run_point_read(&cell, GUARD_RUN, "q-concrete-sub-1", BASE_ONLY, 404);
    assert_list_hides_run(&cell, GUARD_RUN, "q-concrete-sub-1", BASE_ONLY);
    assert_eq!(cell.get("/v1/runs/q-concrete-sub-1", ADMIN).0, 200);
}

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "serving_questions fixture"
)]
fn serving_questions_test_artifacts(scope: &CellScope) -> Vec<ArtifactEnvelope> {
    let conv_type = norn_cell_do::analytics::object_type().expect("conversion type");
    let units = load_artifact("registry/core/artifacts/core.units.json");
    let conv_entity: ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": "demo.Conversion.entity",
        "kind": "entity",
        "namespace": "demo",
        "name": "Conversion",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": { "orgId": scope.org_id, "environmentId": scope.environment_id },
        "dependencies": [{ "artifactId": "core.units", "kind": "entity", "required": true, "version": "1.0.0" }],
        "provenance": { "source": "system" },
        "payload": { "entityVersion": "2.0", "objectType": conv_type }
    }))
    .expect("conversion entity");
    let conv_source =
        load_artifact("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.source.json");
    let mut mapping_val: Value = serde_json::from_str(
        &std::fs::read_to_string(
            root().join("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.mapping.json"),
        )
        .expect("mapping json"),
    )
    .expect("mapping value");
    let first_map = mapping_val["payload"]["maps"][0].clone();
    let mut conv_map = first_map;
    conv_map["target"]["entity"] = json!("demo.Conversion.entity");
    conv_map["properties"] = json!([{ "property": "metal", "value": "'gold'" }]);
    mapping_val["payload"]["interfaces"] = json!([]);
    mapping_val["payload"]["maps"] = json!([conv_map]);
    mapping_val["dependencies"] = json!([
        { "artifactId": "erpnext.rest.source", "kind": "source_schema", "required": true, "version": "0.1.0" },
        { "artifactId": "demo.Conversion.entity", "kind": "entity", "required": true, "version": "0.1.0" }
    ]);
    let conv_mapping: ArtifactEnvelope = serde_json::from_value(mapping_val).expect("conv mapping");
    let conn_v1 =
        load_artifact("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json");
    let mut conn_v2 = conn_v1.clone();
    "erpnext.alt.connector".clone_into(&mut conn_v2.artifact_id);
    "Alt ERPNext connector".clone_into(&mut conn_v2.name);
    let timer_flow_json = TIMER_QUESTION_GUARD_IR.replace(
        "freshness.order_line_qty",
        norn_cell_do::analytics::QUESTION,
    );
    let flow_artifacts: Vec<ArtifactEnvelope> =
        serde_json::from_str(&timer_flow_json).expect("timer flow for demo.yield_week");
    let mut all = vec![
        units,
        conv_entity,
        conv_source,
        conv_mapping,
        conn_v1,
        conn_v2,
    ];
    all.extend(flow_artifacts);
    all
}

#[allow(
    clippy::expect_used,
    reason = "seeded serving_questions tenant fixture"
)]
fn seeded_serving_questions_tenant(scope: &CellScope) -> Tenant<NativeEngine> {
    let analytics =
        norn_cell_do::analytics::provision(NativeEngine::open_in_memory().expect("mem"), scope)
            .expect("analytics provision");
    let artifacts = serving_questions_test_artifacts(scope);
    let model = norn_api::kernel_set::serving_model(&artifacts).expect("serving model");
    let canonical_set = String::from_utf8(
        RuntimeValue::from_json(serde_json::to_value(&artifacts).expect("set"))
            .expect("rv")
            .canonical_json()
            .expect("canonical"),
    )
    .expect("utf8");
    let timer_flow_json = TIMER_QUESTION_GUARD_IR.replace(
        "freshness.order_line_qty",
        norn_cell_do::analytics::QUESTION,
    );
    let flow_artifacts: Vec<Value> =
        serde_json::from_str(&timer_flow_json).expect("timer flow artifacts json");
    let flow_payload = String::from_utf8(
        RuntimeValue::from_json(json!({
            "flow": {
                "id": TIMER_FLOW_ID,
                "version": "1.0.0",
                "title": "Sleep then guard a melt with a question"
            },
            "artifacts": flow_artifacts
        }))
        .expect("flow payload rv")
        .canonical_json()
        .expect("flow payload canonical"),
    )
    .expect("utf8");
    let flow_change = norn_cell::retained::RetainedDefinitionChange {
        definition: norn_cell::retained::RetainedDefinition {
            kind: "flow".to_owned(),
            id: TIMER_FLOW_ID.to_owned(),
            revision: 1,
            lifecycle: norn_cell::retained::RetainedLifecycle::Active,
            title: "Sleep then guard a melt with a question".to_owned(),
            payload_sha256: norn_cell::analytics::hex_digest(flow_payload.as_bytes()),
            payload: flow_payload,
            signoff: None,
            authority: None,
        },
        expected_revision: None,
    };
    let mut store = analytics.store;
    store
        .install_retained_definition(
            model,
            &InstalledDefinitionInput {
                canonical_set,
                registry: Vec::new(),
                receipt_sha256: "serving-questions-r7".to_owned(),
                admission_receipt: None,
                readmission: None,
                diff: json!({}),
                installed_at: T0,
                layout: None,
            },
            Some(1),
            &scope.key(),
            &flow_change,
        )
        .expect("install flow and connector artifacts");
    let demo_questions = norn_cell_do::analytics::DemoQuestions::new(analytics.plan, scope.clone())
        .with_metrics(analytics.definitions, analytics.catalog)
        .with_handle_key(&[7; 32]);
    Tenant::seeded(scope.clone(), &DEMO_GRANTS, store, Some(demo_questions)).expect("tenant")
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "serving_questions connector replacement test"
)]
fn serving_questions_named_runtime_applies_scoped_connector_bindings() {
    let scope = crate::hosted::scope("org_demo", "dev");
    let mut tenant = seeded_serving_questions_tenant(&scope);
    let principals = FixturePrincipals::new(TEST_FIXTURES, tenant.caller());
    let vars = json!({
        "NORN_SECRET_ERPNEXT_REST_TOKEN": "key:secret",
        "NORN_SOURCE_ALLOWED_HOSTS": SANDBOX_HOSTS,
    })
    .to_string();
    let mut original = Connect::new(&scope, ERPNEXT_CONFIG, &vars).expect("original connection");
    let mut replacement = Connect::new(&scope, ERPNEXT_ALT_CONFIG, &vars).expect("replacement");
    let mut now = T0_SECS.saturating_add(5).saturating_mul(1_000);
    for (run, drifted) in [("named-original", false), ("named-replacement", true)] {
        let body = json!({"flow": TIMER_FLOW_ID, "runId": run}).to_string();
        let start = serve_cell(
            &mut tenant,
            &mut original,
            &principals,
            "POST",
            "/v1/runs",
            &body,
            now,
        );
        assert_eq!(start.status, 201, "{}", start.body);
        let due = tenant.next_due().expect("next_due").expect("timer due");
        let wake = if drifted {
            &mut replacement
        } else {
            &mut original
        };
        let work = tenant.run_due(Some(wake), due).expect("run_due");
        assert_eq!(work.timers, 1, "{work:#?}");
        assert!(work.failed.is_empty(), "{work:#?}");
        let object = read_timer_run(&mut tenant, wake, &principals, run, due);
        if drifted {
            assert_eq!(
                object["values"]["slots"]["failure"],
                definition_changed(),
                "{object}"
            );
        } else {
            assert_eq!(object["values"]["status"], "completed", "{object}");
            assert_eq!(
                object["values"]["slots"]["result"]["outcome"], "withheld_stale",
                "{object}"
            );
        }
        now = due.saturating_add(1_000);
    }
}

#[test]
fn scenarios_serve_and_diff_only_active_retained_questions() {
    for retired in [false, true] {
        let mut cell = QuestionCell::open(false, false);
        cell.install_order_line_question(60_000, None);
        if retired {
            let (status, result) = cell.post(
                &format!("/v1/definitions/{QUESTION_ID}:retire"),
                ADMIN,
                &json!({ "expectedVersion": 1 }),
            );
            assert_eq!(status, 200, "{result}");
        }
        cell.host = cell.host.with_forker(
            norn_api::scenarios::Forker::copying(),
            norn_api::scenarios::MAX_FORK_BYTES,
        );
        let (status, scenario) =
            cell.post("/v1/scenarios:fork", ADMIN, &json!({ "name": "questions" }));
        assert_eq!(status, 200, "{scenario}");
        let id = scenario.get("id").and_then(Value::as_str);
        assert!(id.is_some(), "{scenario}");
        let id = id.unwrap_or_default();
        let (status, answer) = cell.get(
            &format!("/v1/scenarios/{id}/questions/{QUESTION_ID}/answer"),
            ADMIN,
        );
        if retired {
            assert!(matches!(status, 403 | 404), "{status} {answer}");
        } else {
            assert_eq!(status, 200, "{answer}");
            assert_eq!(answer.get("simulated"), Some(&json!(true)), "{answer}");
            let (status, live) = cell.get(&format!("/v1/questions/{QUESTION_ID}/answer"), ADMIN);
            assert_eq!(status, 200, "{live}");
            let (status, diff) = cell.call_at(
                "GET",
                &format!("/v1/scenarios/{id}:diff"),
                &format!("{SCOPE}&question={QUESTION_ID}"),
                ADMIN,
                "",
                T0_SECS.saturating_add(5),
            );
            assert_eq!(status, 200, "{diff}");
            assert!(
                diff.pointer("/metrics/0/comparison")
                    .is_some_and(Value::is_object),
                "{diff}"
            );
        }
    }
}
