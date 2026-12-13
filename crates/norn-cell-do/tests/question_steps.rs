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
use norn_cell_do::policy::{CallerSlot, DEMO_GRANTS, ReadPolicy, collection_access};
use norn_cell_do::principal::{FixturePrincipals, PrincipalResolver, RequestScope};
use norn_cell_do::questions::DerivedQuestions;
use norn_cell_do::server::{self, Response};
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use norn_kernel::{
    ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest, FactKey,
};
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
fn occ_prop() -> Value { j(r#"{"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"}}"#) }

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
