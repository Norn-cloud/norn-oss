#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    reason = "definitions route integration tests"
)]

use super::hosted::{
    ANALYTICS_SCOPE as SCOPE, AnalyticsCell as Cell, NOW, analytics_question,
    dashboard as host_dash, document, request,
};
use norn_api::binding_definitions::{derived_version, manifest_digest};
use norn_api::definition_routes::{
    AgentAdmissionContext, AgentToolBinding, DefinitionKinds, checker_restatement,
    connector_well_formed,
};
use norn_api::host::DevHost;
use norn_cell::compute::lineage::{keyed_lineage_handle, keyed_receipt_handle};
use norn_cell::engine::NativeEngine;
use norn_cell::retained::{
    RetainedDefinition, RetainedDefinitionChange, RetainedLifecycle, payload_sha256 as sha,
};
use norn_cell_do::analytics::{self, DemoQuestions};
use norn_cell_do::policy::{DEMO_GRANTS, ReadPolicy};
use norn_cell_do::principal::{DEMO_FIXTURES, FixturePrincipals};
use norn_cell_do::server::{self, Response};
use norn_checker::{Diagnostic, DiagnosticCode, DiagnosticSeverity, Span};
use norn_ir::{MetricDefinition, ResourceLimitProfile};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const ADM: Option<&str> = Some("Bearer fixture:admin@demo");
const VWR: Option<&str> = Some("Bearer fixture:guest@demo");
const HK: [u8; 32] = [5; 32];
const BID: &str = "studio.dashboard.b";
const ROLES: [&str; 4] = ["viewer", "member", "admin", "owner"];
const VECTORS: &str = include_str!(
    "../../../tools/norn-ts/src/builder/fixtures/binding-manifest-digest.vectors.json"
);
const LOWERED: &str =
    include_str!("../../../tools/norn-ts/fixtures/vertical/route-message.ir.json");
const FID: &str = "crm.route_message";
const TOOL: &str = "norn.classify.whatsapp-intent";
const ADMIT: &str = "/v1/definitions:admit";
const INST: &str = "/v1/definitions:install";
const LIST: &str = "/v1/definitions:list";

#[rustfmt::skip]
fn j(s: &str) -> Value { serde_json::from_str(s).unwrap() }
#[rustfmt::skip]
fn rhandle(raw: &str) -> String { keyed_receipt_handle(keyed_lineage_handle(&HK, &analytics::analytics_scope().key()).as_bytes(), raw) }
#[rustfmt::skip]
fn q_ir() -> Value { analytics_question("studio.tile.yield", None).unwrap() }
#[rustfmt::skip]
fn dash(t: &str) -> Value { host_dash(t).unwrap() }
#[rustfmt::skip]
fn ptrs(doc: &Value) -> Vec<(String, String)> { doc["diagnostics"].as_array().unwrap().iter().map(|d| (d["code"].as_str().unwrap().into(), d["span"]["pointer"].as_str().unwrap_or("").into())).collect() }
#[rustfmt::skip]
fn codes(doc: &Value) -> Vec<String> { ptrs(doc).into_iter().map(|(c, _)| c).collect() }
#[rustfmt::skip]
fn has_p(doc: &Value, code: &str, ptr: &str) { let f = ptrs(doc); assert!(f.contains(&(code.into(), ptr.into())), "{code} {ptr} in {f:?}"); }
#[rustfmt::skip]
fn chk_code((st, d): (u16, Value), exp: u16, code: &str) { assert_eq!((st, d["code"].as_str()), (exp, Some(code)), "{d}"); }

struct C(Cell);
#[rustfmt::skip]
impl C {
    fn new(kinds: DefinitionKinds) -> Self { Self::seeded(crate::storage::engine().unwrap(), kinds, |_, _| {}) }
    fn seeded(eng: NativeEngine, kinds: DefinitionKinds, seed: impl FnOnce(&mut norn_cell::HostStore<NativeEngine>, &str)) -> Self {
        Self(Cell::open(eng, DEMO_FIXTURES, kinds, &HK, seed).unwrap())
    }
    fn raw(&self, method: &str, path: &str, query: &str, actor: Option<&str>, body: &str) -> Response { self.0.serve(request(method, path, query, actor, NOW, body)) }
    fn adm(&self, k: &str, id: &str, p: &Value) -> Value {
        let (st, d) = self.0.post(ADMIT, ADM, &json!({"kind": k, "id": id, "payload": p}));
        assert_eq!(st, 200, "{d}");
        d
    }
    fn ins(&self, k: &str, id: &str, p: &Value, ver: Option<u64>) -> (u16, Value) {
        let mut b = json!({"kind": k, "id": id, "payload": p});
        if let Some(v) = ver { b["expectedVersion"] = json!(v); }
        self.0.post(INST, ADM, &b)
    }
    fn ret(&self, id: &str, v: u64) -> (u16, Value) { self.0.post(&format!("/v1/definitions/{id}:retire"), ADM, &json!({"expectedVersion": v})) }
    fn get(&self, id: &str, q: &str, a: Option<&str>) -> (u16, Value) { self.0.get(&format!("/v1/definitions/{id}"), q, a) }
    fn list(&self, q: &str) -> Value { let (st, d) = self.0.get(LIST, q, VWR); assert_eq!(st, 200, "{d}"); d }
    fn ins_raw(&self, id: &str, ver: Option<u64>, p: &str) -> (u16, Value) {
        let e = ver.map_or(String::new(), |v| format!(r#","expectedVersion":{v}"#));
        let r = self.raw("POST", INST, SCOPE, ADM, &format!(r#"{{"kind":"binding","id":"{id}"{e},"payload":{p}}}"#));
        (r.status, j(&r.body))
    }
    fn flw(&self, body: &Value) -> (u16, Value) {
        let mut b = body.clone();
        if b["kind"] == "flow" && b.get("signoff").is_none() {
            let mut a = b.clone();
            a.as_object_mut().unwrap().remove("expectedVersion");
            if let Some(d) = self.0.post(ADMIT, ADM, &a).1["restatementSha256"].as_str() { b["signoff"] = json!({"restatementSha256": d}); }
        }
        self.0.post(INST, ADM, &b)
    }
    fn bind_tool(&self) { assert_eq!(self.ins("binding", TOOL, &bnd("Intent", "member", &j("{}")), None).0, 200); }
}

#[rustfmt::skip]
fn seed_ret(st: &mut norn_cell::HostStore<NativeEngine>, sc: &str, kind: &str, id: &str, title: &str, payload: String) {
    let act = st.read().installed_definitions(None).unwrap().unwrap();
    let ch = RetainedDefinitionChange {
        definition: RetainedDefinition { kind: kind.into(), id: id.into(), revision: 1, lifecycle: RetainedLifecycle::Active, title: title.into(), payload_sha256: sha(&payload), payload, signoff: None, authority: None },
        expected_revision: None,
    };
    let inp = norn_cell::InstalledDefinitionInput {
        canonical_set: act.canonical_set.clone(), registry: act.registry.clone(), receipt_sha256: act.receipt_sha256.clone(),
        admission_receipt: act.admission_receipt.clone(), readmission: None,
        diff: j(r#"{"added":[],"removed":[],"changed":[],"narrowing":[]}"#), installed_at: act.installed_at, layout: None,
    };
    let m = st.model().clone();
    st.install_retained_definition(m, &inp, Some(act.version), sc, &ch).unwrap();
}

#[rustfmt::skip]
fn bnd_over(inp: &Value, lbl: &str, role: &str, map: &Value) -> Value {
    let out = j(r#"{"type":"object"}"#);
    let d = manifest_digest("executor", "github", "list_issues", inp, &out).unwrap();
    json!({"connector": {"gateway": "executor", "origin": "https://executor.example", "app": "github", "tool": "list_issues", "version": derived_version(&d)}, "inputSchema": inp, "outputSchema": out, "manifestDigest": d, "label": lbl, "inputMapping": map, "runRole": role})
}
#[rustfmt::skip]
fn bnd(lbl: &str, role: &str, map: &Value) -> Value { bnd_over(&j(r#"{"type":"object","properties":{"repo":{"type":"string"},"limit":{"type":"integer"},"state":{"enum":["open","closed"]}}}"#), lbl, role, map) }
#[rustfmt::skip]
fn lowered() -> Vec<Value> {
    let mut a: Vec<Value> = serde_json::from_str(LOWERED).unwrap();
    for x in &mut a { x["scope"] = j(r#"{"orgId":"org_demo","environmentId":"analytics"}"#); }
    a
}
#[rustfmt::skip]
fn fbody(id: &str, arts: &[Value], ver: Option<u64>) -> Value {
    let mut b = json!({"kind": "flow", "id": id, "payload": {"flow": {"id": FID, "version": "1.0.0"}, "artifacts": arts}});
    if let Some(v) = ver { b["expectedVersion"] = json!(v); }
    b
}
#[rustfmt::skip]
fn fkinds() -> DefinitionKinds { DefinitionKinds::default().with_roles(ROLES).with_restater(checker_restatement) }
#[rustfmt::skip]
fn stub_rs(kind: &str, payload: &str, metrics: &[MetricDefinition]) -> Result<String, String> {
    let payload: Value = serde_json::from_str(payload).map_err(|error| error.to_string())?;
    assert!(metrics.iter().any(|metric| metric.name == "demo.yield"));
    Ok(format!("A {kind} titled {}", payload["title"]))
}
#[rustfmt::skip]
fn diag(code: &str, msg: String, ptr: &str) -> Vec<Diagnostic> {
    vec![Diagnostic { witness: None, code: DiagnosticCode::new(code), severity: DiagnosticSeverity::Error, message: msg, span: Some(Span::pointer(ptr)), artifact_id: None, remediation: norn_checker::RemediationHint::None }]
}

#[test]
fn definitions_under_sqlite_spill_and_reopen() {
    crate::storage::assert_laws(&[
        dashboard_admit_views_origins_and_code_lowering,
        views_questions_and_signoff_restatements_follow_the_contract,
        bindings_jcs_nfc_legacy_fallback_and_agents,
        flows_ownership_commands_reserved_receipts_and_reopen,
        read_policy_admits_only_compilable_models_and_refuses_unservable_flows,
    ]);
}

#[rustfmt::skip]
fn dashboard_admit_views_origins_and_code_lowering() {
    let c = C::new(DefinitionKinds::default());
    let (st, before) = c.0.get("/v1/definitions", "", ADM);
    assert_eq!((st, before["version"].as_u64()), (200, Some(1)));
    let adm = c.adm("dashboard", "studio.dashboard.a", &dash("Refinery"));
    assert_eq!(adm, j(r#"{"admitted":true,"diagnostics":[],"restatement":null,"restatementSha256":null}"#));
    assert_eq!(before["version"], c.0.get("/v1/definitions", "", ADM).1["version"]);

    let mut bad = dash("  ");
    (bad["extra"], bad["tiles"][0]["title"], bad["tiles"][0]["view"], bad["tiles"][0]["layout"]) = (json!(1), json!("two\nlines"), j(r#"{"kind":"table","chart":"bar"}"#), j(r#"{"x":-1,"y":0,"w":0,"h":4}"#));
    let mut t2 = dash("x")["tiles"][0].clone();
    (t2["id"], t2["question"]["groupBy"]) = (json!("t2"), j(r#"[{"path":{"property":"no_such_property"},"grain":"week"}]"#));
    let mut t3 = t2.clone();
    (t3["id"], t3["question"]) = (json!("t3"), j(r#"{"name":7}"#));
    bad["tiles"].as_array_mut().unwrap().extend([t2, t3]);
    let refu = c.adm("dashboard", "studio.dashboard.a", &bad);
    assert_eq!(refu["admitted"], false);
    for (cd, pt) in [
        ("definition.invalid_payload", "/extra"),
        ("definition.tile_title_invalid", "/title"),
        ("definition.tile_title_invalid", "/tiles/0/title"),
        ("definition.view_invalid", "/tiles/0/view"),
        ("definition.layout_invalid", "/tiles/0/layout/x"),
        ("definition.layout_invalid", "/tiles/0/layout/w"),
        ("definition.question_invalid", "/tiles/2/question"),
    ] {
        has_p(&refu, cd, pt);
    }
    assert!(ptrs(&refu).iter().any(|(c, p)| !c.starts_with("definition.") && p.starts_with("/tiles/1/question/")));

    let tile = |m: &str, gb: &str, v: &str| {
        let mut q = q_ir();
        (q["aggregate"], q["groupBy"]) = (json!([{"metric": m}]), j(gb));
        json!({"title": "V", "tiles": [{"id": "t1", "title": "T", "question": q, "view": j(v), "layout": {"x": 0, "y": 0, "w": 1, "h": 1}}]})
    };
    let bm = r#"[{"path":{"property":"metal"}}]"#;
    let bw = r#"[{"path":{"property":"occurred_at"},"grain":"week"}]"#;
    let (num, pie) = (r#"{"kind":"number"}"#, r#"{"kind":"chart","chart":"pie"}"#);
    for (p, ok) in [
        (tile("demo.yield", "[]", num), true),
        (tile("demo.recovered", bm, pie), true),
        (tile("demo.yield", bw, num), false),
        (tile("demo.yield", bm, pie), false),
        (tile("demo.recovered", bw, pie), false),
        (tile("demo.recovered", "[]", pie), false),
        (tile("demo.recovered", bm, r#"{"kind":"number","chart":"pie"}"#), false),
    ] {
        let d = c.adm("dashboard", "studio.dashboard.views", &p);
        assert_eq!(d["admitted"], ok);
        if !ok {
            has_p(&d, "definition.view_invalid", "/tiles/0/view");
        }
    }

    for (orig, ptr) in [
        (j(r#"{"by":"studio"}"#), None),
        (j(r#"{"by":"code"}"#), None),
        (j(r#"{"by":"assistant","proposal":"p1","model":"claude-sonnet-5-5","request":"a\nb"}"#), None),
        (j(r#"{"by":"robot"}"#), Some("/origin/by")),
        (j(r#"{"by":"studio","request":"why"}"#), Some("/origin/request")),
        (j(r#"{"by":"assistant","model":""}"#), Some("/origin/model")),
        (json!({"by": "assistant", "request": "x".repeat(2001)}), Some("/origin/request")),
        (j(r#"{"by":"assistant","note":"x"}"#), Some("/origin/note")),
    ] {
        let mut p = dash("Origins");
        p["origin"] = orig;
        let d = c.adm("dashboard", "studio.dashboard.origin", &p);
        assert_eq!(d["admitted"], ptr.is_none());
        if let Some(pt) = ptr {
            has_p(&d, "definition.invalid_payload", pt);
        }
    }

    let c2 = C::new(DefinitionKinds::default().with_restater(checker_restatement));
    let comp: Value = j(include_str!("../../../tools/norn-ts/fixtures/dashboards/refinery.dashboard.json"));
    let adm = c2.adm("dashboard", "code.dashboard.refinery", &comp[0]);
    assert!(adm["admitted"] == true && adm["restatement"].as_str().unwrap().starts_with("Refinery weekly\nWritten as code.\n1. Recovered in total: "));
    let four = j(r#"[{"id":"price","label":"Price change","kind":"slider","target":{"mode":"whatIf","param":"price_delta"},"min":-10,"max":10,"step":0.5,"defaultValue":0,"unit":"%","scale":2},{"id":"metal","label":"Metal","kind":"select","target":{"mode":"filter","param":"metal"},"options":["gold","silver"],"defaultValue":"gold"},{"id":"live","label":"Live lots only","kind":"toggle","target":{"mode":"filter","param":"live"},"defaultValue":true},{"id":"span","label":"Span","kind":"dateRange","target":{"mode":"filter","param":"occurred_at"},"defaultFrom":"2026-07-06","defaultTo":"2026-10-25"}]"#); let ctl = |i: usize, patch: &str| { let mut cs = four.clone(); for (k, v) in j(patch).as_object().unwrap() { cs[i][k] = v.clone(); } cs };
    let send = |cs: Value| { let mut p = dash("Controls"); p["controls"] = cs; let body = json!({"kind": "dashboard", "id": "studio.dashboard.controls", "payload": p}).to_string(); c2.raw("POST", ADMIT, SCOPE, ADM, &body.split("\"@").enumerate().map(|(i, part)| if i == 0 { part.to_owned() } else { part.replacen('"', "", 1) }).collect::<String>()) };
    let with = |cs: Value| { let (st, d) = document(&send(cs)); assert_eq!(st, 200, "{d}"); d };
    assert!(with(four.clone())["restatement"].as_str().unwrap().contains("\nControl 1. \"Price change\" (\"price\"): slider from -10 to 10 in steps of 0.5, unit \"%\", scale 2, default 0; sets the what-if parameter \"price_delta\"\nControl 2. "));
    assert_eq!(with(json!([]))["restatement"], c2.adm("dashboard", "studio.dashboard.controls", &dash("Controls"))["restatement"]);
    for (cs, ptr) in [
        (ctl(0, "{}"), None), (json!({}), Some("/controls")), (json!(vec![four[0].clone(); 17]), Some("/controls")), (ctl(1, r#"{"label":" "}"#), Some("/controls/1/label")), (ctl(1, r#"{"id":"price"}"#), Some("/controls/1/id")), (ctl(0, r#"{"id":"a b"}"#), Some("/controls/0/id")),
        (ctl(0, r#"{"kind":"knob"}"#), Some("/controls/0/kind")), (ctl(2, r#"{"colour":"red"}"#), Some("/controls/2/colour")), (ctl(0, r#"{"target":{"mode":"sort","param":"x"}}"#), Some("/controls/0/target/mode")), (ctl(0, r#"{"min":10}"#), Some("/controls/0/max")), (ctl(0, r#"{"max":"10"}"#), Some("/controls/0/max")), (ctl(0, r#"{"step":0}"#), Some("/controls/0/step")),
        (ctl(0, r#"{"step":25}"#), Some("/controls/0/step")), (ctl(0, r#"{"defaultValue":11}"#), Some("/controls/0/defaultValue")), (ctl(0, r#"{"scale":19}"#), Some("/controls/0/scale")), (ctl(1, r#"{"defaultValue":"copper"}"#), Some("/controls/1/defaultValue")), (ctl(1, r#"{"options":["gold","gold"]}"#), Some("/controls/1/options/1")), (ctl(2, r#"{"defaultValue":"yes"}"#), Some("/controls/2/defaultValue")),
        (ctl(3, r#"{"defaultFrom":"2026-10-26"}"#), Some("/controls/3/defaultTo")), (ctl(3, r#"{"defaultTo":"2026-02-29"}"#), Some("/controls/3/defaultTo")), (ctl(3, r#"{"defaultFrom":"+026-07-06"}"#), Some("/controls/3/defaultFrom")), (ctl(3, r#"{"defaultFrom":"2024-02-29"}"#), None), (ctl(3, r#"{"defaultTo":"2100-02-29"}"#), Some("/controls/3/defaultTo")), (ctl(0, r#"{"scale":2.0}"#), None),
        (ctl(0, r#"{"scale":0}"#), None), (ctl(0, r#"{"scale":18}"#), None), (ctl(0, r#"{"scale":1e1}"#), None), (ctl(0, r#"{"scale":-0.0}"#), None), (ctl(0, r#"{"scale":2.5}"#), Some("/controls/0/scale")), (ctl(0, r#"{"scale":-1}"#), Some("/controls/0/scale")),
        (ctl(0, r#"{"scale":true}"#), Some("/controls/0/scale")), (ctl(0, r#"{"scale":null}"#), Some("/controls/0/scale")), (ctl(0, r#"{"scale":"2"}"#), Some("/controls/0/scale")), (ctl(0, r#"{"unit":null}"#), Some("/controls/0/unit")), (ctl(0, r#"{"unit":""}"#), Some("/controls/0/unit")), (ctl(0, &format!(r#"{{"unit":"{}"}}"#, "u".repeat(33))), Some("/controls/0/unit")),
        (ctl(0, r#"{"unit":"%\u0007"}"#), Some("/controls/0/unit")), (ctl(1, r#"{"options":[]}"#), Some("/controls/1/options")), (ctl(1, &json!({"options": (0..65).map(|i| format!("o{i}")).collect::<Vec<_>>()}).to_string()), Some("/controls/1/options")), (ctl(1, r#"{"target":{"mode":"filter"}}"#), Some("/controls/1/target/param")), (ctl(1, r#"{"target":{"mode":"filter","param":" "}}"#), Some("/controls/1/target/param")), (ctl(1, r#"{"target":{"mode":"filter","param":"m","on":"x"}}"#), Some("/controls/1/target/on")),
        (ctl(0, r#"{"min":"@1e-28","max":10,"step":1000000,"defaultValue":1}"#), Some("/controls/0/step")), (ctl(0, r#"{"min":"@1e-18","max":1e11,"step":1e12,"defaultValue":1}"#), Some("/controls/0/step")), (ctl(0, r#"{"min":"@0.123456789012345679","max":1,"step":1,"defaultValue":"@0.123456789012345678","scale":18}"#), Some("/controls/0/defaultValue")),
    ] { let d = with(cs); assert!(d["admitted"] == ptr.is_none() && ptr.is_none_or(|pt| { has_p(&d, "definition.invalid_payload", pt); true }), "{d}"); }
    let (words, huge) = (|patch: &str| with(ctl(0, patch))["restatement"].as_str().unwrap().to_owned(), send(ctl(0, r#"{"max":"@79228162514264337593543950336"}"#)).status);
    let (lo, hi) = (words(r#"{"min":0,"max":1,"step":1,"defaultValue":"@0.123456789012345678","scale":18}"#), words(r#"{"min":0,"max":1,"step":1,"defaultValue":"@0.123456789012345679","scale":18}"#));
    assert!(lo.contains("scale 18, default 0.123456789012345678;") && hi.contains("default 0.123456789012345679;") && sha(&lo) != sha(&hi), "{lo}");
    assert!(words(r#"{"scale":2.0}"#).contains("unit \"%\", scale 2, default 0;") && words(r#"{"min":0,"max":"@79228162514264337593543950335","step":"@18446744073709551616"}"#).contains("to 79228162514264337593543950335 in steps of 18446744073709551616,") && huge == 400);
}

#[test]
#[rustfmt::skip]
fn writes_ids_kinds_methods_cursors_and_cas_history() {
    let c = C::new(DefinitionKinds::default());
    let b = json!({"kind": "dashboard", "id": "studio.dashboard.a", "payload": dash("A")}).to_string();
    let denied: Vec<Response> = [
        ("POST", ADMIT, SCOPE, VWR, b.as_str()),
        ("POST", INST, SCOPE, VWR, &b),
        ("POST", INST, SCOPE, None, &b),
        ("POST", INST, SCOPE, Some("Bearer fixture:nobody@demo"), &b),
        ("POST", INST, "orgId=org_demo&environmentId=dev", ADM, &b),
        ("POST", INST, "", ADM, &b),
        ("POST", "/v1/definitions/studio.dashboard.a:retire", SCOPE, VWR, &b),
        ("POST", INST, SCOPE, VWR, "{"),
        ("GET", LIST, &format!("{SCOPE}&kind=dashboard"), None, ""),
    ].into_iter().map(|(m, p, q, a, body)| c.raw(m, p, q, a, body)).collect();
    assert!(denied.iter().all(|r| r.status == 403 && r.body == denied[0].body));
    assert_eq!(c.list("&kind=dashboard"), j(r#"{"items":[],"cursor":null}"#));

    for id in ["", "Upper", "9lead", "a/b", &"a".repeat(129)] {
        chk_code(c.ins("dashboard", id, &dash("A"), None), 400, "definition.id_invalid");
    }
    assert_eq!(c.adm("dashboard", &"a".repeat(128), &dash("A"))["admitted"], true);
    for k in ["widget", "agent"] {
        chk_code(c.0.post(ADMIT, ADM, &json!({"kind": k, "id": "studio.x", "payload": {}})), 422, "definition.kind_unknown");
    }
    for (m, p, bd, st) in [("GET", INST, "", 405), ("POST", LIST, "{}", 405), ("POST", INST, "{", 400)] { assert_eq!(c.raw(m, p, SCOPE, ADM, bd).status, st, "{m} {p}"); }

    for id in ["studio.dashboard.c", "studio.dashboard.a", BID] {
        assert_eq!(c.ins("dashboard", id, &dash(id), None).0, 200);
    }
    let ids = |p: &Value| p["items"].as_array().unwrap().iter().map(|i| i["id"].clone()).collect::<Vec<_>>();
    let p1 = c.list("&kind=dashboard&limit=2");
    assert_eq!(ids(&p1), [json!("studio.dashboard.a"), json!(BID)]);
    assert_eq!(p1["items"][0], j(r#"{"id":"studio.dashboard.a","kind":"dashboard","title":"studio.dashboard.a","version":1,"lifecycle":"active","updatedAtMs":1800000000000}"#));
    let cur = p1["cursor"].as_str().unwrap();
    let p2 = c.list(&format!("&kind=dashboard&limit=2&cursor={cur}"));
    assert_eq!((ids(&p2), p2["cursor"].clone()), (vec![json!("studio.dashboard.c")], Value::Null));
    for q in [format!("&kind=agent&cursor={cur}"), format!("&kind=dashboard&include=retired&cursor={cur}"), "&kind=dashboard&cursor=bad".into()] {
        chk_code(c.0.get(LIST, &q, VWR), 400, "definition.cursor_invalid");
    }
    for q in ["", "&kind=dashboard&limit=0", "&kind=dashboard&limit=101", "&kind=dashboard&include=all"] {
        assert_eq!(c.0.get(LIST, q, VWR).0, 400);
    }
    assert_eq!(c.ret(BID, 1).0, 200);
    assert_eq!(ids(&c.list("&kind=dashboard")), [json!("studio.dashboard.a"), json!("studio.dashboard.c")]);
    assert_eq!(c.list("&kind=dashboard&include=retired")["items"][1]["lifecycle"], "retired");

    crate::hosted::assert_hegel(8, |tc| {
        use norn_testkit::hegel::generators::integers;
        let c = C::new(DefinitionKinds::default());
        let rec = |t: &str, lc: &'static str, (st, mut d): (u16, Value), ver: u64| {
            assert_eq!((st, d["installed"].as_bool(), d["version"].as_u64()), (200, Some(true), Some(ver)));
            let mut rc = d["receipt"].take();
            let raw = rc["receiptHash"].as_str().unwrap();
            assert_eq!((rc["recordedAtMs"].as_u64(), raw.len()), (Some(1_800_000_000_000), 64));
            rc["receiptHash"] = json!(rhandle(raw));
            (t.to_owned(), lc, rc)
        };
        let chk_h = |h: &[(String, &str, Value)]| {
            for (i, (t, lc, rc)) in h.iter().enumerate() {
                let v = i + 1;
                let (st, d) = c.get(BID, &format!("&version={v}"), VWR);
                assert_eq!((st, d["lifecycle"].as_str(), &d["payload"], &d["receipt"]), (200, Some(*lc), &dash(t), rc));
                if v == h.len() {
                    assert_eq!(c.get(BID, "", VWR), (200, d));
                }
            }
        };
        assert_eq!(c.ret(BID, 1).0, 404);
        let mut h = vec![rec("B", "active", c.ins("dashboard", BID, &dash("B"), None), 1)];
        for e in [None, Some(0), Some(2)] {
            chk_code(c.ins("dashboard", BID, &dash("Again"), e), 409, "definition.version_conflict");
        }
        chk_h(&h);
        let (mut ver, mut title) = (1_u64, "B".to_owned());
        for round in 0..tc.draw(integers::<u64>().min_value(1).max_value(3)) {
            let (st, r) = c.ins("dashboard", BID, &dash(""), Some(ver));
            assert_eq!((st, r["code"].as_str()), (422, Some("definition.refused")));
            has_p(&r, "definition.tile_title_invalid", "/title");
            assert_eq!(c.ret(BID, ver + 6).0, 409);
            ver += 1;
            h.push(rec(&title, "retired", c.ret(BID, ver - 1), ver));
            let (st, ag) = c.ret(BID, ver);
            assert_eq!((st, ptrs(&ag)[0].0.as_str()), (422, "definition.already_retired"));
            assert_eq!(c.list("&kind=dashboard")["items"], j("[]"));
            assert_eq!(c.list("&kind=dashboard&include=retired")["items"][0]["lifecycle"], "retired");
            for t in [format!("Dashboard {round}"), format!("Revised {round}")] {
                title = t;
                ver += 1;
                h.push(rec(&title, "active", c.ins("dashboard", BID, &dash(&title), Some(ver - 1)), ver));
                chk_h(&h);
            }
        }
        assert!(h.windows(2).all(|w| w[0].2["commitSeq"].as_u64() < w[1].2["commitSeq"].as_u64()));
        for (id, q) in [("studio.dashboard.none", ""), (BID, "&version=99")] { chk_code(c.get(id, q, VWR), 404, "definition.not_found"); }
        assert_eq!(c.0.get("/v1/definitions", "", VWR).0, 200);
    });
}

#[rustfmt::skip]
fn views_questions_and_signoff_restatements_follow_the_contract() {
    let c = C::new(DefinitionKinds::default());
    let view = j(r#"{"title":"Gold conversions","objectType":"demo.Conversion","filter":{"all":[{"property":"metal","op":"eq","value":"gold"}]},"sort":"occurred_at:desc","columns":["metal","input","occurred_at"]}"#);
    assert_eq!(c.adm("view", "studio.view.gold", &view)["admitted"], true);
    let wrong = j(r#"{"title":"","objectType":"demo.Conversion","filter":{"all":[{"property":"input","op":"contains","value":"1"}]},"sort":"nowhere:asc","columns":["metal","nowhere"],"extra":true}"#);
    let f = ptrs(&c.adm("view", "studio.view.gold", &wrong));
    assert!(["/title", "/columns/1", "/extra"].iter().all(|p| f.iter().any(|(_, a)| a == p)));
    assert!(["/filter", "/sort"].iter().all(|p| f.iter().any(|(_, a)| a.starts_with(p))));
    has_p(&c.adm("view", "studio.view.gold", &j(r#"{"title":"X","objectType":"demo.Missing"}"#)), "definition.invalid_payload", "/objectType");
    assert_eq!(c.ins("view", "studio.view.gold", &view, None).0, 200);
    assert!(c.list("&kind=view").to_string().contains("Gold conversions"));
    assert_eq!(c.get("studio.view.gold", "", VWR).1["payload"]["sort"], "occurred_at:desc");

    let mut bq = q_ir();
    bq["groupBy"] = j(r#"[{"path":{"property":"no_such_property"},"grain":"week"}]"#);
    let (st, rq) = c.ins("question", "studio.question.yield", &bq, None);
    assert_eq!((st, rq["code"].as_str()), (422, Some("definition.refused")));
    let tile = json!({"title": "Q", "tiles": [{"id": "t", "title": "T", "question": bq, "view": {"kind": "table"}, "layout": {"x": 0, "y": 0, "w": 1, "h": 1}}]});
    let nested: Vec<_> = ptrs(&c.adm("dashboard", "studio.dashboard.q", &tile)).into_iter().map(|(cd, p)| (cd, p.trim_start_matches("/tiles/0/question").into())).collect();
    assert_eq!(ptrs(&rq), nested);
    let (st, und) = c.ins("question", "studio.question.yield", &j(r#"{"name":7}"#), None);
    assert_eq!((st, ptrs(&und)), (422, vec![("definition.question_invalid".into(), String::new())]));
    assert_eq!(c.ins("question", "studio.question.yield", &q_ir(), None).0, 200);
    assert_eq!(c.list("&kind=question")["items"][0]["title"], "studio.tile.yield");
    assert_eq!(c.get("studio.question.yield", "", VWR).1["payload"], q_ir());

    let words = r#"A dashboard titled "Signed""#;
    let right = sha(words);
    let sbody = |d: &str| json!({"kind": "dashboard", "id": "studio.dashboard.signed", "payload": dash("Signed"), "signoff": {"restatementSha256": d}});
    let unv = c.0.post(INST, ADM, &sbody(&sha("something else")));
    assert_eq!((unv.0, unv.1["code"].as_str(), unv.1.get("restatement").is_none()), (422, Some("definition.signoff_unavailable"), true));
    let mut c2 = C::new(DefinitionKinds::default().with_restater(stub_rs));
    let mm = c2.0.post(INST, ADM, &sbody(&sha("something else")));
    assert_eq!((mm.0, mm.1["code"].as_str(), mm.1["restatement"].as_str()), (422, Some("definition.signoff_mismatch"), Some(words)));
    let nf = c2.get("studio.dashboard.signed", "", VWR);
    assert_eq!(nf.0, 404);

    let fpath = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../apps/studio/test/fixtures/definition-call.json");
    if std::env::var("NORN_BLESS").as_deref() == Ok("1") {
        let doc = json!({"status": {"signoffUnavailable": unv.0, "signoffMismatch": mm.0, "notFound": nf.0}, "signoffUnavailable": unv.1, "signoffMismatch": mm.1, "notFound": nf.1});
        std::fs::write(&fpath, format!("{}\n", serde_json::to_string_pretty(&doc).unwrap())).unwrap();
    }
    let fix = j(&std::fs::read_to_string(&fpath).unwrap());
    for (k, (s, d)) in [("signoffUnavailable", &unv), ("signoffMismatch", &mm), ("notFound", &nf)] {
        assert_eq!((Some(u64::from(*s)), d), (fix["status"][k].as_u64(), &fix[k]), "{k}");
    }

    let adm = c2.adm("dashboard", "studio.dashboard.signed", &dash("Signed"));
    assert_eq!((adm["restatement"].as_str(), adm["restatementSha256"].as_str()), (Some(words), Some(right.as_str())));
    let bad_a = c2.adm("dashboard", "studio.dashboard.signed", &dash(""));
    assert_eq!((bad_a["restatement"].clone(), bad_a["restatementSha256"].clone()), (Value::Null, Value::Null));
    let (st, inst) = c2.0.post(INST, ADM, &sbody(&right));
    assert_eq!(st, 200);
    let doc = c2.get("studio.dashboard.signed", "", VWR).1;
    assert_eq!(doc["signoff"], json!({"signer": "admin@demo", "signedAtMs": inst["receipt"]["recordedAtMs"], "restatementSha256": right}));
    let forged = json!({"kind": "dashboard", "id": "studio.dashboard.signed", "payload": dash("Signed"), "expectedVersion": 1, "signoff": {"restatementSha256": right, "signer": "ceo@demo"}});
    assert_eq!(c2.0.post(INST, ADM, &forged).0, 400);
    assert_eq!(c2.ins("dashboard", "studio.dashboard.signed", &dash("Signed"), Some(1)).0, 200);
    assert_eq!(c2.get("studio.dashboard.signed", "", VWR).1["signoff"], Value::Null);
    assert_eq!(c2.get("studio.dashboard.signed", "&version=1", VWR).1["signoff"]["restatementSha256"], right);
    c2.0.kinds = DefinitionKinds::default().with_restater(|k, p, _| Ok(format!("The {k} called {}", j(p)["title"])));
    let dr = c2.get("studio.dashboard.signed", "&version=1", VWR).1;
    assert!(dr["restatement"] == r#"The dashboard called "Signed""# && dr["restatementSha256"] != dr["signoff"]["restatementSha256"]);
    c2.0.kinds = DefinitionKinds::default();
    assert_eq!(c2.get("studio.dashboard.signed", "", VWR).1["restatement"], Value::Null);

    let c3 = C::new(DefinitionKinds::default().with_restater(checker_restatement));
    let asked = c3.adm("question", "studio.question.signed", &q_ir())["restatement"].as_str().unwrap().to_owned();
    let shown = c3.adm("dashboard", "studio.dashboard.signed", &dash("Signed"))["restatement"].as_str().unwrap().to_owned();
    assert_eq!(shown, format!("Signed\n1. Yield by week: {asked}"));
    for (k, id, p, w) in [("question", "studio.question.signed", q_ir(), &asked), ("dashboard", "studio.dashboard.signed", dash("Signed"), &shown)] {
        let b = json!({"kind": k, "id": id, "payload": p, "signoff": {"restatementSha256": sha(w)}});
        assert_eq!(c3.0.post(INST, ADM, &b).0, 200);
    }
}

#[rustfmt::skip]
fn bindings_jcs_nfc_legacy_fallback_and_agents() {
    let vecs = j(VECTORS);
    assert_eq!(vecs["format"], "norn.binding-manifest-digest.vectors/1");
    for v in vecs["vectors"].as_array().unwrap() {
        let canon = norn_api::jcs::canonicalize_text(v["manifestJson"].as_str().unwrap()).unwrap();
        let d = format!("sha256:{}", sha(&canon));
        assert_eq!((canon.as_str(), d.as_str(), derived_version(&d).as_str()), (v["canonical"].as_str().unwrap(), v["manifestDigest"].as_str().unwrap(), v["version"].as_str().unwrap()));
    }
    let d64 = format!("sha256:{}", "a".repeat(64));
    assert_eq!(AgentToolBinding::new("b1", "executor:github/create_issue@1.2.0", &d64).unwrap().connector, "executor:github/create_issue@1.2.0");
    for bad in ["executor:github/create_issue", "github/create_issue@1", "executor:github@1", "executor:/create_issue@1", "executor:github/ create_issue@1", "executor:git/hub/create_issue@1", ""] {
        assert!(!connector_well_formed(bad) && AgentToolBinding::new("b1", bad, &d64).is_err());
    }
    for bad in ["a".repeat(64), format!("sha256:{}", "A".repeat(64)), format!("sha256:{}", "a".repeat(63))] {
        assert!(AgentToolBinding::new("b1", "executor:github/create_issue@1", bad).is_err());
    }
    assert!(AgentToolBinding::new(" ", "executor:github/create_issue@1", format!("sha256:{}", "0".repeat(64))).is_err());

    let c = C::new(DefinitionKinds::default().with_roles(ROLES));
    let good = bnd("Open issues", "member", &j(r#"{"repo":{"fixed":"norn/norn"},"state":{"fixed":"open"}}"#));
    assert_eq!(c.ins("binding", "studio.binding.issues", &good, None).0, 200);
    assert_eq!(c.list("&kind=binding")["items"][0]["title"], "Open issues");
    let (mut tamp, mut ver, mut unk, mut blank) = (good.clone(), good.clone(), good.clone(), good.clone());
    (tamp["inputSchema"]["properties"]["repo"]["type"], ver["connector"]["version"], unk["extra"], blank["connector"]["app"]) = (json!("number"), json!("sha256-000000000000"), json!(true), json!(" "));
    for (p, cd, pt) in [
        (tamp, "definition.binding_digest_mismatch", "/manifestDigest"),
        (ver, "definition.binding_version_mismatch", "/connector/version"),
        (bnd("  ", "member", &j("{}")), "definition.binding_label_invalid", "/label"),
        (bnd("L", "root", &j("{}")), "definition.binding_role_unknown", "/runRole"),
        (bnd("L", "member", &j(r#"{"nope":{"fixed":1}}"#)), "definition.binding_mapping_unknown_field", "/inputMapping/nope"),
        (bnd("L", "member", &j(r#"{"limit":{"fixed":"ten"}}"#)), "definition.binding_mapping_invalid", "/inputMapping/limit/fixed"),
        (bnd("L", "member", &j(r#"{"state":{"fixed":"merged"}}"#)), "definition.binding_mapping_invalid", "/inputMapping/state/fixed"),
        (bnd("L", "member", &j(r#"{"repo":"norn/norn"}"#)), "definition.binding_mapping_invalid", "/inputMapping/repo"),
        (unk, "definition.binding_invalid_payload", "/extra"),
        (blank, "definition.binding_connector_invalid", "/connector/app"),
    ] {
        let (st, r) = c.ins("binding", "studio.binding.bad", &p, None);
        assert_eq!(st, 422);
        has_p(&r, cd, pt);
    }
    assert_eq!(C::new(DefinitionKinds::default()).ins("binding", "studio.binding.issues", &good, None).0, 422);

    for (inp, pt) in [
        (j(r#"{"type":"object","properties":{"state":{"enum":["e\u0301"]}}}"#), "/inputSchema/properties/state/enum/0"),
        (j(r#"{"type":"object","properties":{"e\u0301tat":{"type":"string"}}}"#), "/inputSchema/properties/e\u{301}tat"),
    ] {
        let p = bnd_over(&inp, "Accents", "member", &j("{}"));
        let (st, r) = c.ins("binding", "studio.binding.nfd", &p, None);
        assert_eq!((st, ptrs(&r), c.get("studio.binding.nfd", "", VWR).0), (422, vec![("definition.binding_not_nfc".into(), pt.into())], 404));
    }
    let nfc_p = bnd_over(&j(r#"{"type":"object","properties":{"\u00e9tat":{"type":"string"},"state":{"enum":["\u00e9"]}}}"#), "Accents", "member", &j(r#"{"state":{"fixed":"\u00e9"}}"#));
    assert_eq!(c.ins("binding", "studio.binding.nfc", &nfc_p, None).0, 200);
    let s = &c.get("studio.binding.nfc", "", VWR).1["payload"];
    assert_eq!(*s, nfc_p);
    assert_eq!(s["manifestDigest"], manifest_digest("executor", "github", "list_issues", &s["inputSchema"], &s["outputSchema"]).unwrap());

    let out = j(r#"{"type":"object"}"#);
    let dig = |s: &Value| manifest_digest("executor", "github", "list_issues", s, &out).unwrap();
    let atk = r#"{"type":"object","properties":{"limit":{"type":"number","minimum":333333333.33333329}}}"#;
    let lval = j(atk);
    let (ld, exact) = (dig(&lval), dig(&norn_api::jcs::read(atk).unwrap()));
    assert_ne!(ld, exact);
    let mk_raw = |s: &str, d: &str| format!(r#"{{"connector":{{"gateway":"executor","origin":"https://executor.example","app":"github","tool":"list_issues","version":"{}"}},"inputSchema":{s},"outputSchema":{{"type":"object"}},"manifestDigest":"{d}","label":"Legacy","inputMapping":{{}},"runRole":"member"}}"#, derived_version(d));
    let stored = String::from_utf8(norn_ir::RuntimeValue::from_json_text(mk_raw(atk, &ld)).unwrap().canonical_json().unwrap()).unwrap();
    let s_cl = stored.clone();
    let lc = C::seeded(crate::storage::engine().unwrap(), DefinitionKinds::default().with_roles(ROLES), move |st, sc| seed_ret(st, sc, "binding", "studio.binding.legacy", "Legacy", s_cl));
    assert_eq!(lc.ins_raw("studio.binding.legacy", Some(1), &stored).1["version"], 2);
    assert_eq!(lc.ins_raw("studio.binding.legacy", Some(2), &stored.replace("333333333.33333329", "3.3333333333333329e8")).1["version"], 3);
    has_p(&lc.ins_raw("studio.binding.fresh", None, &stored).1, "definition.binding_digest_mismatch", "/manifestDigest");
    let mut ch = j(&stored.replace("333333333.33333329", "5"));
    let ex = dig(&ch["inputSchema"]);
    (ch["manifestDigest"], ch["connector"]["version"]) = (json!(ex), json!(derived_version(&ex)));
    assert_eq!(lc.ins("binding", "studio.binding.legacy", &ch, Some(3)).1["version"], 4);
    has_p(&lc.ins_raw("studio.binding.legacy", Some(4), &stored).1, "definition.binding_digest_mismatch", "/manifestDigest");

    let fs = serde_json::to_string(&lval).unwrap();
    let sd = dig(&norn_api::jcs::read(&fs).unwrap());
    assert_eq!(c.ins_raw("studio.binding.seeded", None, &mk_raw(&fs, &sd)).0, 200);
    has_p(&c.ins_raw("studio.binding.seeded", Some(1), &mk_raw(atk, &sd)).1, "definition.binding_digest_mismatch", "/manifestDigest");
    assert_eq!(c.ins_raw("studio.binding.seeded", Some(1), &mk_raw(atk, &exact)).1["version"], 2);

    fn stub_ag(p: &str, ctx: &AgentAdmissionContext) -> Vec<Diagnostic> {
        let m = j(p)["model"].as_str().unwrap_or("").to_owned();
        if ctx.models.contains(&m) { vec![] } else { diag("agent.validation.unknown_model", m, "/model") }
    }
    fn bind_ag(p: &str, ctx: &AgentAdmissionContext) -> Vec<Diagnostic> {
        let t = j(p)["tools"][0].as_str().unwrap_or("").to_owned();
        if ctx.bindings.iter().any(|b| b.id == t && b.connector.starts_with("executor:github/list_issues@sha256-")) { vec![] } else { diag("agent.validation.unbound_tool", t, "/tools/0") }
    }
    let ctx = AgentAdmissionContext { models: BTreeSet::from(["claude-opus-5-5".into()]), bindings: vec![], laws: BTreeSet::new(), limits: ResourceLimitProfile::norn_limits_v1() };
    let ca = C::new(DefinitionKinds::default().with_agent(stub_ag, ctx));
    has_p(&ca.ins("agent", "studio.agent.triage", &j(r#"{"title":"Triage","model":"gpt-x"}"#), None).1, "agent.validation.unknown_model", "/model");
    assert_eq!(ca.ins("agent", "studio.agent.triage", &j(r#"{"title":"Triage","model":"claude-opus-5-5"}"#), None).0, 200);
    assert_eq!(ca.list("&kind=agent")["items"][0]["title"], "Triage");
    assert_eq!(ptrs(&ca.ins("dashboard", "studio.agent.triage", &dash("A"), Some(1)).1)[0].0, "definition.id_in_use");

    let ectx = || AgentAdmissionContext { models: BTreeSet::new(), bindings: vec![], laws: BTreeSet::new(), limits: ResourceLimitProfile::norn_limits_v1() };
    let cb = C::new(DefinitionKinds::default().with_roles(ROLES).with_agent(bind_ag, ectx()));
    let ag = j(r#"{"title":"Triage","tools":["studio.binding.issues"]}"#);
    assert_eq!(cb.adm("agent", "studio.agent.triage", &ag)["admitted"], false);
    assert_eq!(cb.ins("binding", "studio.binding.issues", &bnd("Issues", "member", &j("{}")), None).0, 200);
    assert_eq!(cb.adm("agent", "studio.agent.triage", &ag)["admitted"], true);
    assert_eq!(cb.ret("studio.binding.issues", 1).0, 200);
    has_p(&cb.adm("agent", "studio.agent.triage", &ag), "agent.validation.unbound_tool", "/tools/0");

    thread_local! { static RACE: std::cell::RefCell<Option<std::rc::Rc<C>>> = const { std::cell::RefCell::new(None) }; }
    fn racing(p: &str, ctx: &AgentAdmissionContext) -> Vec<Diagnostic> {
        let f = bind_ag(p, ctx);
        if let Some(c) = RACE.with(|r| r.borrow_mut().take()) {
            assert_eq!(c.ret("studio.binding.issues", 1).0, 200);
        }
        f
    }
    let rc = std::rc::Rc::new(C::new(DefinitionKinds::default().with_roles(ROLES).with_agent(racing, ectx())));
    assert_eq!(rc.ins("binding", "studio.binding.issues", &bnd("Issues", "member", &j("{}")), None).0, 200);
    RACE.with(|r| *r.borrow_mut() = Some(std::rc::Rc::clone(&rc)));
    chk_code(rc.ins("agent", "studio.agent.triage", &ag, None), 409, "definition.version_conflict");
    assert_eq!(rc.get("studio.agent.triage", "", VWR).0, 404);
}

#[rustfmt::skip]
fn flows_ownership_commands_reserved_receipts_and_reopen() {
    let cell = C::new(fkinds());
    let (st, refu) = cell.flw(&fbody(FID, &lowered(), None));
    assert!(st == 422 && !ptrs(&refu).is_empty() && ptrs(&refu).iter().all(|(cd, p)| cd == "definition.flow_function_unknown" && p.starts_with("/artifacts/1/payload/graph/nodes/")));

    cell.bind_tool();
    let (st, inst) = cell.flw(&fbody(FID, &lowered(), None));
    assert_eq!((st, inst["flow"].clone()), (200, j(r#"{"flowId":"crm.route_message","version":"1.0.0","ruleArtifactId":"crm.route_message.flow.rule","runType":"crm.RouteMessageRun"}"#)));
    let cat = cell.0.get("/v1/definitions", "", VWR).1.to_string();
    assert!(cat.contains("crm.route_message.flow.rule") && cat.contains("crm.RouteMessageRun.entity"));
    let doc = cell.get(FID, "", VWR).1;
    assert_eq!(doc["restatement"], "Automation \"crm.route_message\" (version 1.0.0).\nIt runs when a run of it is started.\n1. classify: calls norn.classify.whatsapp-intent at version 1.");
    let filtered_flows = cell.list(&format!("&kind=flow&uses={TOOL}"));
    assert_eq!((filtered_flows["items"].as_array().unwrap().len(), filtered_flows["items"][0]["pinnedVersion"].as_str()), (1, Some("1")));
    let rule = lowered().into_iter().find(|a| a["kind"] == "rule").unwrap();
    let pairs: Vec<_> = norn_checker::flow_performs::perform_refs(&rule["payload"]).unwrap().into_iter().filter_map(|p| p.name).collect();
    assert!(!pairs.is_empty() && pairs.iter().all(|p| *p == (TOOL.into(), "1".into())));
    assert_eq!(cell.list("&kind=flow&uses=studio.binding.other")["items"], j("[]"));
    assert_eq!(cell.0.get(LIST, &format!("&kind=dashboard&uses={TOOL}"), VWR).0, 400);

    assert_eq!(cell.ins("binding", TOOL, &bnd("Intent v2", "member", &j("{}")), Some(1)).0, 200);
    let (st, stale) = cell.flw(&fbody(FID, &lowered(), Some(1)));
    assert!(st == 422 && codes(&stale).iter().all(|cd| cd == "definition.flow_function_unknown"));
    chk_code(cell.ret(FID, 1), 409, "definition.flow_runs_live");

    let cbi = C::new(DefinitionKinds::default().with_builtins(|f, v| f == TOOL && v == 1).with_restater(checker_restatement));
    assert_eq!(cbi.flw(&fbody(FID, &lowered(), None)).0, 200);
    let dec: Vec<Value> = serde_json::from_str(&serde_json::to_string(&lowered()).unwrap().replace(&format!("function: '{TOOL}'"), "function: 'norn.decision'")).unwrap();
    let dp = json!({"flow": {"id": FID, "version": "1.0.0"}, "artifacts": dec}).to_string();
    let restatement = norn_api::flow_definitions::restate(&dp).unwrap();
    assert!(restatement.starts_with("Automation \"crm.route_message\" (version 1.0.0).") && restatement.ends_with("1. classify: asks a person to decide, and waits for their decision.") && norn_api::flow_definitions::restate(&dp).unwrap() == restatement);

    let cl = C::new(fkinds());
    cl.bind_tool();
    let mut b = fbody(FID, &lowered(), None);
    b["payload"]["flow"]["title"] = json!("Route a WhatsApp message");
    b["payload"]["flow"]["steps"] = j(r#"[{"id":"classify","label":"Classify the intent"}]"#);
    let lw = cl.0.post(ADMIT, ADM, &b).1["restatement"].as_str().unwrap().to_owned();
    assert_eq!(lw, "Automation \"Route a WhatsApp message\" (version 1.0.0).\nIt runs when a run of it is started.\n1. Classify the intent: calls norn.classify.whatsapp-intent at version 1.");
    chk_code(cl.0.post(INST, ADM, &b), 422, "definition.signoff_required");
    let mut wrong = b.clone();
    wrong["signoff"] = json!({"restatementSha256": sha("other")});
    chk_code(cl.flw(&wrong), 422, "definition.signoff_mismatch");
    b["signoff"] = json!({"restatementSha256": sha(&lw)});
    assert_eq!(cl.flw(&b).1["flow"]["title"], "Route a WhatsApp message");
    assert_eq!(cl.list("&kind=flow")["items"][0]["title"], "Route a WhatsApp message");
    for (ed, cd, pt) in [
        (j(r#"{"title":""}"#), "definition.flow_label_invalid", "/flow/title"),
        (j(r#"{"steps":[{"id":"classify","label":"two\nlines"}]}"#), "definition.flow_label_invalid", "/flow/steps/0/label"),
        (j(r#"{"steps":[{"id":"a","label":"A"},{"id":"a","label":"B"}]}"#), "definition.flow_shape_invalid", "/flow/steps/1"),
        (j(r#"{"owner":"x"}"#), "definition.flow_shape_invalid", "/flow/owner"),
    ] {
        let mut fb = fbody(FID, &lowered(), None);
        for (k, v) in ed.as_object().unwrap() { fb["payload"]["flow"][k] = v.clone(); }
        has_p(&cl.0.post(ADMIT, ADM, &fb).1, cd, pt);
    }
    let bare = C::new(DefinitionKinds::default().with_roles(ROLES));
    bare.bind_tool();
    chk_code(bare.flw(&fbody(FID, &lowered(), None)), 422, "definition.signoff_unavailable");

    let co = C::new(fkinds());
    co.bind_tool();
    let adm = |b: &Value| co.0.post(ADMIT, ADM, b).1;
    assert_eq!(codes(&adm(&fbody("crm.other_flow", &lowered(), None))), ["definition.flow_id_mismatch"]);
    let (mut foreign, mut decl) = (lowered(), lowered());
    let mut ex = foreign[0].clone();
    ex["artifactId"] = json!("crm.Other.entity");
    foreign.push(ex);
    decl.push(j(include_str!("../../../fixtures/ir/commerce-sales-order-submit-invoice.action.json")));
    assert!(codes(&adm(&fbody(FID, &foreign, None))).contains(&"definition.flow_artifact_foreign".into()));
    assert!(codes(&adm(&fbody(FID, &decl, None))).contains(&"definition.flow_action_declared".into()));
    let fscope: Vec<Value> = serde_json::from_str(LOWERED).unwrap();
    assert!(codes(&adm(&fbody(FID, &fscope, None))).contains(&"definition.flow_scope_conflict".into()));
    let comp: Vec<Value> = serde_json::from_str(&serde_json::to_string(&lowered()).unwrap().replace(&format!(r#"{{"kind":"const","value":{{"kind":"text","value":"{TOOL}"}}}}"#), r#"{"kind":"read","path":{"alias":"input","property":"fn"}}"#)).unwrap();
    let found = adm(&fbody(FID, &comp, None));
    assert!(codes(&found).iter().all(|cd| cd == "definition.flow_function_unknown") && found["diagnostics"][0]["message"].as_str().unwrap().contains("not a literal"));
    assert_eq!(codes(&adm(&fbody(FID, &lowered()[..1], None))), ["definition.flow_shape_invalid"]);

    let edit = |f: &dyn Fn(&mut Value)| {
        let mut a = lowered();
        for x in a.iter_mut().filter(|x| x["kind"] == "rule") {
            for n in x["payload"]["graph"]["nodes"].as_array_mut().unwrap().iter_mut().filter(|n| n["type"] == "decisionTableNode") { f(n); }
        }
        a
    };
    let rec_ty = json!({"kind": "record", "members": {"kind": {"kind": "text", "maxBytes": 64}}});
    let shadow_cmd = json!({"params": [], "body": {"lets": [{"id": 0, "ty": {"kind": "text", "maxBytes": 64}, "op": {"kind": "const", "value": {"kind": "text", "value": "perform"}}}, {"id": 1, "ty": {"kind": "text", "maxBytes": 64}, "op": {"kind": "const", "value": {"kind": "text", "value": "norn.uninstalled"}}}, {"id": 2, "ty": {"kind": "text", "maxBytes": 64}, "op": {"kind": "const", "value": {"kind": "text", "value": "1"}}}, {"id": 3, "ty": {"kind": "record", "members": {"function": {"kind": "text", "maxBytes": 64}, "functionVersion": {"kind": "text", "maxBytes": 64}, "kind": {"kind": "text", "maxBytes": 64}}}, "op": {"kind": "record", "fields": {"function": 1, "functionVersion": 2, "kind": 0}}}, {"id": 4, "ty": {"kind": "list", "elem": {"kind": "record", "members": {"function": {"kind": "text", "maxBytes": 64}, "functionVersion": {"kind": "text", "maxBytes": 64}, "kind": {"kind": "text", "maxBytes": 64}}}, "maxLen": 1}, "op": {"kind": "list", "items": [3]}}], "result": 4}});
    for expr in [
        json!({"params": [], "body": {"lets": [{"id": 0, "ty": rec_ty, "op": {"kind": "read", "path": {"alias": "event", "property": "command"}}}, {"id": 1, "ty": {"kind": "list", "elem": rec_ty, "maxLen": 1}, "op": {"kind": "list", "items": [0]}}], "result": 1}}),
        json!({"params": [], "body": {"lets": [{"id": 0, "ty": {"kind": "list", "elem": rec_ty, "maxLen": 4}, "op": {"kind": "read", "path": {"alias": "event", "property": "commands"}}}], "result": 0}}),
        json!({"params": [], "body": {"lets": [{"id": 0, "ty": {"kind": "text", "maxBytes": 64}, "op": {"kind": "read", "path": {"alias": "event", "property": "kind"}}}, {"id": 1, "ty": rec_ty, "op": {"kind": "record", "fields": {"kind": 0}}}, {"id": 2, "ty": {"kind": "list", "elem": rec_ty, "maxLen": 1}, "op": {"kind": "list", "items": [1]}}], "result": 2}}),
    ] {
        let a = edit(&|n| for r in n["content"]["rules"].as_array_mut().unwrap() { if r.get("o_commands").is_some() { r["o_commands"] = expr.clone(); } });
        assert!(codes(&co.flw(&fbody(FID, &a, None)).1).contains(&"definition.flow_command_unverifiable".into()));
    }
    for fld in [" commands ", "commands.0"] {
        let a = edit(&|n| {
            n["content"]["outputs"].as_array_mut().unwrap().push(json!({"id": "o_shadow", "name": "shadow", "field": fld}));
            for r in n["content"]["rules"].as_array_mut().unwrap() { r["o_shadow"] = shadow_cmd.clone(); }
        });
        assert!(codes(&co.flw(&fbody(FID, &a, None)).1).contains(&"definition.flow_command_unverifiable".into()));
    }
    assert_eq!(co.flw(&fbody(FID, &lowered(), None)).0, 200);
    let twin = "crm.route__message";
    let mut ta = lowered();
    for a in ta.iter_mut().filter(|a| a["kind"] == "rule") { a["artifactId"] = json!(format!("{twin}.flow.rule")); }
    let mut tb = fbody(twin, &ta, None);
    tb["payload"]["flow"]["id"] = json!(twin);
    assert_eq!(codes(&co.flw(&tb).1), ["definition.flow_artifact_conflict"]);
    assert_eq!(co.flw(&fbody(FID, &lowered(), Some(1))).0, 200);

    use std::sync::atomic::{AtomicUsize, Ordering};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    static LIMIT: AtomicUsize = AtomicUsize::new(0);
    fn vanish(f: &str, v: u32) -> bool { f == TOOL && v == 1 && CALLS.fetch_add(1, Ordering::SeqCst) < LIMIT.load(Ordering::SeqCst) }
    let cv = C::new(DefinitionKinds::default().with_builtins(vanish).with_restater(checker_restatement));
    LIMIT.store(usize::MAX, Ordering::SeqCst);
    let mut b = fbody(FID, &lowered(), None);
    b["signoff"] = json!({"restatementSha256": cv.0.post(ADMIT, ADM, &b).1["restatementSha256"]});
    CALLS.store(0, Ordering::SeqCst);
    LIMIT.store(pairs.len(), Ordering::SeqCst);
    let (st, r) = cv.flw(&b);
    assert!(st == 422 && r["diagnostics"][0]["message"].as_str().unwrap().contains("no longer installed") && cv.get(FID, "", VWR).0 == 404);

    let mut core = fbody("core.example", &lowered(), None);
    core["payload"]["flow"]["id"] = json!("core.example");
    for b in [core, json!({"kind": "binding", "id": "std.tool", "payload": bnd("T", "member", &j("{}"))}), json!({"kind": "dashboard", "id": "core.dashboard", "payload": dash("A")})] {
        chk_code(co.flw(&b), 400, "definition.id_reserved");
    }
    assert_eq!((co.get("core.dashboard", "", VWR).0, co.ret("core.dashboard", 1).0), (404, 404));
    let sd = String::from_utf8(norn_ir::RuntimeValue::from_json(dash("Core")).unwrap().canonical_json().unwrap()).unwrap();
    let cs = C::seeded(crate::storage::engine().unwrap(), DefinitionKinds::default(), move |st, sc| seed_ret(st, sc, "dashboard", "core.dashboard", "Core", sd));
    assert_eq!(cs.get("core.dashboard", "", VWR).1["payload"], dash("Core"));
    assert_eq!(cs.ins("dashboard", "core.dashboard", &dash("Core, revised"), Some(1)).1["version"], 2);
    assert_eq!(cs.ret("core.dashboard", 2).1["version"], 3);
    assert_eq!(cs.get("core.dashboard", "", VWR).1["lifecycle"], "retired");
    chk_code(cs.ins("dashboard", "core.other", &dash("Other"), None), 400, "definition.id_reserved");

    let cr = C::new(DefinitionKinds::default());
    let r1 = cr.ins("dashboard", "studio.dashboard.receipts", &dash("R1"), None).1["receipt"]["receiptHash"].as_str().unwrap().to_owned();
    let r2 = cr.ins("dashboard", "studio.dashboard.receipts", &dash("R2"), Some(1)).1["receipt"]["receiptHash"].as_str().unwrap().to_owned();
    for (q, raw, t) in [("&version=1", &r1, "R1"), ("", &r2, "R2")] {
        let p = "/v1/definitions/studio.dashboard.receipts";
        assert_eq!(j(&cr.raw("GET", p, &format!("{SCOPE}{q}"), ADM, "").body)["receipt"]["receiptHash"], raw.as_str());
        let vr = cr.raw("GET", p, &format!("{SCOPE}{q}"), VWR, "");
        assert_eq!((&j(&vr.body)["payload"], j(&vr.body)["receipt"]["receiptHash"].as_str()), (&dash(t), Some(rhandle(raw).as_str())));
        assert!(!vr.body.contains(&r1) && !vr.body.contains(&r2));
    }
    let lr = cr.raw("GET", LIST, &format!("{SCOPE}&kind=dashboard&include=retired"), VWR, "");
    assert!(!lr.body.contains(&r1) && !lr.body.contains(&r2));
    let bb = json!({"kind": "binding", "id": "studio.binding.bare", "payload": bnd("O", "member", &j("{}"))}).to_string();
    for (m, p, a, bd) in [("POST", INST, ADM, bb.as_str()), ("GET", "/v1/definitions/studio.binding.bare", VWR, ""), ("GET", "/v1/definitions/studio.binding.bare", ADM, "")] {
        let r = server::handle_all(&bare.0.host, &bare.0.principals, None, &bare.0.kinds, &request(m, p, SCOPE, a, NOW, bd));
        assert_eq!((r.status, j(&r.body)["receipt"]["receiptHash"].clone()), (200, Value::Null));
    }

    let dir = crate::storage::directory().unwrap();
    let path = dir.path().join("cell.sqlite");
    let open = || crate::storage::open(&path, norn_cell::StoreOptions::default()).unwrap();
    {
        let cf = C::seeded(open(), fkinds(), |_, _| {});
        cf.bind_tool();
        assert_eq!(cf.flw(&fbody(FID, &lowered(), None)).0, 200);
    }
    let re = analytics::provision(open(), &analytics::analytics_scope()).unwrap();
    let head = re.store.verified_head().unwrap().commits;
    assert!(re.store.read().installed_definitions(None).unwrap().unwrap().canonical_set.contains("crm.route_message.flow.rule"));
    assert!(re.store.model().object_types().any(|t| t.name.as_str() == "crm.RouteMessageRun"));
    drop(re);
    assert_eq!(analytics::provision(open(), &analytics::analytics_scope()).unwrap().store.verified_head().unwrap().commits, head);
}

struct ReadRulesRefuse(ReadPolicy);
#[rustfmt::skip]
impl norn_api::authz::Authorizer for ReadRulesRefuse {
    fn read(&self, r: &norn_api::authz::ReadRequest<'_>) -> Result<(), norn_api::refusal::Refusal> { self.0.read(r) }
    fn action(&self, r: &norn_kernel::ActionAuthzRequest<'_>) -> Result<(), norn_kernel::ActionDenial> { self.0.action(r) }
    fn action_read(&self, r: &norn_kernel::ActionReadAuthzRequest<'_>) -> Result<(), norn_kernel::ActionDenial> { self.0.action_read(r) }
    fn action_read_type(&self, r: &norn_kernel::ActionReadTypeAuthzRequest<'_>) -> Result<(), norn_kernel::ActionDenial> { self.0.action_read_type(r) }
    fn admits_model(&self, _: &[norn_ir::ObjectTypeDef]) -> Result<(), norn_api::refusal::Refusal> {
        Err(norn_api::refusal::Refusal::new(http::StatusCode::CONFLICT, "defs.migration_refused", "cannot carry live data", "read rules do not compile"))
    }
    fn disclose_refusal_detail(&self, r: &norn_api::authz::RefusalDetailRequest<'_>) -> bool { self.0.disclose_refusal_detail(r) }
    fn authorize(&self, r: &norn_api::authz::AccessRequest<'_>) -> Result<(), norn_api::refusal::Refusal> { self.0.authorize(r) }
}

#[rustfmt::skip]
fn read_policy_admits_only_compilable_models_and_refuses_unservable_flows() {
    use norn_api::authz::Authorizer as _;
    let scope = analytics::analytics_scope();
    let op = analytics::provision(crate::storage::engine().unwrap(), &scope).unwrap();
    let types: Vec<_> = op.store.model().object_types().cloned().collect();
    let pol = ReadPolicy::compile(types.iter(), &scope, &DEMO_GRANTS).unwrap();
    assert!(pol.admits_model(&types).is_ok());
    let mut doubled = types.clone();
    doubled.push(types[0].clone());
    let err = pol.admits_model(&doubled).unwrap_err();
    assert_eq!((err.status, err.code.as_str()), (409, "defs.migration_refused"));

    let dir = crate::storage::directory().unwrap();
    let path = dir.path().join("cell.sqlite");
    let open = || crate::storage::open(&path, norn_cell::StoreOptions::default()).unwrap();
    let before = {
        let c = C::seeded(open(), fkinds(), |_, _| {});
        c.bind_tool();
        c.0.host.active_definitions().unwrap().unwrap().version
    };
    {
        let op = analytics::provision(open(), &scope).unwrap();
        let pol = ReadPolicy::compile(op.store.model().object_types(), &scope, &DEMO_GRANTS).unwrap();
        let pr = FixturePrincipals::new(DEMO_FIXTURES, pol.caller());
        let host = DevHost::from_store(op.store, scope.clone(), |c| c.payload.clone()).unwrap().with_authorizer(ReadRulesRefuse(pol));
        let questions = DemoQuestions::new(op.plan, scope.clone()).with_handle_key(&HK).with_metrics(op.definitions, op.catalog);
        let c = C(Cell { host, questions, principals: pr, kinds: fkinds() });
        chk_code(c.flw(&fbody(FID, &lowered(), None)), 409, "defs.migration_refused");
        assert_eq!(c.0.host.active_definitions().unwrap().unwrap().version, before);
    }
    let re = analytics::provision(open(), &scope).unwrap();
    assert!(!re.store.model().object_types().any(|t| t.name.as_str() == "crm.RouteMessageRun"));
    assert_eq!(re.store.read().installed_definitions(None).unwrap().unwrap().version, before);
}
