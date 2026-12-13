#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    reason = "integration-test crate: fixture helpers unwrap and index"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]
//! Action commit path, naming series, owned rows, synchronous rules, and approved intents.
use crate::support::*;
use norn_checker::obligations::conservation::{self as cons, CellKey, Delta, Failure, Rational};
use norn_ir::{
    ActionEffectProgram as AEP, ActionRoot, ObjectTypeDef, ObjectTypeName as OTN, UnitRef,
    UnitSystem, UpsertWriteMode,
};
use norn_kernel::agreement_replay::{Actual, Agreement, CandidateWriter, CheckedLaw, EvidenceKind};
use norn_kernel::cell_host::{JsonObject, JsonValue as JV};
use norn_kernel::{
    ActionCallRecord as ACR, ActionOutcome as AO, ActionRefusal as AR, DecisionRefusal as DR,
    FactEvent as FE, FactKey as FK, FactVersion as FV, *,
};
use norn_testkit::hegel::{self, generators as gs};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
const CHANGED: &str = "action.approved_intent_changed";
const ORDER: &str = "commerce.SalesOrder";
const NAMED: &str = "commerce.NamedOrder";
const CHILD: &str = "commerce.OwnedSeriesLine";
#[cfg(kernel_trace)]
#[path = "../../../verification/kernel-v2/drivers/approval.rs"]
mod approval_trace;
const T25: u64 = 1_767_225_600_000;
const T26: u64 = 1_767_243_600_000;
type Cat<'a> = TypeCatalog<'a>;
type Req<'a> = ActionCall<'a>;
type Err = AR<Infallible>;
fn fix(p: &str) -> Value {
    let f = format!("{}/../../fixtures/{p}", env!("CARGO_MANIFEST_DIR"));
    j(&std::fs::read_to_string(f).unwrap())
}
fn base_act() -> Value {
    fix("ir/commerce-sales-order-submit-invoice.action.json")["payload"].clone()
}
fn order_types() -> Vec<ObjectTypeDef> {
    let e = fix("ir/entity-v2/artifact-set/commerce-sales-order.entity.json");
    vec![
        jv(e["payload"]["objectType"].clone()),
        j(
            r#"{"name":"commerce.Quote","properties":[{"id":"so_number","type":{"kind":"text"}},{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"approved"}]},"default":"draft"}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["approved"],"transitions":[{"id":"approve","from":["draft"],"to":"approved"}]}]}"#,
        ),
    ]
}
fn imm_types() -> Vec<ObjectTypeDef> {
    let mut v = serde_json::to_value(order_types().remove(0)).unwrap();
    let ps = v["properties"].as_array_mut().unwrap();
    let st = ps.iter_mut().find(|p| p["id"] == "status").unwrap();
    st["type"]["values"]
        .as_array_mut()
        .unwrap()
        .push(json!({"value": "submitted"}));
    let mut d: ObjectTypeDef = jv(v);
    d.lifecycles[0].immutable = vec!["submitted".into(), "cancelled".into()];
    let ts = &mut d.lifecycles[0].transitions;
    let c = ts.iter_mut().find(|t| t.id.as_str() == "cancel").unwrap();
    c.from = vec!["draft".into(), "approved".into(), "submitted".into()];
    vec![d]
}
fn act(id: &str, tr: &str) -> ActionRoot {
    let mut p = base_act();
    p["actionId"] = json!(id);
    p["effectProgram"]["transition"] = json!(tr);
    jv(p)
}
fn approve() -> ActionRoot {
    act("commerce.sales_order.approve", "approve")
}
#[rustfmt::skip]
fn approve_cmd(name: &Value) -> ActionRoot {
    let mut a = approve();
    a.commands = jv(json!([{"connector":"erpnext","operation":"submit","doctype":"Sales Order","name":name,"fields":{}}]));
    a
}
#[rustfmt::skip]
fn approve_guarded(m: &Value, o: &Value, rs: &Value) -> ActionRoot {
    let mut p = base_act();
    p["actionId"] = json!("commerce.sales_order.approve");
    p["effectProgram"]["transition"] = json!("approve");
    p["inputSchema"] = j(r#"{"type":"object","properties":{"so_number":{"type":"string"},"modified":{"type":"string"},"owner":{"type":"string"},"rows":{"type":"array","items":{"type":"object","properties":{"item_code":{"type":"string"},"qty":{"type":"integer"}},"required":["item_code","qty"],"additionalProperties":false}}},"required":["so_number","modified","owner","rows"],"additionalProperties":false}"#);
    p["commands"] = json!([{"connector":"erpnext","operation":"update","doctype":"Sales Order","name":core_read("input",&[],"so_number",core_text_ty()),"expectedModified":m,"fields":{"description":core_read("input",&[],"owner",core_text_ty())},"childMerges":[{"field":"items","ownershipField":"custom_norn_owner","ownershipValue":o,"rowKeyField":"item_code","rows":rs}]}]);
    jv(p)
}
fn upsert_for(id: &str, kind: &str, mode: Value) -> ActionRoot {
    let mut p = base_act();
    p["actionId"] = json!(id);
    p["effectProgram"] = json!({"kind":"upsert_input_object","objectIdField":"so_number","objectKind":kind,"entityArtifactId":"commerce.SalesOrder.entity","entityArtifactVersion":"0.1.0"});
    p["effectProgram"]["writeMode"] = mode;
    jv(p)
}
fn call<'a>(action: &'a ActionRoot, so: &str, key: &str) -> Req<'a> {
    ActionCall {
        action,
        action_artifact_id: "fixture.action",
        action_version: "0.1.0",
        scope: demo_scope(),
        actor: "agent:ops".into(),
        approved_intent: None,
        input: JsonObject::from([("so_number".into(), JV::from(so))]),
        idempotency_key: key.into(),
        object_type: None,
        turn: tn(&format!("turn-{key}")),
        trace: None,
    }
}
fn gcall<'a>(a: &'a ActionRoot, k: &str) -> Req<'a> {
    let mut c = call(a, "SO-1", k);
    c.input = j(
        r#"{"so_number":"SO-1","modified":"2026-10-09 13:00:00","owner":"norn:rule/hold","rows":[{"item_code":"ITEM-1","qty":3},{"item_code":"ITEM-2","qty":5}]}"#,
    );
    c
}
fn seed(c: &mut Cell, ty: &str, so: &str, st: &str) -> FK {
    let k = fk(ty, so);
    let v = rec(json!({"so_number": so, "status": st}));
    c.commit(create_commit(k.clone(), v)).unwrap();
    k
}
fn draft_order(key: &str) -> (Cell, FK) {
    let mut cell = new_cell();
    let order = seed(&mut cell, ORDER, key, "draft");
    (cell, order)
}
#[track_caller]
fn ca(c: &mut Cell, cat: &Cat<'_>, r: &Req<'_>) -> AO {
    commit_action(c, cat, r, &AllowWithNamingSeries).unwrap()
}
#[track_caller]
fn ok_c(o: AO) -> (CommitReceipt, ACR, FV) {
    let AO::Committed {
        receipt,
        record,
        target_version,
    } = o
    else {
        panic!()
    };
    (receipt, record, target_version)
}
#[track_caller]
fn bad(c: &mut Cell, k: &Cat<'_>, r: &Req<'_>, a: &dyn ActionAuthorizer, cd: &str) -> Err {
    let l = c.ledger().len();
    let e = commit_action(c, k, r, a).unwrap_err();
    assert_eq!((e.code(), c.ledger().len()), (cd, l), "{e}");
    assert!(!e.to_string().is_empty());
    e
}
#[track_caller]
fn assert_refused(c: &mut Cell, k: &Cat<'_>, r: &Req<'_>, cd: &str) -> Err {
    bad(c, k, r, &AllowWithNamingSeries, cd)
}
fn okey(o: AO) -> String {
    match o {
        AO::Committed { record, .. } | AO::Replayed { record } => record.object.key,
    }
}
struct MatchKey;
impl ActionAuthorizer for MatchKey {
    fn authorize(&self, r: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        let ok = r.input.get("name").and_then(JV::as_str) == Some(r.target.key.as_str());
        let reason = "authz.generated_key_mismatch".into();
        if ok {
            Ok(())
        } else {
            Err(ActionDenial::Forbidden { reason })
        }
    }
}
fn ns_types(gap: &str, reset: &str) -> Vec<ObjectTypeDef> {
    j(&format!(
        r#"[{{"name":"{NAMED}","properties":[{{"id":"name","type":{{"kind":"text"}}}},{{"id":"company","type":{{"kind":"text"}}}}],"identity":[{{"name":"primary","properties":["name"],"namingSeries":{{"pattern":"SO-{{company}}-{{YYYY}}-{{#####}}","timezone":"America/New_York","scopeFields":["company"],"resetPolicy":"{reset}","gapPolicy":"{gap}"}}}}]}}]"#
    ))
}
fn ns_act(id: &str, ty: &str) -> ActionRoot {
    let mut a = upsert_for(id, ty, json!({"kind": "create_only"}));
    a.effect_program = Some(AEP::UpsertInputObject {
        object_id_field: "name".into(),
        object_kind: ty.into(),
        entity_artifact_id: format!("{ty}.entity"),
        entity_artifact_version: "0.1.0".into(),
        write_mode: UpsertWriteMode::CreateOnly,
    });
    a.input_schema = j(
        r#"{"type":"object","properties":{"name":{"type":"string"},"company":{"type":"string"}},"required":["company"],"additionalProperties":false}"#,
    );
    a.preconditions = vec![jv(core_len_gt_zero("self", "name"))];
    a.commands.clear();
    a
}
fn ncall<'a>(a: &'a ActionRoot, co: &str, ik: &str, ms: u64) -> Req<'a> {
    let mut c = call(a, "", ik);
    c.input = JsonObject::from([("company".into(), JV::from(co))]);
    c.turn.now = LogicalTime::from_millis(ms);
    c
}
fn owned_types() -> Vec<ObjectTypeDef> {
    let mut p = ns_types("gapless_within_commit", "year").remove(0);
    p.identity.clear();
    p.links = j(
        r#"[{"id":"lines","target":"commerce.OwnedSeriesLine","cardinality":{"to":"many","from":"one"},"inverse":"parent"}]"#,
    );
    p.owned_collections = j(
        r#"[{"id":"lines","childType":"commerce.OwnedSeriesLine","rowIdProperty":"row_id","orderingKey":"idx","cascadeOnParentDelete":true,"maxRows":3}]"#,
    );
    let base: ObjectTypeDef = j(
        r#"{"name":"commerce.OwnedSeriesBase","properties":[{"id":"row_id","type":{"kind":"text"}},{"id":"idx","type":{"kind":"integer"}},{"id":"name","type":{"kind":"text"}},{"id":"label","type":{"kind":"text"}}]}"#,
    );
    let line = j(r#"{"name":"commerce.OwnedSeriesLine","extends":"commerce.OwnedSeriesBase"}"#);
    vec![p, base, line]
}
fn owned_act() -> ActionRoot {
    let mut a = ns_act("commerce.named_order.rows", NAMED);
    a.preconditions.clear();
    a.writes = j(
        r#"[{"entityKind":"commerce.NamedOrder","change":"created"},{"entityKind":"commerce.NamedOrder","change":"modified"},{"entityKind":"commerce.NamedOrder","change":"deleted"},{"entityKind":"commerce.OwnedSeriesLine","change":"created"},{"entityKind":"commerce.OwnedSeriesLine","change":"modified"},{"entityKind":"commerce.OwnedSeriesLine","change":"deleted"}]"#,
    );
    a.input_schema = j(
        r#"{"type":"object","properties":{"name":{"type":"string"},"version":{"type":"string"},"values":{"type":["null","boolean","number","string","array","object"]},"rows":{"type":"array","items":{"type":["null","boolean","number","string","array","object"]}}},"required":["name","version","values","rows"],"additionalProperties":false}"#,
    );
    a.effect_program = Some(j(
        r#"{"kind":"mutate_parent_with_rows","objectIdField":"name","objectKind":"commerce.NamedOrder","entityArtifactId":"commerce.NamedOrder.entity","entityArtifactVersion":"0.1.0","parentValuesField":"values","parentVersionField":"version","rowOpsField":"rows","collections":[{"id":"lines","preconditions":[],"derive":{}}]}"#,
    ));
    a
}
fn ocall<'a>(a: &'a ActionRoot, k: &str, ver: &str, v: Value, rs: Value) -> Req<'a> {
    let mut r = call(a, "", k);
    let mut m = json!({"name": "ORDER-1", "version": ver});
    m["values"] = v;
    m["rows"] = rs;
    r.input = rec(m);
    r
}
fn owned_create<'a>(a: &'a ActionRoot, k: &str, rs: Value) -> Req<'a> {
    ocall(a, k, "0", json!({"name": "ORDER-1", "company": "ACME"}), rs)
}
fn sub_req<'a>(a: &'a ActionRoot, k: &str, v: &str, val: Value, rs: Value) -> Req<'a> {
    let mut r = ocall(a, k, v, val, rs);
    r.object_type = Some(OTN("commerce.SpecialOrder".into()));
    r
}
fn oadd(id: &str) -> Value {
    json!({"collection":"lines","op":"add","rowId":id,"expectedVersion":"0","values":{"name":format!("LINE-{id}"),"label":"line"}})
}
fn ref_own(c: &mut Cell, cat: &Cat<'_>, r: &Req<'_>) -> Err {
    let led = c.ledger().to_vec();
    let (p, row) = (fk(NAMED, "ORDER-1"), fk(CHILD, "row-c"));
    let rk = fk(
        ACTION_CALL_TYPE,
        &format!("{}/{}", r.action.action_id, r.idempotency_key),
    );
    let man = owned_rows_manifest_key(&p, "lines").unwrap();
    let wk = led.iter().flat_map(|e| e.written.iter().map(|w| &w.key));
    let ks: BTreeSet<_> = wk.chain([&p, &row, &rk, &man]).collect();
    let ne = LinkKey::new(p.clone(), "lines", row.clone());
    let lk = led.iter().flat_map(|e| e.linked.iter().map(|w| &w.key));
    let es: BTreeSet<_> = lk.chain([&ne]).collect();
    let snap = |c: &Cell| {
        let fs: Vec<_> = ks.iter().map(|k| c.load(k).unwrap()).collect();
        let ls: Vec<_> = es.iter().map(|k| c.load_link(k).unwrap()).collect();
        (fs, ls)
    };
    let bef = snap(c);
    let e = commit_action(c, cat, r, &AllowWithNamingSeries).unwrap_err();
    assert!(snap(c) == bef && c.ledger() == led.as_slice() && c.outbox().is_empty());
    e
}
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum OAct {
    Upsert,
    Approve,
    Invoice,
    Cancel,
}
#[derive(Clone, Copy, Debug)]
enum Acc {
    Allow,
    Forbid,
    Invis,
}
#[derive(Clone, Copy, Debug)]
struct OStep(OAct, usize, u8, bool, bool, Acc);
fn assert_order_trace(steps: &[OStep], with_cmd: bool) {
    use OAct::{Approve, Cancel, Invoice, Upsert};
    let defs = imm_types();
    let cat = TypeCatalog::new(&defs);
    let mut ap = if with_cmd {
        approve_cmd(&core_read("input", &[], "so_number", core_text_ty()))
    } else {
        approve()
    };
    if let Some(norn_ir::JsonValue::Object(ps)) = ap.input_schema.get_mut("properties") {
        ps.insert("note".into(), j(r#"{"type":"string"}"#));
    }
    let up = upsert_for(
        "commerce.sales_order.create",
        ORDER,
        json!({"kind": "upsert"}),
    );
    let inv_a = act("commerce.sales_order.submit_invoice", "invoice");
    let can_a = act("commerce.sales_order.cancel", "cancel");
    let acts = BTreeMap::from([
        (Upsert, up),
        (Approve, ap),
        (Invoice, inv_a),
        (Cancel, can_a),
    ]);
    let forb = DenyAction(ActionDenial::Forbidden {
        reason: "cedar_deny".into(),
    });
    let inv = DenyAction(ActionDenial::Invisible);
    let mut c = new_cell();
    let ks = ["SO-NEW", "SO-1", "SO-SUBMITTED", "SO-OTHER"].map(|id| fk(ORDER, id));
    for (i, s) in [(1, "draft"), (2, "submitted"), (3, "draft")] {
        seed(&mut c, ORDER, &ks[i].key, s);
    }
    let dr = Some("draft");
    let mut st = [(None, 0_u64), (dr, 1), (Some("submitted"), 1), (dr, 1)];
    let (mut done, mut cmds) = (BTreeMap::<_, ACR>::new(), 0_usize);
    for (i, s) in steps.iter().enumerate() {
        let (tgt, (cur, ver)) = (&ks[s.1], st[s.1]);
        let mut req = call(&acts[&s.0], &tgt.key, &format!("slot-{}", s.2));
        let prev = done.get(&(s.0, s.2));
        req.turn.id = format!("st-{i}");
        req.turn.now = LogicalTime::from_millis(if prev.is_some() { 2_000 } else { 1_000 });
        if prev.is_some() {
            (req.action_artifact_id, req.action_version) = ("fixture.action.v2", "0.2.0");
        }
        if s.3 {
            req.actor = "agent:other".into();
        }
        if s.4 {
            req.input.insert("note".into(), "changed".into());
        }
        let auth: &dyn ActionAuthorizer = match s.5 {
            Acc::Allow => &AllowWithNamingSeries,
            Acc::Forbid => &forb,
            Acc::Invis => &inv,
        };
        let lb = c.ledger().len();
        let rid = format!("{}/{}", req.action.action_id, req.idempotency_key);
        let rk = fk(ACTION_CALL_TYPE, &rid);
        let rb = c.load(&rk).unwrap();
        let exp = match (cur, s.5, prev, s.0) {
            (None, _, _, Approve | Invoice | Cancel)
            | (None, _, Some(_), Upsert)
            | (_, Acc::Invis, _, _) => Err("action.target_not_found"),
            (_, Acc::Forbid, _, _) => Err("action.permission_denied"),
            (_, _, Some(r), _)
                if r.object != *tgt || r.actor != req.actor || r.input != req.input =>
            {
                Err("action.idempotency_conflict")
            }
            (_, _, Some(_), _) => Ok(None),
            (None, _, _, Upsert) => Ok(Some("draft")),
            (Some("submitted" | "cancelled"), _, _, Upsert) => {
                Err("lifecycle.validation.immutable_state_write")
            }
            (Some(v), _, _, Upsert) => Ok(Some(v)),
            (Some("draft"), _, _, Approve) => Ok(Some("approved")),
            (Some("approved"), _, _, Invoice) => Ok(Some("invoiced")),
            (Some("draft" | "approved" | "submitted"), _, _, Cancel) => Ok(Some("cancelled")),
            (Some(_), _, _, Approve | Invoice | Cancel) => {
                Err("lifecycle.validation.undeclared_write")
            }
        };
        let res = commit_action(&mut c, &cat, &req, auth);
        match exp {
            Err(code) => {
                let e = res.unwrap_err();
                assert_eq!(
                    (e.code(), c.load(&rk).unwrap(), c.ledger().len()),
                    (code, rb, lb)
                );
                if code == "action.permission_denied" {
                    assert!(e.to_string().contains("cedar_deny"));
                }
            }
            Ok(None) => {
                let want = AO::Replayed {
                    record: prev.unwrap().clone(),
                };
                assert_eq!(res.unwrap(), want);
                assert_eq!((c.load(&rk).unwrap(), c.ledger().len()), (rb, lb));
            }
            Ok(Some(next)) => {
                let (receipt, record, tv) = ok_c(res.unwrap());
                let nv = ver.saturating_add(1);
                st[s.1] = (Some(next), nv);
                assert_eq!(
                    (tv, &record.object, &record.actor),
                    (FV(nv), tgt, &req.actor)
                );
                assert_eq!((&record.input, &record.turn), (&req.input, &req.turn.id));
                let meta = (record.action_artifact_id(), record.action_version());
                assert_eq!(meta, (Some("fixture.action"), Some("0.1.0")));
                let e = c.ledger().last().unwrap();
                let got = (
                    e.seq,
                    c.ledger().len(),
                    e.written.len(),
                    e.linked.is_empty(),
                );
                assert_eq!(got, (receipt.seq, lb.saturating_add(1), 2, true));
                if matches!((s.0, with_cmd), (Approve, true)) {
                    assert!(matches!(
                        e.events.as_slice(),
                        [FE::Transitioned { .. }, FE::Modified { .. }, FE::CommandEnqueued { generation: 0, action_call, .. }] if action_call == &rid
                    ));
                    cmds = cmds.saturating_add(1);
                    let cm = c.outbox().last().unwrap();
                    assert_eq!(cm.id.0, format!("{}/command/0", req.turn.id));
                    let p = &cm.payload;
                    assert_eq!(p.get("type"), Some(&JV::from("norn.connector.command/v1")));
                    assert_eq!(p.get("name"), Some(&JV::from(tgt.key.as_str())));
                    assert_eq!(p.get("actionCall"), Some(&JV::from(rid.as_str())));
                    assert!(!p.contains_key("expectedModified") && !p.contains_key("childMerges"));
                }
                if s.0 != Upsert {
                    assert_eq!(
                        (record.from.as_str(), record.to.as_str()),
                        (cur.unwrap(), next)
                    );
                }
                done.insert((s.0, s.2), record);
            }
        }
        assert!(c.outbox().len() == cmds && c.timers().is_empty());
        for (k, (sv, v)) in ks.iter().zip(st) {
            let a = c.load(k).unwrap();
            let want = sv.map(|x| rec(json!({"so_number": k.key, "status": x})));
            assert_eq!((a.version, a.values), (FV(v), want));
        }
    }
}
#[test]
fn action_history_preflight_limits_and_boundary_refusals() {
    use OAct::{Approve, Cancel, Invoice, Upsert};
    hegel::Hegel::new(|tc| {
        let n = tc.draw(gs::integers::<usize>().min_value(1).max_value(20));
        let mut steps = Vec::with_capacity(n);
        for _ in 0..n {
            let act = tc.draw(gs::sampled_from(vec![Upsert, Approve, Invoice, Cancel]));
            let acc = tc.draw(gs::sampled_from(vec![Acc::Allow, Acc::Forbid, Acc::Invis]));
            let ord = tc.draw(gs::integers::<usize>().max_value(3));
            let slot = tc.draw(gs::integers::<u8>().max_value(3));
            let ch_actor = tc.draw(gs::booleans());
            let ch_in = act == Approve && tc.draw(gs::booleans());
            steps.push(OStep(act, ord, slot, ch_actor, ch_in, acc));
        }
        assert_order_trace(&steps, tc.draw(gs::booleans()));
    })
    .run();
}
#[test]
fn naming_series_inheritance_collisions_races_history_seeds_privacy_and_parallel() {
    let check_ser = |calls: &[(&str, u8, bool)], emit_cmd: bool| {
        let (mut c, ts) = (new_cell(), ns_types("gapless_within_commit", "year"));
        let (cat, mut a) = (
            TypeCatalog::new(&ts),
            ns_act("commerce.named_order.create", NAMED),
        );
        if emit_cmd {
            let name_prog = core_read("input", &[], "name", core_text_ty());
            a.commands = jv(json!([{
                "connector": "erpnext",
                "operation": "update",
                "doctype": "Named Order",
                "name": name_prog,
                "fields": {"source_reference": name_prog}
            }]));
        }
        let (mut cnts, mut alloc) = (BTreeMap::<_, u64>::new(), BTreeMap::new());
        for &(co, sl, ny) in calls {
            let (yr, now) = if ny { ("2026", T26) } else { ("2025", T25) };
            let rep = alloc.contains_key(&(co, sl));
            let (p, n) = *alloc.entry((co, sl)).or_insert_with(|| {
                let v = cnts.entry((co, yr)).or_default();
                *v += 1;
                (yr, *v)
            });
            let req = ncall(&a, co, &format!("{co}-{sl}"), now);
            let out = commit_action(&mut c, &cat, &req, &MatchKey).unwrap();
            let tgt = format!("SO-{co}-{p}-{n:05}");
            let got = (
                matches!(out, AO::Replayed { .. }),
                okey(out),
                c.ledger().len(),
            );
            assert_eq!(got, (rep, tgt.clone(), alloc.len()));
            if !rep && emit_cmd {
                assert_eq!(c.outbox().last().unwrap().payload["name"], JV::from(tgt));
            }
        }
    };
    hegel::Hegel::new(|tc| {
        let n = tc.draw(gs::integers::<usize>().min_value(1).max_value(14));
        let mut cs = Vec::with_capacity(n);
        for _ in 0..n {
            let co = tc.draw(gs::sampled_from(vec!["ACME", "OTHER"]));
            let sl = tc.draw(gs::integers::<u8>().min_value(1).max_value(4));
            cs.push((co, sl, tc.draw(gs::booleans())));
        }
        check_ser(&cs, tc.draw(gs::booleans()));
    })
    .run();
}
#[test]
fn owned_rows_quantity_fuel_series_manifests_subtypes_and_protected_fields() {
    let (defs, mut qact) = (owned_types(), owned_act());
    let cat = TypeCatalog::new(&defs);
    let mut qsch = serde_json::to_value(&qact.input_schema).unwrap();
    qsch["properties"]["versions"] = j(
        r#"{"type":"array","items":{"type":"object","properties":{"account":{"type":"string"},"unit":{"type":"string"},"layer":{"type":"string"},"version":{"type":"integer"}},"required":["account","unit","layer","version"],"additionalProperties":false}}"#,
    );
    qsch["properties"]["reservation"] = json!({"type": "string"});
    qsch["properties"]["posting"] = json!({"type": "string"});
    qact.input_schema = jv(qsch);
    qact.quantity_effect = Some(j(
        r#"{"ledgerId":"stock","balanceVersionsField":"versions","operation":{"kind":"post_reservation","reservationIdField":"reservation","postingIdField":"posting"}}"#,
    ));
    let mut qreq = owned_create(&qact, "uq", json!([oadd("row-c")]));
    qreq.input.extend(j::<JsonObject>(
        r#"{"versions":[],"reservation":"hold","posting":"posted"}"#,
    ));
    let qe = ref_own(&mut new_cell().with_types(defs.clone()), &cat, &qreq);
    assert!(matches!(
        qe,
        AR::Decision(DR::InvalidOutput { reason }) if reason == "observation authorization did not match its prepared commit"
    ));
    #[rustfmt::skip]
    let (flim, guard, deriv, gc, dc) = {
        let flim = ResourceLimitProfile::norn_limits_v1().turn.fuel_units;
        let items: Vec<u32> = vec![0; 150];
        let st = json!({"kind":"int","lo":0,"hi":1_000_000});
        let lt = json!({"kind":"text","maxBytes":16});
        let base = vec![json!({"id":0,"ty":{"kind":"int","lo":1,"hi":1},"op":{"kind":"const","value":{"kind":"int","value":1}}}), json!({"id":1,"ty":{"kind":"list","elem":{"kind":"int","lo":1,"hi":1},"maxLen":150},"op":{"kind":"list","items":items}}), json!({"id":2,"ty":{"kind":"int","lo":0,"hi":0},"op":{"kind":"const","value":{"kind":"int","value":0}}}), json!({"id":3,"ty":{"kind":"int","lo":2,"hi":2},"op":{"kind":"const","value":{"kind":"int","value":2}}}), json!({"id":4,"ty":st,"op":{"kind":"fold","list":1,"init":2,"acc":5,"elem":6,"step":{"lets":[{"id":7,"ty":st,"op":{"kind":"fold","list":1,"init":5,"acc":8,"elem":9,"step":{"lets":[{"id":10,"ty":{"kind":"int","lo":0,"hi":10},"op":{"kind":"bin","fun":"mul","lhs":9,"rhs":3}},{"id":11,"ty":st,"op":{"kind":"bin","fun":"add","lhs":8,"rhs":10}}],"result":11}}}],"result":7}}}), json!({"id":12,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":4,"rhs":2}})];
        let guard = core_prog(base.clone(), 12);
        let mut dl = base;
        dl.push(json!({"id":13,"ty":lt,"op":{"kind":"if","cond":12,"then":{"lets":[{"id":14,"ty":lt,"op":{"kind":"const","value":{"kind":"text","value":"derived"}}}],"result":14},"otherwise":{"lets":[{"id":15,"ty":lt,"op":{"kind":"const","value":{"kind":"text","value":""}}}],"result":15}}}));
        let deriv = core_prog(dl, 13);
        let cost = |p: &Value| { let c = norn_core::admit_core(jv(p.clone()), &norn_core::CoreEnv { aliases: BTreeMap::new(), budget: flim }).unwrap(); norn_core::eval(&c, &norn_core::ValidatedInputs::new(&c, Vec::new(), BTreeMap::new()).unwrap()).unwrap().fuel_used };
        let (gc, dc) = (cost(&guard), cost(&deriv));
        (flim, guard, deriv, gc, dc)
    };
    let mut fdefs = owned_types();
    fdefs[0].owned_collections[0].max_rows.0 = 100;
    let fcat = TypeCatalog::new(&fdefs);
    let flims = EnvelopeLimits {
        max_events: 256,
        ..EnvelopeLimits::V1
    };
    norn_testkit::finite::check_property(
        [(true, false), (false, true), (true, true)],
        |(dr, gr)| {
            let mut a = owned_act();
            let AEP::MutateParentWithRows { collections, .. } = a.effect_program.as_mut().unwrap()
            else {
                panic!()
            };
            if dr {
                collections[0].derive = jv(json!({"label": deriv}));
            }
            if gr {
                collections[0].preconditions = jv(json!([guard]));
            }
            a.preconditions = jv(json!([guard]));
            let d = u64::from(dr) * dc + u64::from(gr) * gc;
            let within = usize::try_from((flim - gc) / d).unwrap();
            for cnt in [within, within + 1] {
                let mut c = new_cell().with_types(fdefs.clone());
                let rows: Vec<_> = (0..cnt)
                    .map(|i| {
                        let mut r = oadd(&format!("row-{i}"));
                        if dr {
                            r["values"].as_object_mut().unwrap().remove("label");
                        }
                        r
                    })
                    .collect();
                let req = owned_create(&a, "rf", json!(rows));
                let res =
                    commit_action_with_limits(&mut c, &fcat, &req, &AllowWithNamingSeries, &flims);
                if cnt == within {
                    assert!(res.is_ok() && c.ledger().len() == 1);
                } else {
                    let err = res.unwrap_err();
                    assert!(matches!(err, AR::ExpressionBudgetExceeded { limit } if limit == flim));
                    assert!(c.ledger().is_empty());
                }
            }
        },
    );
    let act = owned_act();
    let (mut sub_defs, sub) = (owned_types(), "commerce.SpecialOrder");
    sub_defs.push(j(r#"{"name":"commerce.SpecialOrder","extends":"commerce.NamedOrder","links":[{"id":"extras","target":"commerce.OwnedSeriesLine","cardinality":{"to":"many","from":"one"}}],"ownedCollections":[{"id":"extras","childType":"commerce.OwnedSeriesLine","rowIdProperty":"row_id","orderingKey":"idx","maxRows":3,"cascadeOnParentDelete":true}]}"#));
    let (sub_cat, mut sub_act) = (TypeCatalog::new(&sub_defs), act.clone());
    if let Some(AEP::MutateParentWithRows {
        object_kind,
        collections,
        ..
    }) = &mut sub_act.effect_program
    {
        *object_kind = sub.into();
        collections.push(j(r#"{"id":"extras"}"#));
    }
    let mut sub_c = new_cell().with_types(sub_defs.clone());
    let ex_add: Value = j(
        r#"{"collection":"extras","op":"add","rowId":"extra-a","expectedVersion":"0","values":{"name":"EXTRA","label":"u"}}"#,
    );
    let ss_val = json!({"name": "ORDER-1", "company": "ACME"});
    ca(
        &mut sub_c,
        &sub_cat,
        &sub_req(&sub_act, "ss", "0", ss_val, json!([oadd("row-a"), ex_add])),
    );
    let (sp, sck) = (fk(sub, "ORDER-1"), fk(CHILD, "extra-a"));
    let (sm, slk) = (
        owned_rows_manifest_key(&sp, "extras").unwrap(),
        LinkKey::new(sp, "extras", sck.clone()),
    );
    let snap_ex = |c: &Cell| {
        (
            c.load(&sm).unwrap(),
            c.load(&sck).unwrap(),
            c.load_link(&slk).unwrap(),
        )
    };
    let pres = snap_ex(&sub_c);
    let up_row = j(
        r#"[{"collection":"lines","op":"update","rowId":"row-a","expectedVersion":"1","values":{"label":"e"}}]"#,
    );
    for (k, v, val, rs) in [
        ("bp", "1", json!({"company": "OTHER"}), json!([])),
        ("br", "2", json!({}), up_row),
    ] {
        ca(&mut sub_c, &sub_cat, &sub_req(&act, k, v, val, rs));
        assert_eq!(snap_ex(&sub_c), pres);
    }
    let rm_ex =
        j(r#"[{"collection":"extras","op":"remove","rowId":"extra-a","expectedVersion":"1"}]"#);
    let ur = sub_req(&act, "ur", "3", json!({}), rm_ex);
    assert!(matches!(
        ref_own(&mut sub_c, &sub_cat, &ur),
        AR::InvalidInput { .. }
    ));
    let mut del_a = act.clone();
    let mut dsch = serde_json::to_value(&del_a.input_schema).unwrap();
    dsch["properties"]["delete"] = json!({"type": "boolean"});
    del_a.input_schema = jv(dsch);
    if let Some(AEP::MutateParentWithRows {
        parent_delete_field,
        ..
    }) = &mut del_a.effect_program
    {
        *parent_delete_field = Some("delete".into());
    }
    let mut dr = sub_req(&del_a, "ud", "3", json!({}), json!([]));
    dr.input.insert("delete".into(), JV::Bool(true));
    assert!(matches!(
        ref_own(&mut sub_c, &sub_cat, &dr),
        AR::UnsupportedEffect { .. }
    ));
    let mut inc = sub_act.clone();
    if let Some(AEP::MutateParentWithRows { collections, .. }) = &mut inc.effect_program {
        collections.pop();
    }
    let ir = sub_req(&inc, "mc", "3", json!({}), json!([]));
    assert!(matches!(
        ref_own(&mut sub_c, &sub_cat, &ir),
        AR::UnsupportedEffect { .. }
    ));
    for (pf, sup) in [
        ("system_value", false),
        ("system_value", true),
        ("row_id", false),
        ("idx", false),
    ] {
        let mut pdefs = owned_types();
        if pf == "system_value" {
            pdefs[1].properties.push(j(r#"{"id":"system_value","type":{"kind":"text"},"protected":true,"default":"initial"}"#));
        } else {
            pdefs[1]
                .properties
                .iter_mut()
                .find(|p| p.id.as_str() == pf)
                .unwrap()
                .protected = true;
        }
        let mut pc = new_cell().with_types(pdefs.clone());
        let mut row = oadd("row-a");
        if sup {
            row["values"]["system_value"] = json!("caller");
        }
        let req = owned_create(&act, "p", json!([row]));
        let r = commit_action(
            &mut pc,
            &TypeCatalog::new(&pdefs),
            &req,
            &AllowWithNamingSeries,
        );
        if pf == "system_value" && !sup {
            assert_eq!(
                fact_value(&pc, &fk(CHILD, "row-a"), "system_value"),
                Some("initial".into())
            );
        } else {
            let e = r.unwrap_err();
            if pf != "system_value" {
                assert_eq!(e.code(), "action.unsupported_effect");
            }
            assert!(pc.ledger().is_empty());
        }
    }
}
#[test]
fn synchronous_rules_links_receipts_agreement_trace_intent_and_tombstones() {
    let mut rpay = serde_json::to_value(approve()).unwrap();
    rpay["inputSchema"]["properties"]["receipt"] = json!({"type": "string"});
    rpay["inputSchema"]["required"]
        .as_array_mut()
        .unwrap()
        .push(json!("receipt"));
    let da = format!("sha256:{}", "a".repeat(64));
    rpay["effectProgram"]["acceptReceipt"] = json!({"referenceField":"receipt","manifestDigest":da,"digestProperty":"so_number","resultBindings":{"customer":"customer"}});
    let (ract, defs) = (jv::<ActionRoot>(rpay), order_types());
    let cat = TypeCatalog::new(&defs);
    let rref = receipt_binding::ReceiptReference::parse(&JV::from(da)).unwrap();
    let rman = norn_ir::function::Digest(format!("sha256:{}", "b".repeat(64)));
    hegel::Hegel::new(|tc| {
        let (mut c, _) = draft_order("SO-1");
        assert!(c.resolve_accepted_receipt(&rref, &rman).unwrap().is_none());
        let mut req = call(&ract, "SO-1", "re");
        let rv = tc.draw(gs::sampled_from(vec!["", "bad", "sha256:aaa"]));
        req.input.insert("receipt".into(), rv.into());
        let e1 = commit_action(&mut c, &cat, &req, &AllowWithNamingSeries).unwrap_err();
        assert!(matches!(
            e1.code(),
            "action.receipt_effect_unsupported" | "action.receipt_reference_invalid"
        ));
        req.input
            .insert("receipt".into(), JV::Object(JsonObject::new()));
        let e2 = commit_action(&mut c, &cat, &req, &AllowWithNamingSeries).unwrap_err();
        assert!(matches!(
            e2.code(),
            "action.invalid_input" | "action.receipt_body_forbidden"
        ));
        assert_eq!(c.ledger().len(), 1);
    })
    .run();
    let afix: Value = j(include_str!("fixtures/conservation-replay.json"));
    let (aact, ats): (ActionRoot, Vec<ObjectTypeDef>) = (
        jv(afix["action"].clone()),
        vec![jv(afix["account"].clone())],
    );
    let acct = ats[0].name.as_str();
    let q = |n| Rational::new(n, 1).unwrap();
    let coords = ["from", "to"].map(|id| cons::Coordinate {
        id: id.into(),
        scope: BTreeMap::from([("book".into(), "demo".into())]),
        unit: UnitRef {
            system: UnitSystem::Ucum,
            code: "1".into(),
        },
        weight: q(1),
        cell: Some(cons::Cell {
            object_type: acct.into(),
            root: acct.into(),
            member: "balance".into(),
            key: CellKey::Fixed(id.into()),
        }),
    });
    let mk_w = |d| CandidateWriter {
        writer: cons::Writer {
            id: aact.action_id.clone(),
            delta: d,
            assigns: vec!["from".into(), "to".into()],
            source: cons::WriterSource::Action(cons::BoundAction::of(&aact)),
        },
        parameters: vec!["amount".into()],
    };
    let run_ag = |mo: i64, ro: i64, ek: EvidenceKind| {
        let mut r = afix["rule"].clone();
        let row = &mut r["graph"]["nodes"][1]["content"]["rules"][0];
        row["out_commands"] = core_empty_list();
        row["out_timers"] = core_empty_list();
        if ro != 0 {
            row["out_facts"]["body"]["lets"][7]["op"]["value"]["value"] = json!(ro);
        }
        let sref = aact.synchronous_rule.clone().unwrap();
        let rs = [load_sync_rule(
            sref,
            &jv(r),
            norn_expr::CHECKER_PROFILE,
            "lr",
        )];
        let c = TypeCatalog::new(&ats).with_action_rules(&rs);
        let ws = [mk_w(Delta::Affine(vec![
            vec![q(-1), q(0)],
            vec![q(1), q(mo)],
        ]))];
        let cases = [4, 10, 0, 11].map(|amt| {
            let mut cl = new_cell().with_types(ats.clone());
            let ws = [("from", 10), ("to", 5)].map(|(k, b)| {
                put_fact(
                    fk(acct, k),
                    FV::ABSENT,
                    rec(json!({"balance": b, "status": "ready"})),
                )
            });
            cl.commit(commit_writes(ws.to_vec())).unwrap();
            let mut req = call(&aact, "from", "tr");
            req.input = rec(json!({"from": "from", "to": "to", "amount": amt}));
            (cl, req)
        });
        let law = CheckedLaw::check(&coords, &ws, &cons::InstalledActions::none(), &[]);
        let rep = law.replay(&c, &AllowAll, cases);
        assert_eq!((rep.evidence_kind, rep.replay_outcomes.len()), (ek, 4));
        let want_ag = if mo != ro {
            Agreement::Misread
        } else {
            Agreement::Matches
        };
        for (o, amt) in rep.replay_outcomes.iter().zip([4_i64, 10, 0, 11]) {
            if let Actual::Committed { change: Ok(ch), .. } = &o.actual {
                assert_eq!((ch.conserved(), o.agreement), (ro == 0, want_ag));
            } else {
                assert!(amt == 0 || amt == 11);
            }
        }
        rep.checker_verdict
    };
    assert_eq!(
        (
            run_ag(0, 0, EvidenceKind::CheckedProof),
            run_ag(0, -1, EvidenceKind::Unknown)
        ),
        (Ok(()), Ok(()))
    );
    assert!(matches!(
        run_ag(-1, -1, EvidenceKind::Refuted),
        Err(Failure::Unbalanced { column: 1, residual, .. }) if residual == q(-1)
    ));
    let (ws, ext) = ([mk_w(Delta::Unknown("nl".into()))], ["ext".into()]);
    let ulaw = CheckedLaw::check(&coords, &ws, &cons::InstalledActions::none(), &ext);
    assert_eq!(
        ulaw.replay::<Cell>(&TypeCatalog::new(&ats), &AllowAll, [])
            .evidence_kind,
        EvidenceKind::Unknown
    );
    let (mut ic, _) = draft_order("SO-1");
    let iact = approve_cmd(&core_read("input", &[], "so_number", core_text_ty()));
    let mut gr = call(&iact, "SO-1", "a1");
    grant(&ic, &cat, &mut gr, &AllowWithNamingSeries);
    gr.turn.id = "other".into();
    assert_refused(&mut ic, &cat, &gr, CHANGED);
    let (mut uc, _) = draft_order("SO-1");
    let row_ty =
        json!({"kind": "record", "members": {"item_code": core_text_ty(), "qty": core_int_ty()}});
    let guarded = approve_guarded(
        &core_read("input", &[], "modified", core_text_ty()),
        &core_read("input", &[], "owner", core_text_ty()),
        &core_read(
            "input",
            &[],
            "rows",
            json!({"kind": "list", "elem": row_ty, "maxLen": 64}),
        ),
    );
    let mut comp = gcall(&guarded, "ao");
    comp.input.insert("owner".into(), "caf\u{e9}".into());
    grant(&uc, &cat, &mut comp, &AllowWithNamingSeries);
    comp.input.insert("owner".into(), "cafe\u{301}".into());
    assert_refused(&mut uc, &cat, &comp, CHANGED);
    let old = comp.approved_intent.take();
    grant(&uc, &cat, &mut comp, &AllowWithNamingSeries);
    assert_ne!(old, comp.approved_intent);
    let (nts, mut nc) = (ns_types("gapless_within_commit", "year"), new_cell());
    let na = ns_act("commerce.named_order.create", NAMED);
    let ncat = TypeCatalog::new(&nts);
    let (mut f1, f2) = (ncall(&na, "ACME", "c1", T25), ncall(&na, "ACME", "c2", T25));
    grant(&nc, &ncat, &mut f1, &AllowAction);
    commit_action(&mut nc, &ncat, &f2, &AllowAction).unwrap();
    bad(&mut nc, &ncat, &f1, &AllowAction, CHANGED);
    let del_all = |c: &mut Cell, ks: &[FK]| {
        let ws = ks
            .iter()
            .map(|k| delete_fact(k.clone(), c.load(k).unwrap().version))
            .collect();
        c.commit(commit_writes(ws)).unwrap();
    };
    let mut tc = new_cell();
    let ua = upsert_for(
        "commerce.sales_order.create",
        ORDER,
        json!({"kind": "upsert"}),
    );
    let treq = call(&ua, "SO-T", "kt");
    ca(&mut tc, &cat, &treq);
    del_all(
        &mut tc,
        &[
            fk(ORDER, "SO-T"),
            fk(ACTION_CALL_TYPE, "commerce.sales_order.create/kt"),
        ],
    );
    assert_refused(&mut tc, &cat, &treq, "action.target_not_found");
    let (odefs, oa) = (owned_types(), owned_act());
    let (ocat, mut oc) = (
        TypeCatalog::new(&odefs),
        new_cell().with_types(odefs.clone()),
    );
    let ork = fk(ACTION_CALL_TYPE, &format!("{}/kot", oa.action_id));
    oc.commit(create_commit(ork.clone(), JsonObject::new()))
        .unwrap();
    del_all(&mut oc, &[ork]);
    let oreq = owned_create(&oa, "kot", json!([oadd("R1")]));
    assert_refused(&mut oc, &ocat, &oreq, "action.target_not_found");
}
fn load_sync_rule(
    rref: norn_ir::ActionRuleRef,
    root: &norn_ir::RuleRoot,
    pid: &str,
    eh: &str,
) -> SynchronousRule {
    let db = DecisionBinding {
        profile_id: pid.into(),
        environment_hash: eh.into(),
    };
    SynchronousRule::admit(rref, root, &BTreeMap::new(), db).unwrap()
}
#[test]
fn synchronous_writer_projects_declared_slice_across_extensions() {
    let fx: Value = j(include_str!("fixtures/writer-slice-extensions.json"));
    let action: ActionRoot = jv(fx["action"].clone());
    let pin = action.synchronous_rule.clone().unwrap();
    let art: norn_ir::ArtifactEnvelope = jv(fx["extension"].clone());
    let (order, score) = (fk("test.Order", "o1"), fk("test.Score", "o1"));
    norn_testkit::finite::check_property(fx["cases"].as_object().unwrap(), |(name, case)| {
        let model = case["model"].as_str().unwrap();
        let mut types: Vec<ObjectTypeDef> = jv(fx["types"].clone());
        types.push(jv(fx["scoreTypes"][model].clone()));
        let inst = (model != "base").then(|| art.clone());
        #[rustfmt::skip]
        let r = {
            let (t, mut root) = (core_text_ty(), fx["rule"].clone());
            root["inputSchema"]["properties"]["slice"] = fx["slices"][case["schema"].as_str().unwrap()].clone();
            let ft = json!({"kind":"record","members":{"key":t,"lifecycle":t,"objectType":t,"op":t,"transition":t}});
            let lt = json!({"kind":"list","elem":ft,"maxLen":1});
            let tr = |b: u32| vec![json!({"id":b,"ty":t,"op":{"kind":"read","path":{"alias":"event","hops":["input"],"property":"id"}}}), json!({"id":b+1,"ty":t,"op":{"kind":"const","value":{"kind":"text","value":"transition"}}}), json!({"id":b+2,"ty":t,"op":{"kind":"const","value":{"kind":"text","value":"test.Order"}}}), json!({"id":b+3,"ty":t,"op":{"kind":"const","value":{"kind":"text","value":"status"}}}), json!({"id":b+4,"ty":t,"op":{"kind":"const","value":{"kind":"text","value":"fulfil"}}}), json!({"id":b+5,"ty":ft,"op":{"kind":"record","fields":{"key":b,"lifecycle":b+3,"objectType":b+2,"op":b+1,"transition":b+4}}}), json!({"id":b+6,"ty":lt,"op":{"kind":"list","items":[b+5]}})];
            let row = &mut root["graph"]["nodes"][1]["content"]["rules"][0];
            (row["cm"], row["t"]) = (core_empty_list(), core_empty_list());
            row["f"] = if case["writer"].as_str() == Some("extension") { core_prog(vec![json!({"id":0,"ty":t,"op":{"kind":"read","path":{"alias":"slice","hops":["score"],"property":"tenant__grade"}}}), json!({"id":1,"ty":t,"op":{"kind":"const","value":{"kind":"text","value":"A-17"}}}), json!({"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}), json!({"id":3,"ty":lt,"op":{"kind":"if","cond":2,"then":{"lets":tr(4),"result":10},"otherwise":{"lets":[{"id":11,"ty":lt,"op":{"kind":"list","items":[]}}],"result":11}}})], 3) } else { core_prog(tr(0), 6) };
            let orig = ActionSliceExtensions::from_artifacts(inst.as_slice()).unwrap();
            load_sync_rule(pin.clone(), &jv(root), norn_expr::CHECKER_PROFILE, "test").with_slice_extensions(orig)
        };
        let rules = [r];
        let mut cell = new_cell().with_types(types.clone());
        for (k, v) in [(&order, &fx["initial"]), (&score, &case["record"])] {
            cell.commit(create_commit(k.clone(), rec(v.clone())))
                .unwrap();
        }
        if inst.is_some() {
            assert_eq!(fact_value(&cell, &score, "tenant__note"), Some(JV::Null));
        }
        let cat = TypeCatalog::new(&types)
            .with_action_rules(&rules)
            .with_transition_guards(&[]);
        let mut req = call(&action, "o1", "k1");
        req.input = rec(case["input"].clone());
        let res = commit_action(&mut cell, &cat, &req, &AllowAll);
        assert_eq!(
            res.as_ref().err().map(AR::code),
            case["refusal"].as_str(),
            "{name}: {res:?}"
        );
        assert_eq!(
            fact_values(&cell, &order),
            rec(case["result"].clone()),
            "{name}"
        );
    });
}

#[test]
fn approval_requires_independent_people_and_current_intent() {
    let valid = [Some("person:alice"), Some("person:bob")];
    let ids = valid.into_iter().chain([
        None,
        Some(""),
        Some(" person:alice"),
        Some("person:e\u{301}"),
        Some("person:\u{202e}x"),
    ]);
    norn_testkit::finite::check_property(ids.clone(), |a| {
        for b in ids.clone() {
            assert_eq!(validate_accountable_person(a).is_some(), valid.contains(&a));
            assert_eq!(retained_person_matches(a, b), a.is_none() || a == b);
            assert_eq!(
                independent_accountable_people(a, b),
                valid.contains(&a) && valid.contains(&b) && a != b
            );
        }
    });
    let defs = order_types();
    let cat = TypeCatalog::new(&defs);
    let action = approve_cmd(&core_read("input", &[], "so_number", core_text_ty()));
    for revisions in 0..=4 {
        let mut req = call(&action, "SO-1", "a1");
        let (mut cell, key) = draft_order("SO-1");
        grant(&cell, &cat, &mut req, &AllowWithNamingSeries);
        assert_eq!(cell.ledger().len(), 1);
        for version in 1..=revisions {
            let row = fact_values(&cell, &key);
            cell.commit(put_commit(key.clone(), FV(version), row))
                .unwrap();
            let before = cell.ledger().len();
            assert!(matches!(
                commit_action(&mut cell, &cat, &req, &AllowWithNamingSeries),
                Err(AR::ApprovedIntentChanged)
            ));
            assert_eq!(cell.ledger().len(), before);
            let old = req.approved_intent.take();
            grant(&cell, &cat, &mut req, &AllowWithNamingSeries);
            assert_ne!(old, req.approved_intent);
        }
        assert!(matches!(ca(&mut cell, &cat, &req), AO::Committed { .. }));
    }
}
