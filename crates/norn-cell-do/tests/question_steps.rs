//! QUESTION-STEP-1 end-to-end integration tests through the DO fetch dispatch.

use crate::governed::GovernedCommit as _;
use crate::hosted::{request as http_req, root, scope as demo_scope};
use norn_api::analytics_routes::{
    EngineAnswer, EngineCall, ExportQuery, Transport, export_objects, profile_objects,
};
use norn_api::authz::{AccessRequest, Authorizer, Operation, ReadCapability, ReadRequest};
use norn_api::definition_routes::DefinitionKinds;
use norn_api::flow_question::question_step_codes as qcodes;
use norn_api::host::DevHost;
use norn_api::object_routes::ObjectAccess;
use norn_api::refusal::Refusal;
use norn_api::scope::{CellScope, ScopeQuery};
use norn_api::timers::next_due;
use norn_cell::analytics::{
    AnalyticalEngineId, EngineCapabilities, FrontierResponse, ProfileRequest, ProfileResponse,
    ReadSnapshot, SnapshotProvenance, Source,
};
use norn_cell::compute::{ALL_MEMBERS, Freshness};
use norn_cell::engine::NativeEngine;
use norn_cell::flow_run::RunStarter;
use norn_cell::{
    CommitBatch, FactWriteRow, HostStore, InstalledDefinitionInput, LinkChange, MAIN_WORLD, Model,
    ObjectRecord, StoreOptions,
};
use norn_cell_do::connect::Connect;
use norn_cell_do::policy::{CallerSlot, DEMO_GRANTS, ReadPolicy, collection_access};
use norn_cell_do::principal::{FIXTURE_ROLES, FixturePrincipals, PrincipalResolver, RequestScope};
use norn_cell_do::questions::DerivedQuestions;
use norn_cell_do::run_due_with_runtime;
use norn_cell_do::server::{self, Response};
use norn_cell_do::tenant::{Served, Tenant};
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use norn_kernel::{
    ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest, FactKey,
};
use norn_testkit::insta;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

const SCOPE: &str = "orgId=org_demo&environmentId=dev";
const ADM: Option<&str> = Some("Bearer fixture:admin@demo");
const MEM: Option<&str> = Some("Bearer fixture:member@demo");
const BLD: Option<&str> = Some("Bearer fixture:blind@demo");
const PRT: Option<&str> = Some("Bearer fixture:partial@demo");
const RBL: Option<&str> = Some("Bearer fixture:row_blind@demo");
const RCD: Option<&str> = Some("Bearer fixture:row_cond@demo");
const ORD: Option<&str> = Some("Bearer fixture:order_only@demo");
const BAD: Option<&str> = Some("Bearer fixture:blind_admin@demo");
const BAS: Option<&str> = Some("Bearer fixture:base_only@demo");
const FIXTURES: &[(&str, &[&str])] = &[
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
const T0_S: u64 = T0 / 1_000;
const GRUN: &str = "ops.QuestionGuardRun";
const TRUN: &str = "ops.TransitiveGuardRun";
const QID: &str = "freshness.order_line_qty";
const RAQ: &str = "freshness.run_a_weight";
const GFLOW: &str = "ops.question_guard";
const TFLOW: &str = "ops.transitive_guard";
const DFLOW: &str = "ops.decide_then_question";
const MFLOW: &str = "ops.timer_question_guard";
const GUARD_IR: &str = include_str!("../../../tools/norn-ts/fixtures/flows/question-guard.ir.json");
const DECIDE_IR: &str =
    include_str!("../../../tools/norn-ts/fixtures/flows/decide-then-question.ir.json");
const TIMER_IR: &str =
    include_str!("../../../tools/norn-ts/fixtures/flows/timer-question-guard.ir.json");
const ERP_CFG: &str = r#"[{"id":"erpnext.rest","system":"erpnext","label":"ERPNext REST","connector":"erpnext.rest.connector","mapping":"erpnext.rest.mapping","instance":"sandbox","baseUrl":"http://erpnext.example:8000","orgId":"org_demo","environmentId":"dev","secretRefs":["erpnext_rest_token"],"headers":{"X-Frappe-Site-Name":"frontend"}}]"#;
const ALT_CFG: &str = r#"[{"id":"erpnext.rest","system":"erpnext","label":"ERPNext REST","connector":"erpnext.alt.connector","mapping":"erpnext.rest.mapping","instance":"sandbox","baseUrl":"http://erpnext.example:8000","orgId":"org_demo","environmentId":"dev","secretRefs":["erpnext_rest_token"],"headers":{"X-Frappe-Site-Name":"frontend"}}]"#;
const TWO_CFG: &str = r#"[{"id":"erpnext.rest","system":"erpnext","label":"ERPNext Primary","connector":"erpnext.rest.connector","mapping":"erpnext.rest.mapping","instance":"primary","baseUrl":"http://erpnext.example:8000","orgId":"org_demo","environmentId":"dev","secretRefs":["erpnext_rest_token"]},{"id":"erpnext.secondary","system":"erpnext","label":"ERPNext Secondary","connector":"erpnext.rest.connector","mapping":"erpnext.rest.mapping","instance":"secondary","baseUrl":"http://erpnext.example:8000","orgId":"org_demo","environmentId":"dev","secretRefs":["erpnext_rest_token"]}]"#;

#[expect(clippy::expect_used, reason = "parse the test JSON fixture")]
#[rustfmt::skip]
fn j(s: &str) -> Value { serde_json::from_str(s).expect("valid JSON fixture") }
#[expect(clippy::expect_used, reason = "read and parse the named fixture")]
#[rustfmt::skip]
fn load_art(path: &str) -> ArtifactEnvelope { serde_json::from_str(&std::fs::read_to_string(root().join(path)).expect(path)).expect(path) }
#[rustfmt::skip]
fn scope_q() -> ScopeQuery { ScopeQuery { org_id: Some("org_demo".into()), environment_id: Some("dev".into()) } }
#[rustfmt::skip]
fn def_chg() -> Value { json!({"_tag": "Refused", "code": qcodes::DEFINITION_CHANGED}) }
#[rustfmt::skip]
fn occ_prop() -> Value { j(r#"{"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"}}"#) }
#[rustfmt::skip]
fn amt_prop() -> Value { j(r#"{"id":"amount","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"}}}"#) }

struct Policy {
    reads: ReadPolicy,
    caller: Arc<CallerSlot>,
}
#[rustfmt::skip]
impl Policy {
    fn decide(&self, act: &str, tgt: &FactKey, den: ActionDenial) -> Result<(), ActionDenial> {
        let ok = self.caller.current().is_some_and(|c| {
            !c.roles.is_empty()
                && matches!(c.subject_id.as_str(), "admin@demo" | "member@demo")
                && tgt.object_type.as_str() == "constitution.Melt"
                && matches!(act, "constitution.melt.convert" | "norn.read")
        });
        if ok { Ok(()) } else { Err(den) }
    }
}
#[rustfmt::skip]
impl Authorizer for Policy {
    fn authorize(&self, r: &AccessRequest<'_>) -> Result<(), Refusal> {
        if matches!(r.operation, Operation::CallAction(_)) && r.actor.is_some() { return Ok(()); }
        self.reads.authorize(r)
    }
    fn read(&self, r: &ReadRequest<'_>) -> Result<(), Refusal> {
        if let Some(c) = self.caller.current() {
            let (ty, id, sub) = (r.access.resource().object_type.as_str(), r.access.resource().id.as_str(), c.subject_id.as_str());
            let pv = sub == "partial@demo" && r.capability == ReadCapability::Values;
            let rb = sub == "row_blind@demo" && id != ty;
            let den = match ty {
                "canon.OrderLine" => matches!(sub, "blind@demo" | "blind_admin@demo") || pv || rb,
                "demo.Event" => sub == "blind@demo" || pv || rb,
                "canon.Delivery" => sub == "order_only@demo",
                "demo.SecretOrder" => sub == "base_only@demo",
                "demo.TimedOrder" => sub == "base_only@demo" || pv || rb,
                _ => false,
            };
            if den { return Err(norn_api::authz::read_denied()); }
        }
        self.reads.read(r)
    }
    fn read_unconditional(&self, r: &ReadRequest<'_>) -> bool {
        let (sub, ty) = (r.access.principal().subject_id.as_str(), r.access.resource().object_type.as_str());
        if (sub == "row_cond@demo" && ty == "canon.OrderLine")
            || (sub == "row_blind@demo" && matches!(ty, "canon.OrderLine" | "demo.Event" | "demo.TimedOrder"))
        {
            return false;
        }
        self.read(r).is_ok()
    }
    fn model_changed(&self, t: &[norn_ir::ObjectTypeDef]) { self.reads.model_changed(t); }
    fn admits_model(&self, t: &[norn_ir::ObjectTypeDef]) -> Result<(), Refusal> { self.reads.admits_model(t) }
    fn verified_principal(&self, a: &str) -> Option<RunStarter> { self.reads.verified_principal(a) }
    fn action(&self, r: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.decide(&r.action.action_id, r.target, ActionDenial::Forbidden { reason: norn_api::refusal::codes::AUTHZ_DENIED.into() })
    }
    fn action_read(&self, r: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.decide("norn.read", r.target, ActionDenial::Invisible)
    }
    fn action_read_type(&self, r: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.decide("norn.read", &FactKey::new(r.object_type.as_str(), "collection"), ActionDenial::Invisible)
    }
}

#[expect(
    clippy::expect_used,
    reason = "reopen SQLite under its active installed model"
)]
fn reopen_store(db: &std::path::Path) -> HostStore<NativeEngine> {
    let eng = NativeEngine::open(db, StoreOptions::default()).expect("open fixture database");
    let act = HostStore::read_active_definitions(&eng)
        .expect("read active definitions")
        .expect("fixture has active definitions");
    let arts = norn_api::kernel_set::retained_artifacts(&act.canonical_set)
        .expect("read retained artifacts");
    let m = norn_api::kernel_set::serving_model_installed(&arts, &act.model_hash)
        .expect("build serving model");
    HostStore::from_engine(eng, m).expect("reopen fixture store")
}

#[expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "edit the pinned guard fixture schema"
)]
fn make_meas(arts: &mut [Value], rt: &str) {
    let props = arts[0]["payload"]["objectType"]["properties"]
        .as_array_mut()
        .unwrap();
    props.push(occ_prop());
    props.push(j(
        r#"{"id":"weight","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"}}}"#,
    ));
    let rule = &mut arts[1]["payload"];
    for ptr in [
        "/inputSchema/properties/slice/properties/run/properties",
        "/outputSchema/properties/facts/items/properties/values/properties",
    ] {
        let o = rule.pointer_mut(ptr).unwrap().as_object_mut().unwrap();
        o.insert("occurred_at".into(), j(r#"{"type":"string"}"#));
        o.insert("weight".into(), j(r#"{"type":"number"}"#));
    }
    let row = rule["graph"]["nodes"][1]["content"]["rules"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|e| e["_id"] == "started/start/1")
        .unwrap();
    row["o_facts"] = json!("[{op: 'create', objectType: 'ops.QuestionGuardRun', key: event.runId, values: {run_id: event.runId, status: 'started', occurred_at: '2026-08-06T12:00:00Z', weight: 1}}, {op: 'transition', objectType: 'ops.QuestionGuardRun', key: event.runId, lifecycle: 'status', transition: 'to_awaiting_perform_check_question'}]".replace(GRUN, rt));
}

type Hook<'a> = &'a dyn Fn(&mut HostStore<NativeEngine>, &CellScope);

struct Cell {
    host: DevHost<NativeEngine>,
    principals: FixturePrincipals,
    caller: Arc<CallerSlot>,
    derived: DerivedQuestions,
    kinds: DefinitionKinds,
    scope: CellScope,
}
#[expect(clippy::unwrap_used, clippy::indexing_slicing, reason = "build and exercise the pinned question fixture")]
#[rustfmt::skip]
impl Cell {
    fn open(erp: bool, marked: bool) -> Self { Self::open_with(erp, marked, None, &[], None) }
    fn open_with(erp: bool, marked: bool, db: Option<&std::path::Path>, extra: &[ArtifactEnvelope], hook: Option<Hook<'_>>) -> Self {
        static ERPNEXT: OnceLock<(Model, InstalledDefinitionInput)> = OnceLock::new();
        let build = || {
            let mut set = crate::source_freshness::tests::catalog_artifacts(if erp { &["erpnext"] } else { &[] });
            if marked { set.push(load_art("registry/privacy/artifacts/privacy.markings.entity.json")); }
            let c = j(include_str!("../../norn-cell/tests/fixtures/constitution.json"));
            set.extend(c["withLoss"].as_array().unwrap().iter().map(|d| serde_json::from_value(d.clone()).unwrap()));
            set.extend(extra.iter().cloned());
            crate::source_freshness::tests::admit_and_build_install(&set, 1)
        };
        let (model, input) = if erp && !marked && extra.is_empty() { ERPNEXT.get_or_init(build).clone() } else { build() };
        let scope = demo_scope("org_demo", "dev");
        let mut store = match db {
            Some(p) => HostStore::open(p, model.clone(), StoreOptions::default()).unwrap(),
            None => HostStore::from_engine(crate::storage::engine().unwrap(),model.clone()).unwrap(),
        };
        store.install_definitions(model, input, Some(0), &scope.key()).unwrap();
        if marked {
            let ev = RuntimeValue::from_json(j(r#"{"type":"observation.recorded","mapped":[{"objectType":"canon.OrderLine","key":"order-marked-1","propertyProvenance":{"quantity":{"markings":["pii.contact"]}}}]}"#)).unwrap();
            crate::source_freshness::tests::commit_order_line(&mut store, &scope, T0, "order-marked-1", "42", vec![ev]);
        }
        if let Some(h) = hook { h(&mut store, &scope); }
        Self::from_store(store, scope)
    }
    fn from_store(store: HostStore<NativeEngine>, scope: CellScope) -> Self {
        let reads = ReadPolicy::compile(store.model().object_types(), &scope, &DEMO_GRANTS).unwrap();
        let caller = reads.caller();
        let principals = FixturePrincipals::new(FIXTURES, Arc::clone(&caller));
        let host = DevHost::from_store(store, scope.clone(), |c| c.payload.clone()).unwrap().with_authorizer(Policy { reads, caller: Arc::clone(&caller) });
        let kinds = DefinitionKinds::default()
            .with_roles(["viewer", "member", "admin", "owner"])
            .with_restater(norn_api::definition_routes::checker_restatement)
            .with_builtins(norn_cell::builtin_registered);
        Self { host, principals, caller, derived: DerivedQuestions::new([7; 32], scope.clone()), kinds, scope }
    }
    fn reopen(db: &std::path::Path) -> Self { Self::from_store(reopen_store(db), demo_scope("org_demo", "dev")) }
    fn call_at(&self, method: &str, path: &str, query: &str, actor: Option<&str>, body: &str, now: u64) -> (u16, Value) {
        let rt = self.derived.questions_at(&self.host, now.strict_mul(1_000)).unwrap();
        let Response { status, body } = server::handle_all(&self.host, &self.principals, Some(&rt), &self.kinds, &http_req(method, path, query, actor, now, body));
        (status, j(&body))
    }
    fn get(&self, p: &str, a: Option<&str>) -> (u16, Value) { self.call_at("GET", p, SCOPE, a, "", T0_S + 5) }
    fn post(&self, p: &str, a: Option<&str>, b: &Value) -> (u16, Value) { self.call_at("POST", p, SCOPE, a, &b.to_string(), T0_S + 5) }
    fn start(&self, f: &str, r: &str, a: Option<&str>) -> (u16, Value) { self.start_at(f, r, a, T0_S + 5) }
    fn start_at(&self, f: &str, r: &str, a: Option<&str>, now: u64) -> (u16, Value) {
        self.call_at("POST", "/v1/runs", SCOPE, a, &json!({"flow": f, "runId": r}).to_string(), now)
    }
    fn metric(&self, grain: &str, expr: &str, lnk: Option<&str>) -> String {
        let (st, doc) = self.get("/v1/questions:metrics", ADM);
        assert_eq!(st, 200);
        doc["metrics"].as_array().unwrap().iter()
            .find(|m| m["objectType"] == grain && m["expression"] == expr && lnk.is_none_or(|l| m["timeLinks"] == json!([l])))
            .unwrap()["name"].as_str().unwrap().into()
    }
    fn q(&self, (id, grain): (&str, &str), metric: &str, (group_by, window): (&Value, &Value), age: u64, ver: Option<u64>, filt: Option<Value>) {
        let mut p = json!({"irVersion": "0.1", "name": id, "objectSet": grain, "calendar": "iso_utc", "aggregate": [{"metric": metric}], "groupBy": group_by, "window": window, "freshness": {"kind": "live", "maxAgeMs": age}});
        if let Some(f) = filt { p["filter"] = f; }
        let mut b = json!({"kind": "question", "id": id, "payload": p});
        if let Some(v) = ver { b["expectedVersion"] = json!(v); }
        assert_eq!(self.post("/v1/definitions:install", ADM, &b).0, 200);
    }
    fn std_q(&self, (id, grain): (&str, &str), expr: &str, day: &str, age: u64, ver: Option<u64>, filt: Option<Value>) {
        let mut gb = vec![json!({"path": {"property": day}, "grain": "day"})];
        if matches!(grain, "canon.OrderLine" | "canon.Delivery") {
            gb.extend(["unit", "currency"].map(|p| json!({"path": {"property": p}})));
        }
        self.q((id, grain), &self.metric(grain, expr, None), (&json!(gb), &j(r#"{"start":"2026-01-01T00:00:00Z","end":"2027-01-01T00:00:00Z"}"#)), age, ver, filt);
    }
    fn ol_q(&self, age: u64, ver: Option<u64>, filt: Option<Value>) { self.std_q((QID, "canon.OrderLine"), "quantity", "due_at", age, ver, filt); }
    fn flow(&self, id: &str, arts: &[Value]) {
        let mut b = json!({"kind": "flow", "id": id, "payload": {"flow": {"id": id, "version": "1.0.0", "title": id}, "artifacts": arts}});
        let (st, adm) = self.post("/v1/definitions:admit", ADM, &b);
        assert_eq!((st, adm["admitted"].as_bool()), (200, Some(true)));
        b["signoff"] = json!({"restatementSha256": adm["restatementSha256"]});
        assert_eq!(self.post("/v1/definitions:install", ADM, &b).0, 200);
    }
    fn guard(&self, inp: Option<(&str, &str, Value)>) {
        let mut arts: Vec<Value> = serde_json::from_str(GUARD_IR).unwrap();
        if let Some((f, e, s)) = inp {
            let rule = &mut arts[1]["payload"];
            let row = rule["graph"]["nodes"][1]["content"]["rules"].as_array_mut().unwrap().iter_mut().find(|r| r["_id"] == "started/start/1").unwrap();
            row["o_commands"] = json!(format!("[{{kind: 'perform', runId: event.runId, step: 'check_question', function: 'norn.question', functionVersion: '1', idempotencyKey: event.runId + ':check_question', attempt: 1, input: {{check_question: {{question: '{QID}', {f}: {e}}}}}}}]"));
            rule["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]["properties"]["check_question"]["properties"][f] = s;
        }
        self.flow(GFLOW, &arts);
    }
    fn stale_guard(&self, meas: bool) {
        let mut arts: Vec<Value> = serde_json::from_str(GUARD_IR).unwrap();
        let fs = j(r#"{"additionalProperties":false,"required":["_tag"],"type":"object","properties":{"_tag":{"type":"string"},"code":{"type":"string"},"freshness":{"type":"string"},"complete":{"type":"boolean"},"sources":{"type":"array","items":{"type":"string"}}}}"#);
        arts[0]["payload"]["objectType"]["properties"][2]["type"]["schema"]["properties"]["failure"] = fs.clone();
        arts[1]["payload"]["inputSchema"]["properties"]["slice"]["properties"]["run"]["properties"]["slots"]["properties"]["failure"] = fs.clone();
        arts[1]["payload"]["outputSchema"]["properties"]["facts"]["items"]["properties"]["value"]["properties"]["failure"] = fs;
        let row = arts[1]["payload"]["graph"]["nodes"][1]["content"]["rules"].as_array_mut().unwrap().iter_mut().find(|e| e["_id"] == "awaiting_perform_check_question/failure/1").unwrap();
        row["o_facts"] = json!("[{op: 'set', objectType: 'ops.QuestionGuardRun', key: slice.run.run_id, property: 'slots', value: {failure: event.failure}}, {op: 'transition', objectType: 'ops.QuestionGuardRun', key: slice.run.run_id, lifecycle: 'status', transition: 'to_failed_refused'}]");
        if meas { make_meas(&mut arts, GRUN); }
        self.flow(GFLOW, &arts);
    }
    fn meas_and_trans(&self, with_trans: bool) {
        let mut arts: Vec<Value> = serde_json::from_str(GUARD_IR).unwrap();
        make_meas(&mut arts, GRUN);
        self.flow(GFLOW, &arts);
        self.std_q((RAQ, GRUN), "weight", "occurred_at", 60_000, None, None);
        if with_trans {
            let s = GUARD_IR.replace(GRUN, TRUN).replace(GFLOW, TFLOW).replace(QID, RAQ).replace("'melt-7'", "'melt-8'");
            let mut ta: Vec<Value> = serde_json::from_str(&s).unwrap();
            make_meas(&mut ta, TRUN);
            self.flow(TFLOW, &ta);
        }
    }
    fn summary(&self, id: &str, sql: &str, mat: bool, at_ms: u64) {
        let (st, comp) = self.post("/v1/transforms:compile", ADM, &json!({"id": id, "title": "Summary", "version": "0.1.0", "sql": sql}));
        assert_eq!((st, comp["admitted"].as_bool()), (200, Some(true)));
        let mut doc = comp["artifact"].clone();
        if mat {
            doc["payload"]["maintenance"] = json!("materialized");
            doc["payload"]["refresh"] = j(r#"{"policy":"manual"}"#);
        }
        self.host.install_artifacts(&[serde_json::from_value(doc).unwrap()], at_ms).unwrap();
    }
    fn upgrade_art(&self, id: &str, ver: &str) {
        let act = self.host.active_definitions().unwrap().unwrap();
        let mut arts = norn_api::kernel_set::retained_artifacts(&act.canonical_set).unwrap();
        ver.clone_into(&mut arts.iter_mut().find(|a| a.artifact_id == id).unwrap().version);
        let (m, inp) = crate::source_freshness::tests::admit_and_build_install(&arts, T0.strict_add(5_000).strict_add(act.version));
        assert_eq!(self.host.install_definitions(m, inp, Some(act.version)).unwrap().model_hash, act.model_hash);
    }
    fn sync(&self, cfg: &str, ms: u64, adv: bool) {
        let pages = crate::source_freshness::tests::erpnext_pages(adv.then_some(("2026-", "2027-")));
        crate::source_freshness::tests::sync_erpnext_host(&self.host, &self.scope, cfg, ms, pages);
    }
    fn melt(&self) -> u16 { self.get("/v1/objects/constitution.Melt/melt-7", ADM).0 }
}

struct Access(Option<AtomicUsize>);
#[rustfmt::skip]
impl ObjectAccess for Access {
    fn access(&self, sc: &CellScope, actor: &str, cap: ReadCapability, ty: &str, row: Option<&ObjectRecord>) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        if let Some(c) = &self.0 && row.is_some_and(|r| r.id != ALL_MEMBERS) { c.fetch_add(1, Ordering::SeqCst); }
        let mut req = collection_access(sc, actor, cap, ty);
        if let Some(r) = row { req.resource_mut().object_type.clone_from(&r.object_type); req.resource_mut().id.clone_from(&r.id); }
        Ok(req)
    }
}

struct MockTr(Option<String>);
#[expect(clippy::unwrap_used, reason = "encode and decode the fixture engine response")]
#[rustfmt::skip]
impl Transport for MockTr {
    fn capabilities(&self) -> EngineCapabilities { EngineCapabilities::of(AnalyticalEngineId::DuckDb) }
    fn resumed(&self) -> Option<EngineAnswer> { None }
    fn call(&self, call: &EngineCall) -> Option<EngineAnswer> {
        let pin = self.0.as_ref()?;
        let body = match call.op.as_str() {
            "frontier" => serde_json::to_string(&FrontierResponse { frontier: u64::MAX }).unwrap(),
            "profile" => {
                let req: ProfileRequest = serde_json::from_str(&call.body).unwrap();
                let Source::Mirror { world, table, frontier, scope, .. } = req.source else { return None };
                serde_json::to_string(&ProfileResponse {
                    rows: 1, quarantined: 0, columns: vec![],
                    provenance: SnapshotProvenance {
                        engine: AnalyticalEngineId::DuckDb, tenant: req.tenant, freshness: Freshness::Exact,
                        snapshot: ReadSnapshot::Mirror { world, table, frontier, scope, model_pin: req.model_pin, schema_pin: pin.clone() },
                    },
                }).unwrap()
            }
            _ => return None,
        };
        Some(EngineAnswer { op: call.op.clone(), digest: call.digest.clone(), status: 200, body })
    }
}

fn prof(
    c: &Cell,
    ty: &str,
    a: Option<&str>,
    pin: Option<String>,
) -> Result<norn_api::object_profile::NornObjectProfile, Refusal> {
    let _r = RequestScope::new(&c.principals);
    let ac = PrincipalResolver::resolve(&c.principals, a, T0_S);
    profile_objects(
        &c.host,
        &scope_q(),
        ac.as_deref(),
        ty,
        &Access(None),
        &MockTr(pin),
    )
}
fn exp(c: &Cell, ty: &str, a: Option<&str>) -> Result<(), Refusal> {
    let q = ExportQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
        columns: "status".into(),
        format: Some("jsonl".into()),
    };
    let _r = RequestScope::new(&c.principals);
    let ac = PrincipalResolver::resolve(&c.principals, a, T0_S);
    export_objects(&c.host, &q, ac.as_deref(), ty, &Access(None), &MockTr(None))
}
fn withheld(o: &Value) {
    assert!(o["withheld"] == true && o["values"].is_null());
}
fn hides(c: &Cell, g: &str, run: &str, a: Option<&str>) {
    let (st, l) = c.get(&format!("/v1/objects/{g}"), a);
    assert!(
        st == 200
            && l.get("records")
                .and_then(Value::as_array)
                .is_some_and(|records| records
                    .iter()
                    .all(|record| record.get("id").and_then(Value::as_str) != Some(run)))
    );
}
fn pt(c: &Cell, ty: &str, run: &str, a: Option<&str>, e: u16) {
    assert_eq!(
        (
            c.get(&format!("/v1/runs/{run}"), a).0,
            c.get(&format!("/v1/objects/{ty}/{run}"), a).0
        ),
        (e, e)
    );
}
fn qrows(c: &Cell, id: &str, a: Option<&str>, e: usize) {
    let (st, ans) = c.get(&format!("/v1/questions/{id}/answer"), a);
    assert_eq!(
        (
            st,
            ans.get("rows")
                .and_then(Value::as_object)
                .map(serde_json::Map::len)
        ),
        (200, Some(e))
    );
}
fn gfail(cell: &Cell, run: &str, actor: Option<&str>, state: &str, failure: &Value) {
    let (status, run_doc) = cell.start(GFLOW, run, actor);
    assert_eq!(
        (status, run_doc.get("state").and_then(Value::as_str)),
        (201, Some(state))
    );
    let (status, row) = cell.get(&format!("/v1/objects/{GRUN}/{run}"), actor);
    assert_eq!(
        (status, row.pointer("/values/slots/failure"), cell.melt()),
        (200, Some(failure), 404)
    );
}
fn approve(c: &Cell, ap: Option<&str>, now: u64, strict: bool) -> (String, Value) {
    let (_, pg) = c.call_at(
        "GET",
        "/v1/decisions",
        &format!("{SCOPE}&state=pending"),
        ap,
        "",
        T0_S + 6,
    );
    if strict {
        assert_eq!(pg.get("total").and_then(Value::as_u64), Some(1));
    }
    let Some(id) = pg
        .pointer("/items/0/id")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        unreachable!("pending fixture decision has an ID");
    };
    let (st, dec) = c.call_at(
        "POST",
        &format!("/v1/decisions/{id}:decide"),
        SCOPE,
        ap,
        r#"{"choice":"approve","idempotencyKey":"approve"}"#,
        now,
    );
    assert_eq!(st, 200);
    (id, dec)
}
#[expect(clippy::expect_used, reason = "construct the declared test artifact")]
fn entity(name: &str, obj: Value, dep: Option<&str>) -> ArtifactEnvelope {
    let (Some((ns, _)), Value::Object(mut o)) = (name.split_once('.'), obj) else {
        unreachable!()
    };
    o.insert("name".into(), json!(name));
    let deps: Vec<_> = dep.into_iter().map(|d| json!({"artifactId": format!("{d}.entity"), "kind": "entity", "required": true, "version": "0.1.0"})).collect();
    serde_json::from_value(json!({"irVersion": "0.1", "artifactId": format!("{name}.entity"), "kind": "entity", "namespace": ns, "name": name, "version": "0.1.0", "lifecycle": "active", "scope": {}, "dependencies": deps, "provenance": {"source": "system"}, "payload": {"entityVersion": "2.0", "objectType": o}})).expect("valid entity fixture")
}
fn rec(v: Value) -> BTreeMap<String, RuntimeValue> {
    let Ok(RuntimeValue::Object(m)) = RuntimeValue::from_json(v) else {
        unreachable!()
    };
    m
}
fn conn_rec(id: &str, lbl: &str, conn: &str) -> BTreeMap<String, RuntimeValue> {
    rec(
        json!({"id": id, "system": "erpnext", "label": lbl, "target": "http://erpnext.example:8000", "auth": "api_key", "status": "ok", "last_sync_started_at": "2026-08-06T12:00:00Z", "last_sync_ended_at": null, "last_trigger": "manual", "watermark": "{}", "rows_read": 0, "rows_landed": 0, "rows_quarantined": 0, "quarantine_reasons": "{}", "last_error_code": null, "last_error_message": null, "connector_id": conn, "source_schema_id": "erpnext.rest.source", "mapping_id": "erpnext.rest.mapping"}),
    )
}
fn alt_conn() -> ArtifactEnvelope {
    let mut c = load_art("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json");
    "erpnext.alt.connector".clone_into(&mut c.artifact_id);
    "Alt ERPNext connector".clone_into(&mut c.name);
    c
}
fn seed(
    st: &mut HostStore<NativeEngine>,
    sc: &CellScope,
    w: Vec<FactWriteRow>,
    l: Vec<LinkChange>,
) {
    let committed = st.commit(&CommitBatch {
        world: MAIN_WORLD.into(),
        scope: sc.key(),
        logical_time: T0,
        writes: w,
        links: l,
        ..CommitBatch::default()
    });
    assert!(committed.is_ok(), "fixture setup failed: {committed:?}");
}
fn put(ty: &str, k: &str, v: Value) -> FactWriteRow {
    FactWriteRow::Put {
        object_type: ty.into(),
        key: k.into(),
        values: rec(v),
    }
}
fn lnk(ty: &str, prop: &str, src: &str, tty: &str, tgt: &str) -> LinkChange {
    LinkChange::Add {
        object_type: ty.into(),
        link: prop.into(),
        source: src.into(),
        target: tgt.into(),
        values: BTreeMap::new(),
        target_type: Some(tty.into()),
    }
}
fn serve_t(
    tenant: &mut Tenant<NativeEngine>,
    connection: &mut Connect,
    principals: &FixturePrincipals,
    method: &str,
    path: &str,
    body: &str,
    ms: u64,
) -> Response {
    match tenant.serve(
        Some(connection),
        principals,
        &http_req(method, path, SCOPE, ADM, ms / 1_000, body),
        ms,
    ) {
        Served::Cell(r) => r,
        Served::Connect(_) => Response {
            status: 500,
            body: "unexpected connect".into(),
        },
    }
}

#[test]
#[rustfmt::skip]
fn question_guard_follows_sync_authority_markings_pin_and_overrides() {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Out { Denied, Stale, Conv }
    let dir = tempfile::tempdir().unwrap();
    let seed_db = dir.path().join("seed.sqlite");
    {
        let c = Cell::open_with(true, false, Some(&seed_db), &[], None);
        c.ol_q(60_000, None, None);
        c.guard(None);
    }
    crate::hosted::assert_hegel(2, |tc| {
        use norn_testkit::hegel::generators::integers;
        let case = tempfile::tempdir_in(dir.path()).unwrap();
        let db = case.path().join("cell.sqlite");
        std::fs::copy(&seed_db, &db).unwrap();
        let c = Cell::reopen(&db);
        let fresh = tc.draw(integers::<u64>().min_value(5).max_value(59));
        let stale = tc.draw(integers::<u64>().min_value(61).max_value(180));
        let resync = stale + 1;
        let (mut last_sync, mut conv) = (None::<u64>, false);
        for (id, age, ok, sync) in [("unsynced", 5, true, None), ("current-blind", fresh, false, Some(0)), ("aged-blind", stale, false, None), ("aged", stale, true, None), ("refreshed", resync + fresh, true, Some(resync))] {
            if let Some(at) = sync { c.sync(ERP_CFG, T0 + at * 1_000, last_sync.is_some()); last_sync = Some(at); }
            let exp = if !ok { Out::Denied } else if last_sync.is_none_or(|s| age.saturating_sub(s) > 60) { Out::Stale } else { conv = true; Out::Conv };
            let (caller, now) = (if ok { ADM } else { BLD }, T0_S + age);
            let (st, run) = c.start_at(GFLOW, id, caller, now);
            assert_eq!((st, run["state"].as_str(), run["terminal"].as_bool()), (201, Some(if exp == Out::Denied { "failed_denied" } else { "completed" }), Some(true)));
            let p = format!("/v1/objects/{GRUN}/{id}");
            let (st, obj) = c.call_at("GET", &p, SCOPE, caller, "", now);
            assert_eq!(st, 200);
            match exp {
                Out::Denied => assert!(obj["values"]["slots"]["failure"] == j(r#"{"_tag":"Denied"}"#) && obj.pointer("/values/slots/bindings").is_none()),
                Out::Stale => assert_eq!(obj["values"]["slots"]["result"]["outcome"], "withheld_stale"),
                Out::Conv => {
                    assert!(obj["values"]["slots"]["result"]["outcome"] == "converted" && !obj["values"]["slots"]["result"]["queryPin"].as_str().unwrap_or_default().is_empty());
                    for (a, code) in [(BLD, 404), (PRT, 200)] {
                        let (s, r) = c.call_at("GET", &p, SCOPE, a, "", now);
                        assert_eq!(s, code);
                        if code == 200 { withheld(&r); }
                        assert_eq!(c.call_at("GET", &format!("{p}/history"), SCOPE, a, "", now).0, 404);
                    }
                    hides(&c, GRUN, id, BLD);
                }
            }
            assert_eq!((c.melt(), c.caller.current()), (if conv { 200 } else { 404 }, None));
        }
    });

    let pschema = j(r#"{"type":"object","additionalProperties":false,"required":["artifactId","version"],"properties":{"artifactId":{"type":"string"},"version":{"type":"string"},"digest":{"type":"string"},"definitionsVersion":{"type":"integer"}}}"#);
    for (id, pin, st, fail) in [
        ("marked", None, "failed_denied", j(r#"{"_tag":"Denied"}"#)),
        ("pin-mismatch", Some("{artifactId: 'freshness.order_line_qty', version: '99'}"), "failed_refused", json!({"_tag": "Refused", "code": qcodes::PIN_MISMATCH})),
    ] {
        let c = Cell::open(pin.is_some(), pin.is_none());
        c.ol_q(60_000, None, None);
        c.guard(pin.map(|p| ("pin", p, pschema.clone())));
        if pin.is_some() { c.sync(ERP_CFG, T0, false); }
        gfail(&c, id, ADM, st, &fail);
    }
    for (fld, expr, filt, code) in [
        ("status", "{status: 'cancelled'}", Some(j(r#"[{"path":{"property":"status"},"operator":"eq","value":"promised"}]"#)), qcodes::INVALID_PARAM),
        ("unit", "{unit: 'g'}", None, qcodes::UNSUPPORTED_PARAMS),
    ] {
        let c = Cell::open(true, false);
        c.ol_q(60_000, None, filt);
        c.guard(Some(("params", expr, json!({"type": "object", "additionalProperties": false, "required": [fld], "properties": {(fld): {"type": "string"}}}))));
        c.sync(ERP_CFG, T0, false);
        gfail(&c, "ov-adm", ADM, "failed_refused", &json!({"_tag": "Refused", "code": code}));
        gfail(&c, "ov-bld", BLD, "failed_denied", &j(r#"{"_tag":"Denied"}"#));
    }
}

#[test]
#[rustfmt::skip]
fn approval_drift_fencing_decider_isolation_and_replay_gate() {
crate::storage::check(|| {
    type ApprovalDriftCase = (&'static str, Option<fn() -> Cell>, fn(&Cell));
    let dir = tempfile::tempdir().unwrap();
    let seed_db = dir.path().join("seed.sqlite");
    let prep = |c: &Cell| {
        c.ol_q(60_000, None, None);
        c.flow(DFLOW, &serde_json::from_str::<Vec<Value>>(DECIDE_IR).unwrap());
        c.sync(ERP_CFG, T0, false);
    };
    prep(&Cell::open_with(true, false, Some(&seed_db), &[], None));
    let bound_cell = || {
        let mut c = load_art("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json");
        "erpnext.bound.connector".clone_into(&mut c.artifact_id);
        "Bound".clone_into(&mut c.name);
        c.dependencies.clear();
        let mut pj = serde_json::to_value(c.payload.to_json_value()).unwrap();
        (pj["extensions"], pj["mappings"]) = (j("{}"), j("[]"));
        c.payload = norn_ir::ArtifactPayload::from_kind_json(&c.kind(), serde_json::from_value(pj).unwrap()).unwrap();
        Cell::open_with(true, false, None, &[c], Some(&|st, sc| seed(st, sc, vec![FactWriteRow::Put { object_type: "source.Connection".into(), key: "erpnext.bound".into(), values: conn_rec("erpnext.bound", "Bound", "erpnext.bound.connector") }], vec![])))
    };
    let cases: [ApprovalDriftCase; 4] = [
        ("retained-question", None, |c| c.ol_q(30_000, Some(1), None)),
        ("mapping-dependency", None, |c| c.upgrade_art("erpnext.rest.mapping", "0.2.1")),
        ("persisted-connector", Some(bound_cell), |c| c.upgrade_art("erpnext.bound.connector", "0.1.1")),
        ("persisted-binding", Some(|| Cell::open_with(true, false, None, &[alt_conn()], None)), |c| {
            let v = c.host.active_definitions_version().unwrap().unwrap();
            c.sync(ALT_CFG, T0 + 5_500, true);
            assert_eq!(c.host.active_definitions_version().unwrap().unwrap(), v);
        }),
    ];
    for (case, open, drift) in cases {
        let c = if let Some(f) = open { let c = f(); prep(&c); c } else {
            let p = dir.path().join(format!("{case}.sqlite"));
            std::fs::copy(&seed_db, &p).unwrap();
            Cell::reopen(&p)
        };
        assert_eq!(c.start(DFLOW, case, MEM).1["state"], "awaiting_perform_ask_review");
        drift(&c);
        assert_eq!((approve(&c, ADM, T0_S + 6, true).1["run"]["state"].as_str(), c.melt()), (Some("failed_refused"), 404));
        assert_eq!(c.get(&format!("/v1/objects/ops.DecideThenQuestionRun/{case}"), ADM).1["values"]["slots"]["failure"], def_chg());
    }
    let db = dir.path().join("second-conn.sqlite");
    std::fs::copy(&seed_db, &db).unwrap();
    assert_eq!(Cell::reopen(&db).start(DFLOW, "second-conn", MEM).1["state"], "awaiting_perform_ask_review");
    {
        use norn_kernel::{CellCommit, CellHost as _, FactMutation, FactVersion, FactWrite, LogicalTime};
        let mut sc = norn_cell::SqliteCell::<RuntimeValue, norn_kernel::cell_host::JsonObject, norn_kernel::cell_host::JsonObject, NativeEngine>::new(reopen_store(&db), "org_demo/dev", |cmd| cmd.payload.clone()).unwrap();
        sc.advance_to(LogicalTime::from_millis(T0 + 5_500));
        sc.commit(CellCommit { writes: vec![FactWrite { key: FactKey::new("source.Connection", "erpnext.rest.second"), expected: FactVersion(0), mutation: FactMutation::Put { values: conn_rec("erpnext.rest.second", "Second", "erpnext.rest.connector") } }], ..CellCommit::empty() }).unwrap();
    }
    let c = Cell::reopen(&db);
    assert_eq!(approve(&c, ADM, T0_S + 6, false).1["run"]["state"], "failed_refused");
    assert_eq!(c.get("/v1/objects/ops.DecideThenQuestionRun/second-conn", ADM).1["values"]["slots"]["failure"], def_chg());

    let p_esc = dir.path().join("esc.sqlite");
    std::fs::copy(&seed_db, &p_esc).unwrap();
    let c = Cell::reopen(&p_esc);
    assert_eq!(c.start(DFLOW, "q-no-esc", BLD).1["state"], "awaiting_perform_ask_review");
    assert_eq!((approve(&c, ADM, T0_S + 6, true).1["run"]["state"].as_str(), c.melt(), c.caller.current()), (Some("failed_denied"), 404, None));
    assert_eq!(c.get("/v1/objects/ops.DecideThenQuestionRun/q-no-esc", BLD).1["values"]["slots"]["failure"], j(r#"{"_tag":"Denied"}"#));

    let p_rep = dir.path().join("rep.sqlite");
    std::fs::copy(&seed_db, &p_rep).unwrap();
    let c = Cell::reopen(&p_rep);
    assert_eq!(c.start(DFLOW, "q-rep", ADM).1["state"], "awaiting_perform_ask_review");
    let (id, first) = approve(&c, BAD, T0_S + 6, true);
    assert!(first["outcome"] == "decided" && first["run"]["state"] != "completed" && c.get("/v1/runs/q-rep", ADM).1["state"] == "completed");
    let (st, rep) = c.call_at("POST", &format!("/v1/decisions/{id}:decide"), SCOPE, BAD, r#"{"choice":"approve","idempotencyKey":"approve"}"#, T0_S + 7);
    assert_eq!((st, rep["outcome"].as_str(), rep["decision"]["id"].as_str(), rep["decision"]["choice"].as_str()), (200, Some("replayed"), Some(id.as_str()), Some("approve")));
    assert!(!rep["receipt"]["receiptHash"].as_str().unwrap_or_default().is_empty() && rep["run"]["state"].is_null());
});
}

#[test]
#[rustfmt::skip]
fn unsynced_visibility_timer_wake_and_configured_bindings() {
crate::storage::check(|| {
    let cell = Cell::open(true, false);
    cell.ol_q(60_000, None, None);
    cell.stale_guard(false);
    for (run, starter, sees) in [("member", MEM, false), ("admin", ADM, true)] {
        assert_eq!(cell.start(GFLOW, run, starter).1["state"], "failed_refused");
        let f = &cell.get(&format!("/v1/objects/{GRUN}/{run}"), starter).1["values"]["slots"]["failure"];
        assert_eq!((f["_tag"].as_str(), !f["sources"].as_array().unwrap().is_empty()), (Some("StaleSource"), sees));
    }
    pt(&cell, GRUN, "admin", MEM, 404);

    let cell = Cell::open(true, false);
    cell.ol_q(60_000, None, None);
    cell.flow(MFLOW, &serde_json::from_str::<Vec<Value>>(TIMER_IR).unwrap());
    cell.sync(ERP_CFG, T0, false);
    let (st, started) = cell.start_at(MFLOW, "q-timer-1", ADM, T0_S + 5);
    assert_eq!((st, started["state"].as_str(), started["terminal"].as_bool(), cell.melt(), cell.caller.current()), (201, Some("sleeping_wait_sync"), Some(false), 404, None));
    let due = next_due(&cell.host).unwrap().unwrap();
    assert_eq!(due, (T0_S + 5) * 1_000 + 10_000);
    let rt = cell.derived.questions_at(&cell.host, due).unwrap();
    let w = run_due_with_runtime(&cell.host, &cell.caller, FIXTURE_ROLES, Some(&rt), due).unwrap();
    assert!(w.timers == 1 && w.steps >= 1 && w.failed.is_empty() && w.next.is_none() && cell.caller.current().is_none() && cell.melt() == 200);
    let r = cell.get("/v1/runs/q-timer-1", ADM).1;
    let obj = cell.get("/v1/objects/ops.TimerQuestionGuardRun/q-timer-1", ADM).1;
    assert!(r["state"] == "completed" && r["terminal"] == true && obj["values"]["slots"]["result"]["outcome"] == "converted" && !obj["values"]["slots"]["result"]["queryPin"].as_str().unwrap_or_default().is_empty());

    let vars = r#"{"NORN_SECRET_ERPNEXT_REST_TOKEN":"key:secret","NORN_SOURCE_ALLOWED_HOSTS":"erpnext.example"}"#;
    for (drift, s_cfg, w_cfg, r_cfg) in [(0, TWO_CFG, TWO_CFG, TWO_CFG), (1, ERP_CFG, TWO_CFG, ERP_CFG), (2, ERP_CFG, ALT_CFG, ALT_CFG)] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cell.sqlite");
        {
            let extra = if drift == 2 { vec![alt_conn()] } else { vec![] };
            let s = Cell::open_with(true, false, Some(&db), &extra, None);
            s.ol_q(60_000, None, None);
            s.flow(MFLOW, &serde_json::from_str::<Vec<Value>>(TIMER_IR).unwrap());
            if drift != 2 { s.sync(ERP_CFG, T0, false); }
        }
        let sc = demo_scope("org_demo", "dev");
        let mut t = Tenant::open(sc.clone(), &DEMO_GRANTS, Box::new(move || NativeEngine::open(&db, StoreOptions::default()).map_err(|e| e.to_string())), Some(&[7; 32])).unwrap();
        let p = FixturePrincipals::new(FIXTURES, t.caller());
        let (mut sc_c, wc, mut rc) = (Connect::new(&sc, s_cfg, vars).unwrap(), Connect::new(&sc, w_cfg, vars).unwrap(), Connect::new(&sc, r_cfg, vars).unwrap());
        let st = serve_t(&mut t, &mut sc_c, &p, "POST", "/v1/runs", &json!({"flow": MFLOW, "runId": "cfg"}).to_string(), (T0_S + 5) * 1_000);
        assert_eq!((st.status, crate::hosted::json_of(&st)["state"].as_str()), (201, Some("sleeping_wait_sync")));
        let due = t.next_due().unwrap().unwrap();
        let w = t.run_due(Some(&wc), due).unwrap();
        assert!(w.timers == 1 && w.steps >= 1 && (drift == 1 || w.failed.is_empty()));
        let obj = j(&serve_t(&mut t, &mut rc, &p, "GET", "/v1/objects/ops.TimerQuestionGuardRun/cfg", "", due).body);
        if drift == 0 {
            assert_eq!(obj["values"]["slots"]["result"]["outcome"], "withheld_stale");
            assert_eq!(serve_t(&mut t, &mut rc, &p, "GET", "/v1/objects/constitution.Melt/melt-7", "", due).status, 404);
        } else {
            assert_eq!(obj["values"]["slots"]["failure"], def_chg());
        }
    }
});
}

#[test]
#[rustfmt::skip]
fn inherited_clearance_transitive_routes_transforms_and_isolation() {
crate::storage::check(|| {
    use std::fmt::Write as _;
    let obj_p = "/v1/objects/ops.TransitiveGuardRun/transitive";
    for synced in [true, false] {
        let c = Cell::open(true, false);
        c.ol_q(60_000, None, None);
        let first_st = if synced {
            c.meas_and_trans(true);
            c.std_q(("test.tr_cnt", TRUN), "weight", "occurred_at", 60_000, None, None);
            c.sync(ERP_CFG, T0, false);
            "completed"
        } else {
            c.stale_guard(true);
            c.std_q((RAQ, GRUN), "weight", "occurred_at", 60_000, None, None);
            let s = GUARD_IR.replace(GRUN, TRUN).replace(GFLOW, TFLOW).replace(QID, RAQ).replace("'melt-7'", "'melt-8'");
            let mut ta: Vec<Value> = serde_json::from_str(&s).unwrap();
            make_meas(&mut ta, TRUN);
            c.flow(TFLOW, &ta);
            "failed_refused"
        };
        assert_eq!(c.start_at(GFLOW, "source-run", ADM, T0_S + 5).1["state"], first_st);
        assert_eq!(c.start_at(TFLOW, "transitive", ADM, T0_S + 6).1["state"], "completed");
        pt(&c, TRUN, "transitive", ADM, 200);
        let rdrs: &[(Option<&str>, u16)] = if synced { &[(BLD, 404), (PRT, 200)] } else { &[(MEM, 404)] };
        for &(rdr, exp_st) in rdrs {
            let (st, obj) = c.get(obj_p, rdr);
            assert_eq!(st, exp_st);
            if st == 200 { withheld(&obj); }
            assert_eq!((c.get("/v1/runs/transitive", rdr).0, exp(&c, TRUN, rdr).unwrap_err().status), (404, 403));
            if synced { qrows(&c, "test.tr_cnt", rdr, 0); }
        }
        if synced {
            hides(&c, TRUN, "transitive", BLD);
            assert_eq!(c.get(&format!("{obj_p}/history"), BLD).0, 404);
            qrows(&c, "test.tr_cnt", ADM, 1);
        }
    }

    let c = Cell::open(true, false);
    c.ol_q(60_000, None, None);
    c.meas_and_trans(true);
    c.sync(ERP_CFG, T0, false);
    assert_eq!((c.start(GFLOW, "reader-matrix", ADM).1["state"].as_str(), c.melt()), (Some("completed"), 200));
    let path = format!("/v1/objects/{GRUN}/reader-matrix");
    let mut out = String::new();
    for (name, auth, retry) in [("admin", ADM, true), ("member", MEM, false), ("blind", BLD, false), ("partial", PRT, false), ("row blind", RBL, true), ("row conditional", RCD, true)] {
        let (os, obj) = c.get(&path, auth);
        if auth == PRT { withheld(&obj); }
        writeln!(out, "{name}: object {os}, run {}", c.get("/v1/runs/reader-matrix", auth).0).unwrap();
        if retry { writeln!(out, "  retry {}", c.start_at(GFLOW, "reader-matrix", auth, T0_S + 6).0).unwrap(); }
        if matches!(auth, BLD | PRT | RBL | RCD) { assert_eq!(c.get(&format!("{path}/history"), auth).0, 404); }
        if matches!(auth, BLD | RBL | RCD) { hides(&c, GRUN, "reader-matrix", auth); }
        if matches!(auth, BLD | PRT) {
            assert_eq!(exp(&c, GRUN, auth).unwrap_err().status, 403);
            qrows(&c, RAQ, auth, 0);
        }
    }
    qrows(&c, RAQ, ADM, 1);
    insta::assert_snapshot!(out, @r"
        admin: object 200, run 200
          retry 200
        member: object 200, run 200
        blind: object 404, run 404
        partial: object 200, run 404
        row blind: object 404, run 404
          retry 409
        row conditional: object 404, run 404
          retry 409
    ");

    assert_eq!(c.start_at(TFLOW, "q-iso-trans", ADM, T0_S + 7).1["state"], "completed");
    c.summary("ops.run_summary", r#"SELECT r.run_id AS run_id, r.status AS status FROM "ops.QuestionGuardRun" r"#, true, T0 + 8_000);
    let tp = "/v1/transforms/ops.run_summary/rows";
    for rdr in [BLD, PRT] {
        assert_eq!((c.get(tp, rdr).0, prof(&c, GRUN, rdr, None).unwrap_err().status), (403, 403));
    }
    let pin = c.host.analytics_tables().unwrap().into_iter().find(|t| t.name == GRUN).unwrap().pin;
    assert_eq!(prof(&c, GRUN, ADM, Some(pin)).unwrap().rows, 1);
    let now = norn_kernel::LogicalTime::from_millis(T0 + 10_000);
    let cnt = Access(Some(AtomicUsize::new(0)));
    {
        let _r = RequestScope::new(&c.principals);
        let b = PrincipalResolver::resolve(&c.principals, BLD, T0_S);
        assert_eq!(norn_api::transform_routes::get_transform_rows(&c.host, &scope_q(), b.as_deref(), "ops.run_summary", &norn_api::transform_routes::TransformRowsParams::default(), &cnt, now).unwrap_err().status, 403);
        assert_eq!(norn_api::transform_routes::refresh_transform(&c.host, &scope_q(), b.as_deref(), "ops.run_summary", &cnt, now).unwrap_err().status, 403);
    }
    assert_eq!(cnt.0.as_ref().unwrap().load(Ordering::SeqCst), 0);
    {
        let _r = RequestScope::new(&c.principals);
        let a = PrincipalResolver::resolve(&c.principals, ADM, T0_S);
        norn_api::transform_routes::refresh_transform(&c.host, &scope_q(), a.as_deref(), "ops.run_summary", &cnt, now).unwrap();
    }
    assert!(cnt.0.as_ref().unwrap().load(Ordering::SeqCst) > 0 && c.get(tp, ADM).1["rows"].as_array().map(Vec::len) == Some(1));

    c.std_q((QID, "canon.Delivery"), "quantity", "occurred_at", 60_000, Some(1), None);
    assert_eq!(c.start_at(GFLOW, "q-iso-b", ADM, T0_S + 11).0, 201);
    pt(&c, TRUN, "q-iso-trans", BLD, 404);
    pt(&c, GRUN, "q-iso-b", ADM, 200);
    pt(&c, GRUN, "q-iso-b", ORD, 404);
    pt(&c, GRUN, "reader-matrix", ORD, 200);
    pt(&c, TRUN, "q-iso-trans", ORD, 200);
    assert_eq!((exp(&c, GRUN, ORD).unwrap_err().status, prof(&c, GRUN, ORD, None).unwrap_err().status), (403, 403));
});
}

#[test]
#[rustfmt::skip]
fn linked_targets_subtypes_keyed_revision_scenarios_and_named_runtime() {
crate::storage::check(|| {
    type LinkedTargetCase = (Vec<ArtifactEnvelope>, Hook<'static>, &'static str, &'static str, Option<&'static str>);
    let lg = |g: &str, l: &str, t: &str, d: Option<&str>| entity(g, json!({"properties": [amt_prop()], "links": [{"id": l, "target": t, "cardinality": {"to": "one", "from": "many"}}]}), d);
    let sub = |n: &str, b: &str, p: Value| entity(n, json!({"extends": b, "properties": p}), Some(b));
    let aug = j(r#"{"start":"2026-08-01T00:00:00Z","end":"2026-08-10T00:00:00Z"}"#);
    let cases: [LinkedTargetCase; 2] = [
        (vec![entity("demo.Event", json!({"properties": [occ_prop()]}), None), lg("demo.Entry", "event", "demo.Event", Some("demo.Event"))],
         &|st, sc| seed(st, sc, vec![put("demo.Event", "ev-1", j(r#"{"occurred_at":"2026-08-06T12:00:00Z"}"#)), put("demo.Entry", "en-1", j(r#"{"amount":25}"#))], vec![lnk("demo.Entry", "event", "en-1", "demo.Event", "ev-1")]),
         "demo.Entry", "event", BLD),
        (vec![lg("demo.BaseOrder", "parent_order", "demo.TimedOrder", None), sub("demo.TimedOrder", "demo.BaseOrder", json!([occ_prop()]))],
         &|st, sc| seed(st, sc, vec![put("demo.TimedOrder", "ord-t", j(r#"{"occurred_at":"2026-08-06T12:00:00Z","amount":5}"#)), put("demo.BaseOrder", "ord-c", j(r#"{"amount":30}"#))], vec![lnk("demo.BaseOrder", "parent_order", "ord-c", "demo.TimedOrder", "ord-t")]),
         "demo.BaseOrder", "parent_order", BAS),
    ];
    for (arts, hook, grain, l, no_pop) in cases {
        let c = Cell::open_with(false, false, None, &arts, Some(hook));
        let m = c.metric(grain, "amount", Some(l));
        c.q((QID, grain), &m, (&json!([{"path": {"links": [l], "property": "occurred_at"}, "grain": "day"}]), &aug), 60_000, None, None);
        c.guard(None);
        for (id, a) in [("no-pop", no_pop), ("no-val", PRT), ("no-row", RBL)] {
            assert_eq!(c.start(GFLOW, id, a).1["state"], "failed_denied");
        }
        assert_eq!(c.start_at(GFLOW, "clear", ADM, T0_S + 6).1["state"], "completed");
    }

    let base = entity("ops.BaseGuardRun", j(r#"{"properties":[{"id":"audit_tag","type":{"kind":"text"},"constraints":{"nullable":true}}]}"#), None);
    let c = Cell::open_with(true, false, None, &[base], None);
    c.ol_q(60_000, None, None);
    let mut fa: Vec<Value> = serde_json::from_str(GUARD_IR).unwrap();
    fa[0]["payload"]["objectType"]["extends"] = json!("ops.BaseGuardRun");
    fa[0]["dependencies"] = j(r#"[{"artifactId":"ops.BaseGuardRun.entity","kind":"entity","required":true,"version":"0.1.0"}]"#);
    c.flow(GFLOW, &fa);
    c.sync(ERP_CFG, T0, false);
    assert_eq!(c.start(GFLOW, "q-sub-1", ADM).1["state"], "completed");
    assert_eq!((c.get("/v1/objects/ops.BaseGuardRun/q-sub-1", BLD).0, c.get("/v1/objects/ops.BaseGuardRun/q-sub-1", ADM).0), (404, 200));
    assert_eq!(c.get("/v1/objects/ops.BaseGuardRun", BLD).1["records"], json!([]));
    assert_eq!((exp(&c, "ops.BaseGuardRun", BLD).unwrap_err().status, prof(&c, "ops.BaseGuardRun", BLD, None).unwrap_err().status), (403, 403));
    c.summary("ops.base_run_summary", r#"SELECT r.id AS id FROM "ops.BaseGuardRun" r"#, false, T0 + 6_000);
    assert_eq!((c.get("/v1/transforms/ops.base_run_summary/rows", BLD).0, c.get("/v1/transforms/ops.base_run_summary/rows", ADM).1["rows"].as_array().map(Vec::len)), (403, Some(1)));

    let sec = vec![entity("demo.BaseOrder", json!({"properties": [occ_prop(), amt_prop()]}), None), sub("demo.SecretOrder", "demo.BaseOrder", j("[]"))];
    let c = Cell::open_with(false, false, None, &sec, Some(&|st, sc| seed(st, sc, vec![put("demo.SecretOrder", "sec-1", j(r#"{"occurred_at":"2026-08-06T12:00:00Z","amount":77}"#))], vec![])));
    c.q((QID, "demo.BaseOrder"), &c.metric("demo.BaseOrder", "amount", None), (&j(r#"[{"path":{"property":"occurred_at"},"grain":"day"}]"#), &aug), 60_000, None, None);
    c.guard(None);
    assert_eq!(c.start(GFLOW, "q-csub", ADM).1["state"], "completed");
    pt(&c, GRUN, "q-csub", BAS, 404);
    hides(&c, GRUN, "q-csub", BAS);
    assert_eq!(c.get("/v1/runs/q-csub", ADM).0, 200);

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("cell.sqlite");
    let (commits, obs) = {
        let c = Cell::open_with(true, false, Some(&db), &[], None);
        c.ol_q(60_000, None, None);
        c.guard(None);
        c.sync(ERP_CFG, T0, false);
        assert_eq!(c.start(GFLOW, "q-rev", ADM).1["state"], "completed");
        let hist = c.get("/v1/objects/ops.QuestionGuardRun/q-rev/history", ORD).1;
        let rev = hist["versions"].as_array().unwrap().iter().find_map(|v| v["values"]["slots"]["bindings"]["ans"]["revision"].as_object()).unwrap();
        let (seq, com) = (rev["seq"].as_u64().unwrap(), rev["commits"].as_u64().unwrap());
        assert!(seq > 0 && com > 0);
        (com, rev["hash"].as_str().unwrap().to_owned())
    };
    let raw = reopen_store(&db).read().receipt_at(commits).unwrap().unwrap().body.ledger_head;
    assert!(obs != raw && obs == norn_cell::compute::lineage::keyed_revision_handle(&[7_u8; 32], &raw));

    for retired in [false, true] {
        let mut c = Cell::open(false, false);
        c.ol_q(60_000, None, None);
        if retired { assert_eq!(c.post(&format!("/v1/definitions/{QID}:retire"), ADM, &j(r#"{"expectedVersion":1}"#)).0, 200); }
        c.host = c.host.with_forker(norn_api::scenarios::Forker::copying(), norn_api::scenarios::MAX_FORK_BYTES);
        let id = c.post("/v1/scenarios:fork", ADM, &j(r#"{"name":"questions"}"#)).1["id"].as_str().unwrap().to_owned();
        let (st, ans) = c.get(&format!("/v1/scenarios/{id}/questions/{QID}/answer"), ADM);
        if retired {
            assert!(matches!(st, 403 | 404));
        } else {
            assert_eq!((st, ans["simulated"].as_bool(), c.get(&format!("/v1/questions/{QID}/answer"), ADM).0), (200, Some(true), 200));
            let (st, diff) = c.call_at("GET", &format!("/v1/scenarios/{id}:diff"), &format!("{SCOPE}&question={QID}"), ADM, "", T0_S + 5);
            assert!(st == 200 && diff.pointer("/metrics/0/comparison").is_some_and(Value::is_object));
        }
    }

    let sc = demo_scope("org_demo", "dev");
    let an = norn_cell_do::analytics::provision(crate::storage::engine().unwrap(), &sc).unwrap();
    let conv: ArtifactEnvelope = serde_json::from_value(json!({"irVersion": "0.1", "artifactId": "demo.Conversion.entity", "kind": "entity", "namespace": "demo", "name": "Conversion", "version": "0.1.0", "lifecycle": "active", "scope": {"orgId": sc.org_id, "environmentId": sc.environment_id}, "dependencies": [{"artifactId": "core.units", "kind": "entity", "required": true, "version": "1.0.0"}], "provenance": {"source": "system"}, "payload": {"entityVersion": "2.0", "objectType": norn_cell_do::analytics::object_type().unwrap()}})).unwrap();
    let mut mv = j(&std::fs::read_to_string(root().join("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.mapping.json")).unwrap());
    let mut cm = mv["payload"]["maps"][0].clone();
    (cm["target"]["entity"], cm["properties"]) = (json!("demo.Conversion.entity"), j(r#"[{"property":"metal","value":"'gold'"}]"#));
    (mv["payload"]["interfaces"], mv["payload"]["maps"]) = (j("[]"), json!([cm]));
    mv["dependencies"] = j(r#"[{"artifactId":"erpnext.rest.source","kind":"source_schema","required":true,"version":"0.1.0"},{"artifactId":"demo.Conversion.entity","kind":"entity","required":true,"version":"0.1.0"}]"#);
    let tf = TIMER_IR.replace(QID, norn_cell_do::analytics::QUESTION);
    let mut arts = vec![load_art("registry/core/artifacts/core.units.json"), conv, load_art("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.source.json"), serde_json::from_value(mv).unwrap(), load_art("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json"), alt_conn()];
    arts.extend(serde_json::from_str::<Vec<ArtifactEnvelope>>(&tf).unwrap());
    let canon = |v: Value| String::from_utf8(RuntimeValue::from_json(v).unwrap().canonical_json().unwrap()).unwrap();
    let fp = canon(json!({"flow": {"id": MFLOW, "version": "1.0.0", "title": MFLOW}, "artifacts": serde_json::from_str::<Vec<Value>>(&tf).unwrap()}));
    let mut store = an.store;
    store.install_retained_definition(
        norn_api::kernel_set::serving_model(&arts).unwrap(),
        &InstalledDefinitionInput { canonical_set: canon(serde_json::to_value(&arts).unwrap()), registry: vec![], receipt_sha256: "serving-questions-r7".into(), admission_receipt: None, readmission: None, diff: j("{}"), installed_at: T0, layout: None },
        Some(1),
        &sc.key(),
        &norn_cell::retained::RetainedDefinitionChange {
            definition: norn_cell::retained::RetainedDefinition { kind: "flow".into(), id: MFLOW.into(), revision: 1, lifecycle: norn_cell::retained::RetainedLifecycle::Active, title: MFLOW.into(), payload_sha256: norn_cell::analytics::hex_digest(fp.as_bytes()), payload: fp, signoff: None, authority: None },
            expected_revision: None,
        },
    ).unwrap();
    let dq = norn_cell_do::analytics::DemoQuestions::new(an.plan, sc.clone()).with_metrics(an.definitions, an.catalog).with_handle_key(&[7; 32]);
    let mut t = Tenant::seeded(sc.clone(), &DEMO_GRANTS, store, Some(dq)).unwrap();
    let p = FixturePrincipals::new(FIXTURES, t.caller());
    let vars = r#"{"NORN_SECRET_ERPNEXT_REST_TOKEN":"key:secret","NORN_SOURCE_ALLOWED_HOSTS":"erpnext.example"}"#;
    let (mut orig, mut repl) = (Connect::new(&sc, ERP_CFG, vars).unwrap(), Connect::new(&sc, ALT_CFG, vars).unwrap());
    let mut now = (T0_S + 5) * 1_000;
    for (run, drifted) in [("named-original", false), ("named-replacement", true)] {
        assert_eq!(serve_t(&mut t, &mut orig, &p, "POST", "/v1/runs", &json!({"flow": MFLOW, "runId": run}).to_string(), now).status, 201);
        let due = t.next_due().unwrap().unwrap();
        let wake = if drifted { &mut repl } else { &mut orig };
        let w = t.run_due(Some(wake), due).unwrap();
        assert!(w.timers == 1 && w.failed.is_empty());
        let obj = j(&serve_t(&mut t, wake, &p, "GET", &format!("/v1/objects/ops.TimerQuestionGuardRun/{run}"), "", due).body);
        if drifted {
            assert_eq!(obj["values"]["slots"]["failure"], def_chg());
        } else {
            assert_eq!((obj["values"]["status"].as_str(), obj["values"]["slots"]["result"]["outcome"].as_str()), (Some("completed"), Some("withheld_stale")));
        }
        now = due + 1_000;
    }
});
}
