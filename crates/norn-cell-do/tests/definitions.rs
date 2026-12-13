#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    reason = "definitions route integration tests"
)]

use super::hosted::{
    ANALYTICS_SCOPE as SCOPE, AnalyticsCell as Cell, NOW, dashboard as host_dash, request,
};
use norn_api::binding_definitions::{derived_version, manifest_digest};
use norn_api::definition_routes::DefinitionKinds;
use norn_cell::compute::lineage::{keyed_lineage_handle, keyed_receipt_handle};
use norn_cell::engine::NativeEngine;
use norn_cell_do::analytics::{self};
use norn_cell_do::policy::ReadPolicy;
use norn_cell_do::principal::DEMO_FIXTURES;
use norn_cell_do::server::{self, Response};
use serde_json::{Value, json};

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
