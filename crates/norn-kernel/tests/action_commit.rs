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
use crate::support::*;
use norn_ir::{ActionEffectProgram as AEP, ActionRoot, ObjectTypeDef, UpsertWriteMode};
use norn_kernel::cell_host::{JsonObject, JsonValue as JV};
use norn_kernel::{
    ActionCallRecord as ACR, ActionOutcome as AO, ActionRefusal as AR, FactEvent as FE,
    FactKey as FK, FactVersion as FV, *,
};
use norn_testkit::hegel::{self, generators as gs};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::convert::Infallible;
const ORDER: &str = "commerce.SalesOrder";
const NAMED: &str = "commerce.NamedOrder";
#[cfg(kernel_trace)]
#[path = "../../../verification/kernel-v2/drivers/approval.rs"]
mod approval_trace;
const T25: u64 = 1_767_225_600_000;
const T26: u64 = 1_767_243_600_000;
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
fn approve_cmd(name: &Value) -> ActionRoot {
    let mut a = approve();
    a.commands = jv(
        json!([{"connector":"erpnext","operation":"submit","doctype":"Sales Order","name":name,"fields":{}}]),
    );
    a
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
