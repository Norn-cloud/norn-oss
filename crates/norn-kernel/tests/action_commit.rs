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
    ActionEffectProgram as AEP, ActionRoot, KeyName, NamingCounterSeed, ObjectTypeDef,
    ObjectTypeName as OTN, PropertyId, UnitRef, UnitSystem, UpsertWriteMode, ZenExpression,
};

use norn_kernel::agreement_replay::{Actual, Agreement, CandidateWriter, CheckedLaw, EvidenceKind};
use norn_kernel::cell_host::{JsonObject, JsonValue as JV};
use norn_kernel::naming_series::{
    NAMING_SERIES_COUNTER_TYPE, install_naming_counter_seeds as seed_ns,
};
use norn_kernel::{
    ActionCallRecord as ACR, ActionOutcome as AO, ActionRefusal as AR, DecisionRefusal as DR,
    EnvelopeKind as EK, FactEvent as FE, FactKey as FK, FactVersion as FV, *,
};
use norn_testkit::hegel::{self, generators as gs};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::path::Path;

const ORDER: &str = "commerce.SalesOrder";

const NAMED: &str = "commerce.NamedOrder";
const CHILD: &str = "commerce.OwnedSeriesLine";

const T25: u64 = 1_767_225_600_000;
const T26: u64 = 1_767_243_600_000;

fn fix(p: &str) -> Value {
    let f = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(p);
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
    let mut d = order_types().remove(0);
    let mut v = serde_json::to_value(&d).unwrap();
    v["properties"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|p| p["id"] == "status")
        .unwrap()["type"]["values"]
        .as_array_mut()
        .unwrap()
        .push(json!({"value": "submitted"}));
    d = jv(v);
    d.lifecycles[0].immutable = vec!["submitted".into(), "cancelled".into()];
    let c = d.lifecycles[0]
        .transitions
        .iter_mut()
        .find(|t| t.id.as_str() == "cancel")
        .unwrap();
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
fn approve_cmd(name: &str) -> ActionRoot {
    let mut a = approve();
    a.commands = j(&format!(
        r#"[{{"connector":"erpnext","operation":"submit","doctype":"Sales Order","name":"{name}","fields":{{}}}}]"#
    ));
    a
}
fn approve_guarded(m: &str, o: &str, rs: &str) -> ActionRoot {
    let mut p = base_act();
    p["actionId"] = json!("commerce.sales_order.approve");
    p["effectProgram"]["transition"] = json!("approve");
    p["inputSchema"] = j(
        r#"{"type":"object","properties":{"so_number":{"type":"string"},"modified":{"type":"string"},"owner":{"type":"string"},"rows":{"type":"array","items":{"type":"object","properties":{"item_code":{"type":"string"},"qty":{"type":"integer"}},"required":["item_code","qty"],"additionalProperties":false}}},"required":["so_number","modified","owner","rows"],"additionalProperties":false}"#,
    );
    p["commands"] = json!([{"connector":"erpnext","operation":"update","doctype":"Sales Order","name":"input.so_number","expectedModified":m,"fields":{"description":"input.owner"},"childMerges":[{"field":"items","ownershipField":"custom_norn_owner","ownershipValue":o,"rowKeyField":"item_code","rows":rs}]}]);
    jv(p)
}
fn upsert_for(id: &str, kind: &str, mode: Value) -> ActionRoot {
    let mut p = base_act();
    p["actionId"] = json!(id);
    p["effectProgram"] = json!({"kind":"upsert_input_object","objectIdField":"so_number","objectKind":kind,"entityArtifactId":"commerce.SalesOrder.entity","entityArtifactVersion":"0.1.0"});
    p["effectProgram"]["writeMode"] = mode;
    jv(p)
}
fn call<'a>(action: &'a ActionRoot, so: &str, key: &str) -> ActionCall<'a> {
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
fn gcall<'a>(a: &'a ActionRoot, k: &str) -> ActionCall<'a> {
    let mut c = call(a, "SO-1", k);
    c.input = j(
        r#"{"so_number":"SO-1","modified":"2026-10-09 13:00:00","owner":"norn:rule/hold","rows":[{"item_code":"ITEM-1","qty":3},{"item_code":"ITEM-2","qty":5}]}"#,
    );
    c
}
fn seed(c: &mut Cell, ty: &str, so: &str, st: &str) -> FK {
    let k = fk(ty, so);
    c.commit(create_commit(
        k.clone(),
        rec(json!({"so_number": so, "status": st})),
    ))
    .unwrap();
    k
}
fn draft_order(key: &str) -> (Cell, FK) {
    let mut cell = new_cell();
    let order = seed(&mut cell, ORDER, key, "draft");
    (cell, order)
}
#[track_caller]
fn ca(c: &mut Cell, cat: &TypeCatalog<'_>, r: &ActionCall<'_>) -> AO {
    commit_action(c, cat, r, &AllowWithNamingSeries).unwrap()
}
#[track_caller]
fn bad(
    c: &mut Cell,
    cat: &TypeCatalog<'_>,
    r: &ActionCall<'_>,
    a: &dyn ActionAuthorizer,
    code: &str,
) -> AR<Infallible> {
    let l = c.ledger().len();
    let e = commit_action(c, cat, r, a).unwrap_err();
    assert_eq!((e.code(), c.ledger().len()), (code, l), "{e}");
    assert!(!e.to_string().is_empty());
    e
}
#[track_caller]
fn assert_refused(
    c: &mut Cell,
    cat: &TypeCatalog<'_>,
    req: &ActionCall<'_>,
    code: &str,
) -> AR<Infallible> {
    bad(c, cat, req, &AllowWithNamingSeries, code)
}

fn okey(o: AO) -> String {
    match o {
        AO::Committed { record, .. } | AO::Replayed { record } => record.object.key,
    }
}

struct MatchKey;
impl ActionAuthorizer for MatchKey {
    fn authorize(&self, r: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if r.input.get("name").and_then(JV::as_str) == Some(r.target.key.as_str()) {
            Ok(())
        } else {
            Err(ActionDenial::Forbidden {
                reason: "authz.generated_key_mismatch".into(),
            })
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
    a.preconditions = vec![ZenExpression("len(name) > 0".into())];
    a.commands.clear();
    a
}
fn ncall<'a>(a: &'a ActionRoot, co: &str, ik: &str, ms: u64) -> ActionCall<'a> {
    let mut c = call(a, "", ik);
    c.input = JsonObject::from([("company".into(), JV::from(co))]);
    c.turn.now = LogicalTime::from_millis(ms);
    c
}
fn nseed(ty: &str, cur: u64) -> NamingCounterSeed {
    NamingCounterSeed {
        object_type: OTN(ty.into()),
        key_name: KeyName("primary".into()),
        scope: BTreeMap::from([(PropertyId("company".into()), "ACME".into())]),
        period: "2025".into(),
        current: cur,
    }
}

fn owned_types(ps: bool, cs: bool) -> Vec<ObjectTypeDef> {
    let mut p = ns_types("gapless_within_commit", "year").remove(0);
    if !ps {
        p.identity.clear();
    }
    p.links = j(
        r#"[{"id":"lines","target":"commerce.OwnedSeriesLine","cardinality":{"to":"many","from":"one"},"inverse":"parent"}]"#,
    );
    p.owned_collections = j(
        r#"[{"id":"lines","childType":"commerce.OwnedSeriesLine","rowIdProperty":"row_id","orderingKey":"idx","cascadeOnParentDelete":true,"maxRows":3}]"#,
    );
    let mut base: ObjectTypeDef = j(
        r#"{"name":"commerce.OwnedSeriesBase","properties":[{"id":"row_id","type":{"kind":"text"}},{"id":"idx","type":{"kind":"integer"}},{"id":"name","type":{"kind":"text"}},{"id":"label","type":{"kind":"text"}}]}"#,
    );
    if cs {
        base.identity = j(
            r#"[{"name":"primary","properties":["name"],"namingSeries":{"pattern":"LINE-{#####}","timezone":"UTC","scopeFields":[],"resetPolicy":"never","gapPolicy":"gapless_within_commit"}}]"#,
        );
    }
    vec![
        p,
        base,
        j(r#"{"name":"commerce.OwnedSeriesLine","extends":"commerce.OwnedSeriesBase"}"#),
    ]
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
fn ocall<'a>(a: &'a ActionRoot, k: &str, ver: &str, v: Value, rs: Value) -> ActionCall<'a> {
    let mut r = call(a, "", k);
    let mut m = json!({"name": "ORDER-1", "version": ver});
    m["values"] = v;
    m["rows"] = rs;
    r.input = rec(m);
    r
}
fn owned_create<'a>(action: &'a ActionRoot, key: &str, rows: Value) -> ActionCall<'a> {
    ocall(
        action,
        key,
        "0",
        json!({"name": "ORDER-1", "company": "ACME"}),
        rows,
    )
}

fn oadd(id: &str) -> Value {
    json!({"collection":"lines","op":"add","rowId":id,"expectedVersion":"0","values":{"name":format!("LINE-{id}"),"label":"line"}})
}
fn ref_own(c: &mut Cell, cat: &TypeCatalog<'_>, req: &ActionCall<'_>) -> AR<Infallible> {
    let lb = c.ledger().to_vec();
    let p = fk(NAMED, "ORDER-1");
    let mut ks: BTreeSet<_> = lb
        .iter()
        .flat_map(|e| e.written.iter().map(|w| w.key.clone()))
        .collect();
    let ak = fk(
        ACTION_CALL_TYPE,
        &format!("{}/{}", req.action.action_id, req.idempotency_key),
    );
    ks.extend([
        p.clone(),
        fk(CHILD, "row-c"),
        ak,
        owned_rows_manifest_key(&p, "lines").unwrap(),
    ]);
    let fs: BTreeMap<_, _> = ks
        .into_iter()
        .map(|k| {
            let s = c.load(&k).unwrap();
            (k, s)
        })
        .collect();
    let mut lks: BTreeSet<_> = lb
        .iter()
        .flat_map(|e| e.linked.iter().map(|w| w.key.clone()))
        .collect();
    lks.insert(LinkKey::new(p, "lines", fk(CHILD, "row-c")));
    let ls: BTreeMap<_, _> = lks
        .into_iter()
        .map(|k| {
            let s = c.load_link(&k).unwrap();
            (k, s)
        })
        .collect();
    let err = commit_action(c, cat, req, &AllowWithNamingSeries).unwrap_err();
    assert!(c.ledger() == lb.as_slice() && c.outbox().is_empty());
    assert!(fs.into_iter().all(|(k, s)| c.load(&k).unwrap() == s));
    assert!(ls.into_iter().all(|(k, s)| c.load_link(&k).unwrap() == s));
    err
}
fn many_owned(n: usize) -> (Vec<ObjectTypeDef>, ActionRoot) {
    let mut ds = owned_types(false, false);
    let mut p = serde_json::to_value(&ds[0]).unwrap();
    p["ownedCollections"] = Value::Array((0..n).map(|i| json!({"id":format!("lines{i}"),"childType":CHILD,"rowIdProperty":"row_id","orderingKey":"idx","maxRows":3,"cascadeOnParentDelete":true})).collect());
    p["links"] = Value::Array((0..n).map(|i| json!({"id":format!("lines{i}"),"target":CHILD,"cardinality":{"to":"many","from":"one"}})).collect());
    ds[0] = jv(p);
    let mut a = owned_act();
    if let Some(AEP::MutateParentWithRows { collections, .. }) = &mut a.effect_program {
        *collections = (0..n)
            .map(|i| jv(json!({"id": format!("lines{i}")})))
            .collect();
    }
    (ds, a)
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
struct OStep {
    act: OAct,
    ord: usize,
    slot: u8,
    ch_actor: bool,
    ch_in: bool,
    acc: Acc,
}

fn assert_order_trace(steps: &[OStep], with_cmd: bool) {
    use OAct::{Approve, Cancel, Invoice, Upsert};
    let defs = imm_types();
    let cat = TypeCatalog::new(&defs);
    let mut ap = if with_cmd {
        approve_cmd("input.so_number")
    } else {
        approve()
    };
    if let Some(norn_ir::JsonValue::Object(ps)) = ap.input_schema.get_mut("properties") {
        ps.insert("note".into(), j(r#"{"type":"string"}"#));
    }
    let acts = BTreeMap::from([
        (
            Upsert,
            upsert_for(
                "commerce.sales_order.create",
                ORDER,
                json!({"kind": "upsert"}),
            ),
        ),
        (Approve, ap),
        (
            Invoice,
            act("commerce.sales_order.submit_invoice", "invoice"),
        ),
        (Cancel, act("commerce.sales_order.cancel", "cancel")),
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
    let mut st = [
        (None, 0_u64),
        (Some("draft"), 1),
        (Some("submitted"), 1),
        (Some("draft"), 1),
    ];
    let mut done = BTreeMap::<_, ACR>::new();
    let mut cmds = 0_usize;
    for (i, s) in steps.iter().enumerate() {
        let (tgt, (cur, ver)) = (&ks[s.ord], st[s.ord]);
        let mut req = call(&acts[&s.act], &tgt.key, &format!("slot-{}", s.slot));
        let prev = done.get(&(s.act, s.slot));
        req.turn.id = format!("st-{i}");
        req.turn.now = LogicalTime::from_millis(if prev.is_some() { 2_000 } else { 1_000 });
        if prev.is_some() {
            req.action_artifact_id = "fixture.action.v2";
            req.action_version = "0.2.0";
        }
        if s.ch_actor {
            req.actor = "agent:other".into();
        }
        if s.ch_in {
            req.input.insert("note".into(), "changed".into());
        }
        let auth: &dyn ActionAuthorizer = match s.acc {
            Acc::Allow => &AllowWithNamingSeries,
            Acc::Forbid => &forb,
            Acc::Invis => &inv,
        };
        let lb = c.ledger().len();
        let rid = format!("{}/{}", req.action.action_id, req.idempotency_key);
        let rk = fk(ACTION_CALL_TYPE, &rid);
        let rb = c.load(&rk).unwrap();
        let exp = match (cur, s.acc, prev, s.act) {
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
                assert_eq!(
                    res.unwrap(),
                    AO::Replayed {
                        record: prev.unwrap().clone()
                    }
                );
                assert_eq!((c.load(&rk).unwrap(), c.ledger().len()), (rb, lb));
            }
            Ok(Some(next)) => {
                let AO::Committed {
                    receipt,
                    record,
                    target_version,
                } = res.unwrap()
                else {
                    panic!()
                };
                let nv = ver.saturating_add(1);
                st[s.ord] = (Some(next), nv);
                assert_eq!(
                    (target_version, &record.object, &record.actor),
                    (FV(nv), tgt, &req.actor)
                );
                assert_eq!((&record.input, &record.turn), (&req.input, &req.turn.id));
                assert_eq!(
                    (
                        record.action_artifact_id.as_deref(),
                        record.action_version.as_deref()
                    ),
                    (Some("fixture.action"), Some("0.1.0"))
                );
                let e = c.ledger().last().unwrap();
                assert_eq!(
                    (
                        e.seq,
                        c.ledger().len(),
                        e.written.len(),
                        e.linked.is_empty()
                    ),
                    (receipt.seq, lb.saturating_add(1), 2, true)
                );
                if matches!((s.act, with_cmd), (Approve, true)) {
                    assert!(
                        matches!(e.events.as_slice(), [FE::Transitioned { .. }, FE::Modified { .. }, FE::CommandEnqueued { generation: 0, action_call, .. }] if action_call == &rid)
                    );
                    cmds = cmds.saturating_add(1);
                    let cm = c.outbox().last().unwrap();
                    assert_eq!(cm.id.0, format!("{}/command/0", req.turn.id));
                    assert_eq!(
                        cm.payload.get("type"),
                        Some(&JV::from("norn.connector.command/v1"))
                    );
                    assert_eq!(cm.payload.get("name"), Some(&JV::from(tgt.key.as_str())));
                    assert_eq!(cm.payload.get("actionCall"), Some(&JV::from(rid.as_str())));
                    assert!(
                        !cm.payload.contains_key("expectedModified")
                            && !cm.payload.contains_key("childMerges")
                    );
                }
                if s.act != Upsert {
                    assert_eq!(
                        (record.from.as_str(), record.to.as_str()),
                        (cur.unwrap(), next)
                    );
                }
                done.insert((s.act, s.slot), record);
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
            steps.push(OStep {
                act,
                ord,
                slot,
                ch_actor,
                ch_in,
                acc,
            });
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
            a.commands = j(
                r#"[{"connector":"erpnext","operation":"update","doctype":"Named Order","name":"input.name","fields":{"source_reference":"input.name"}}]"#,
            );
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
            let out = commit_action(
                &mut c,
                &cat,
                &ncall(&a, co, &format!("{co}-{sl}"), now),
                &MatchKey,
            )
            .unwrap();
            let tgt = format!("SO-{co}-{p}-{n:05}");
            assert_eq!(
                (
                    matches!(out, AO::Replayed { .. }),
                    okey(out),
                    c.ledger().len()
                ),
                (rep, tgt.clone(), alloc.len())
            );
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
    let defs = owned_types(false, false);
    let cat = TypeCatalog::new(&defs);
    let mut qact = owned_act();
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
    assert!(
        matches!(qe, AR::Decision(DR::InvalidOutput { reason }) if reason == "observation authorization did not match its prepared commit")
    );

    let items = serde_json::to_string(&(0..160).collect::<Vec<_>>()).unwrap();
    let guard = format!("sum(map({items}, sum(map({items}, # * 2)))) > 0");
    let deriv = format!("{guard} ? 'derived' : ''");
    let cost = |s: &str| {
        norn_expr::Expression::compile(s)
            .unwrap()
            .evaluate(
                &norn_expr::Value::Null,
                norn_expr::EvaluationBudget::default(),
            )
            .unwrap()
            .units_used()
    };
    let (gc, dc, flim) = (
        cost(&guard),
        cost(&deriv),
        ResourceLimitProfile::norn_limits_v1().turn.fuel_units,
    );
    let mut fdefs = owned_types(false, false);
    fdefs[0].owned_collections[0].max_rows.0 = 100;
    let fcat = TypeCatalog::new(&fdefs);
    let flims = EnvelopeLimits {
        max_events: 256,
        ..EnvelopeLimits::V1
    };
    for (dr, gr) in [(true, false), (false, true), (true, true)] {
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
        let within =
            usize::try_from((flim - gc) / (u64::from(dr) * dc + u64::from(gr) * gc)).unwrap();
        for cnt in [within, within + 1] {
            let mut c = new_cell().with_types(fdefs.clone());
            let mut rows = Vec::with_capacity(cnt);
            for i in 0..cnt {
                let mut r = oadd(&format!("row-{i}"));
                if dr {
                    r["values"].as_object_mut().unwrap().remove("label");
                }
                rows.push(r);
            }
            let req = owned_create(&a, "rf", json!(rows));
            let res =
                commit_action_with_limits(&mut c, &fcat, &req, &AllowWithNamingSeries, &flims);
            if cnt == within {
                assert!(res.is_ok() && c.ledger().len() == 1);
            } else {
                assert!(
                    matches!(res.unwrap_err(), AR::ExpressionBudgetExceeded { limit } if limit == flim)
                );
                assert!(c.ledger().is_empty());
            }
        }
    }

    let (sdefs, act) = (owned_types(true, true), owned_act());
    let (scat, mut fresh, mut sc) = (
        TypeCatalog::new(&sdefs),
        new_cell().with_types(sdefs.clone()),
        new_cell().with_types(defs.clone()),
    );
    ca(
        &mut sc,
        &cat,
        &owned_create(&act, "seed", json!([oadd("row-a"), oadd("row-b")])),
    );
    sc = sc.with_types(sdefs.clone());
    let cseed = NamingCounterSeed {
        object_type: OTN("commerce.OwnedSeriesBase".into()),
        key_name: KeyName("primary".into()),
        scope: BTreeMap::new(),
        period: String::new(),
        current: 7,
    };
    seed_ns(&mut sc, &scat, &[nseed(NAMED, 7), cseed]).unwrap();
    let e = ref_own(
        &mut fresh,
        &scat,
        &ocall(&act, "mp", "0", json!({"company": "ACME"}), json!([])),
    );
    assert!(matches!(e, AR::InvalidInput { field } if field == "name"));
    for (k, v, rs, f) in [
        ("mc", json!({}), json!([oadd("row-c")]), "rows"),
        ("rp", json!({"name": "OTHER"}), json!([]), "values"),
        (
            "rc",
            json!({}),
            j(
                r#"[{"collection":"lines","op":"update","rowId":"row-a","expectedVersion":"1","values":{"name":"OTHER"}}]"#,
            ),
            "rows",
        ),
    ] {
        let e = ref_own(&mut sc, &scat, &ocall(&act, k, "1", v, rs));
        assert!(matches!(e, AR::InvalidInput { field } if field == f));
    }
    let mut dact = act.clone();
    if let Some(AEP::MutateParentWithRows { collections, .. }) = &mut dact.effect_program {
        collections[0]
            .derive
            .insert(PropertyId("name".into()), ZenExpression("\"OTHER\"".into()));
    }
    assert!(matches!(
        ref_own(
            &mut sc,
            &scat,
            &ocall(&dact, "dn", "1", json!({}), json!([]))
        ),
        AR::UnsupportedEffect { .. }
    ));
    let ed_rows: Value = j(
        r#"[{"collection":"lines","op":"update","rowId":"row-a","expectedVersion":"1","values":{"label":"edited"}},{"collection":"lines","op":"reorder","rowIds":[{"rowId":"row-b","expectedVersion":"1"},{"rowId":"row-a","expectedVersion":"1"}]}]"#,
    );
    let AO::Committed {
        receipt, record, ..
    } = ca(
        &mut sc,
        &scat,
        &ocall(&act, "ed", "1", json!({"company": "ACME"}), ed_rows),
    )
    else {
        panic!()
    };
    assert!(receipt.linked.is_empty() && record.row_operations.len() == 2);
    assert!(
        receipt
            .written
            .iter()
            .all(|w| w.key.object_type.as_str() != NAMING_SERIES_COUNTER_TYPE)
    );
    assert_eq!(
        fact_value(&sc, &fk(CHILD, "row-a"), "label"),
        Some("edited".into())
    );
    assert_eq!(
        fact_value(&sc, &fk(CHILD, "row-b"), "idx"),
        Some(1_i64.into())
    );

    let (mdefs, mact) = many_owned(33);
    let (mcat, mut mc) = (
        TypeCatalog::new(&mdefs),
        new_cell().with_types(mdefs.clone()),
    );
    ca(&mut mc, &mcat, &owned_create(&mact, "cm", json!([])));
    let AO::Committed { receipt, .. } = ca(
        &mut mc,
        &mcat,
        &ocall(&mact, "rm", "1", json!({}), json!([])),
    ) else {
        panic!()
    };
    assert_eq!(
        (
            receipt.written.len(),
            mc.ledger().last().unwrap().events.is_empty()
        ),
        (1, true)
    );
    let mrows: Vec<_> = (0..33).map(|i| json!({"collection":format!("lines{i}"),"op":"add","rowId":format!("r-{i}"),"expectedVersion":"0","values":{"name":format!("L-{i}"),"label":"l"}})).collect();
    let e = ref_own(
        &mut mc,
        &mcat,
        &ocall(&mact, "tm", "1", json!({}), json!(mrows)),
    );
    assert!(matches!(
        e,
        AR::Decision(DR::EnvelopeExceeded {
            kind: EK::Events,
            limit: 32,
            ..
        })
    ));

    let max_r = usize::try_from(ResourceLimitProfile::norn_limits_v1().slice.max_records).unwrap();
    let (bdefs, bact) = many_owned(max_r + 1);
    let e = ref_own(
        &mut new_cell().with_types(bdefs.clone()),
        &TypeCatalog::new(&bdefs),
        &owned_create(&bact, "ts", json!([])),
    );
    assert!(matches!(e, AR::SliceUnavailable { entry, .. } if entry == "$owned_rows"));

    let (mut sub_defs, sub) = (owned_types(false, false), "commerce.SpecialOrder");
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
    let mut sseed = ocall(
        &sub_act,
        "ss",
        "0",
        json!({"name": "ORDER-1", "company": "ACME"}),
        json!([
            oadd("row-a"),
            j::<Value>(
                r#"{"collection":"extras","op":"add","rowId":"extra-a","expectedVersion":"0","values":{"name":"EXTRA","label":"u"}}"#
            )
        ]),
    );
    sseed.object_type = Some(OTN(sub.into()));
    ca(&mut sub_c, &sub_cat, &sseed);
    let (sp, sck) = (fk(sub, "ORDER-1"), fk(CHILD, "extra-a"));
    let sm = owned_rows_manifest_key(&sp, "extras").unwrap();
    let slk = LinkKey::new(sp, "extras", sck.clone());
    let pres = (
        sub_c.load(&sm).unwrap(),
        sub_c.load(&sck).unwrap(),
        sub_c.load_link(&slk).unwrap(),
    );
    for (k, v, val, rs) in [
        ("bp", "1", json!({"company": "OTHER"}), json!([])),
        (
            "br",
            "2",
            json!({}),
            j(
                r#"[{"collection":"lines","op":"update","rowId":"row-a","expectedVersion":"1","values":{"label":"e"}}]"#,
            ),
        ),
    ] {
        let mut r = ocall(&act, k, v, val, rs);
        r.object_type = Some(OTN(sub.into()));
        ca(&mut sub_c, &sub_cat, &r);
        assert_eq!(
            (
                sub_c.load(&sm).unwrap(),
                sub_c.load(&sck).unwrap(),
                sub_c.load_link(&slk).unwrap()
            ),
            pres
        );
    }
    let mut ur = ocall(
        &act,
        "ur",
        "3",
        json!({}),
        j(r#"[{"collection":"extras","op":"remove","rowId":"extra-a","expectedVersion":"1"}]"#),
    );
    ur.object_type = Some(OTN(sub.into()));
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
    let mut dr = ocall(&del_a, "ud", "3", json!({}), json!([]));
    dr.object_type = Some(OTN(sub.into()));
    dr.input.insert("delete".into(), JV::Bool(true));
    assert!(matches!(
        ref_own(&mut sub_c, &sub_cat, &dr),
        AR::UnsupportedEffect { .. }
    ));
    let mut inc = sub_act.clone();
    if let Some(AEP::MutateParentWithRows { collections, .. }) = &mut inc.effect_program {
        collections.pop();
    }
    let mut ir = ocall(&inc, "mc", "3", json!({}), json!([]));
    ir.object_type = Some(OTN(sub.into()));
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
        let mut pdefs = owned_types(false, false);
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
    rpay["effectProgram"]["acceptReceipt"] = json!({"referenceField":"receipt","manifestDigest":format!("sha256:{}","a".repeat(64)),"digestProperty":"so_number","resultBindings":{"customer":"customer"}});
    let (ract, defs) = (jv::<ActionRoot>(rpay), order_types());
    let cat = TypeCatalog::new(&defs);
    let rref =
        receipt_binding::ReceiptReference::parse(&JV::from(format!("sha256:{}", "a".repeat(64))))
            .unwrap();
    let rman = norn_ir::function::Digest(format!("sha256:{}", "b".repeat(64)));
    hegel::Hegel::new(|tc| {
        let (mut c, _) = draft_order("SO-1");
        assert!(c.resolve_accepted_receipt(&rref, &rman).unwrap().is_none());
        let mut req = call(&ract, "SO-1", "re");
        req.input.insert(
            "receipt".into(),
            tc.draw(gs::sampled_from(vec!["", "bad", "sha256:aaa"]))
                .into(),
        );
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
        if ro != 0 {
            let f = &mut r["graph"]["nodes"][1]["content"]["rules"][0]["out_facts"];
            *f = json!(f.as_str().unwrap().replace(
                "slice.credit.balance + event.input.amount",
                &format!("slice.credit.balance + event.input.amount + ({ro})")
            ));
        }
        let rs = [load_sync_rule(
            aact.synchronous_rule.clone().unwrap(),
            &jv(r),
            norn_expr::check::CHECKER_PROFILE,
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
        let rep = CheckedLaw::check(&coords, &ws, &cons::InstalledActions::none(), &[])
            .replay(&c, &AllowAll, cases);
        assert_eq!((rep.evidence_kind, rep.replay_outcomes.len()), (ek, 4));
        for (o, amt) in rep.replay_outcomes.iter().zip([4_i64, 10, 0, 11]) {
            if let Actual::Committed { change: Ok(ch), .. } = &o.actual {
                assert_eq!(
                    (ch.conserved(), o.agreement),
                    (
                        ro == 0,
                        if mo != ro {
                            Agreement::Misread
                        } else {
                            Agreement::Matches
                        }
                    )
                );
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
    assert!(
        matches!(run_ag(-1, -1, EvidenceKind::Refuted), Err(Failure::Unbalanced { column: 1, residual, .. }) if residual == q(-1))
    );
    let unr = CheckedLaw::check(
        &coords,
        &[mk_w(Delta::Unknown("nl".into()))],
        &cons::InstalledActions::none(),
        &["ext".into()],
    )
    .replay::<Cell>(&TypeCatalog::new(&ats), &AllowAll, []);
    assert_eq!(unr.evidence_kind, EvidenceKind::Unknown);
    let ids = [
        None,
        Some(""),
        Some(" person:alice"),
        Some("person:e\u{301}"),
        Some("person:\u{202e}x"),
        Some("person:alice"),
        Some("person:bob"),
    ];
    assert_eq!(
        ids.iter()
            .filter(|p| validate_accountable_person(**p).is_some())
            .count(),
        2
    );
    for a in ids {
        for b in ids {
            let ind = validate_accountable_person(a).is_some()
                && validate_accountable_person(b).is_some()
                && a != b;
            assert_eq!(independent_accountable_people(a, b), ind);
            assert_eq!(retained_person_matches(a, b), a.is_none() || a == b);
        }
    }

    let idig = |c: &Cell, ct: &TypeCatalog<'_>, cl: &ActionCall<'_>| match prepare_action_intent(
        c,
        ct,
        cl,
        &AllowWithNamingSeries,
    ) {
        Ok(Prepared::Commit(i)) => Some(i.digest),
        _ => None,
    };
    let (mut ic, itgt) = draft_order("SO-1");
    let iact = approve_cmd("input.so_number");
    let gr = call(&iact, "SO-1", "a1");
    let dig = idig(&ic, &cat, &gr);
    assert!(dig.is_some() && ic.ledger().len() == 1);
    let mut o1 = gr.clone();
    o1.approved_intent = dig.clone();
    o1.turn.id = "other".into();
    assert_refused(&mut ic, &cat, &o1, "action.approved_intent_changed");
    ic.commit(put_commit(
        itgt,
        FV(1),
        j(r#"{"so_number":"SO-1","status":"draft"}"#),
    ))
    .unwrap();
    let mut o2 = gr.clone();
    o2.approved_intent = dig.clone();
    assert_refused(&mut ic, &cat, &o2, "action.approved_intent_changed");
    let reg = idig(&ic, &cat, &gr);
    assert!(reg.is_some() && reg != dig);
    let mut o3 = gr;
    o3.approved_intent = reg;
    assert!(matches!(ca(&mut ic, &cat, &o3), AO::Committed { .. }));

    let (mut uc, _) = draft_order("SO-1");
    let ga = approve_guarded("input.modified", "input.owner", "input.rows");
    let sp = |o: &str| {
        let mut x = gcall(&ga, "ao");
        x.input.insert("owner".into(), o.into());
        x
    };
    let (comp, mut decomp) = (sp("caf\u{e9}"), sp("cafe\u{301}"));
    let gd = idig(&uc, &cat, &comp);
    assert!(gd.is_some() && gd != idig(&uc, &cat, &decomp));
    decomp.approved_intent = gd;
    assert_refused(&mut uc, &cat, &decomp, "action.approved_intent_changed");

    let (nts, mut nc, na) = (
        ns_types("gapless_within_commit", "year"),
        new_cell(),
        ns_act("commerce.named_order.create", NAMED),
    );
    let ncat = TypeCatalog::new(&nts);
    let (mut f1, f2) = (ncall(&na, "ACME", "c1", T25), ncall(&na, "ACME", "c2", T25));
    let Ok(Prepared::Commit(gc)) = prepare_action_intent(&nc, &ncat, &f1, &AllowAction) else {
        panic!()
    };
    commit_action(&mut nc, &ncat, &f2, &AllowAction).unwrap();
    f1.approved_intent = Some(gc.digest);
    bad(
        &mut nc,
        &ncat,
        &f1,
        &AllowAction,
        "action.approved_intent_changed",
    );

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
    assert!(matches!(
        commit_action(&mut tc, &cat, &treq, &AllowWithNamingSeries),
        Err(AR::TargetNotFound)
    ));
    let (odefs, oa) = (owned_types(false, false), owned_act());
    let (ocat, mut oc) = (
        TypeCatalog::new(&odefs),
        new_cell().with_types(odefs.clone()),
    );
    let ork = fk(ACTION_CALL_TYPE, &format!("{}/kot", oa.action_id));
    oc.commit(create_commit(ork.clone(), JsonObject::new()))
        .unwrap();
    del_all(&mut oc, &[ork]);
    let oreq = owned_create(&oa, "kot", json!([oadd("R1")]));
    assert!(matches!(
        commit_action(&mut oc, &ocat, &oreq, &AllowWithNamingSeries),
        Err(AR::TargetNotFound)
    ));
}

fn load_sync_rule(
    rref: norn_ir::ActionRuleRef,
    root: &norn_ir::RuleRoot,
    profile_id: &str,
    environment_hash: &str,
) -> SynchronousRule {
    let db = DecisionBinding {
        profile_id: profile_id.into(),
        environment_hash: environment_hash.into(),
    };
    SynchronousRule::admit(rref, root, &BTreeMap::new(), db).unwrap()
}

#[test]
fn action_coordinates_dual_lifecycles_atomically() {
    let coord_types: Vec<ObjectTypeDef> = j(
        r#"[{"name":"test.Order","properties":[{"id":"status","type":{"kind":"enum","values":[{"value":"promised"},{"value":"fulfilled"}]}},{"id":"stage","type":{"kind":"enum","values":[{"value":"active"},{"value":"completed"}]}}],"lifecycles":[{"property":"status","initial":["promised"],"terminal":["fulfilled"],"transitions":[{"id":"fulfil","from":["promised"],"to":"fulfilled"}]},{"property":"stage","initial":["active"],"terminal":["completed"],"transitions":[{"id":"complete","from":["active"],"to":"completed"}]}]},{"name":"norn.ActionCall","properties":[]}]"#,
    );
    let root: norn_ir::RuleRoot = j(
        r#"{"ruleVersion":"2.0","ruleId":"r.coord","contract":"decide","scopeRequired":["orgId"],"inputSchema":{"type":"object","additionalProperties":false,"required":["slice","event"],"properties":{"slice":{"type":"object","additionalProperties":false,"properties":{}},"event":{"type":"object","additionalProperties":false,"required":["input","actor","operationId"],"properties":{"actor":{"type":"string"},"operationId":{"type":"string"},"input":{"type":"object","additionalProperties":false,"required":["id"],"properties":{"id":{"type":"string"}}}}}}},"outputSchema":{"type":"object","additionalProperties":false,"required":["facts","commands","timers"],"properties":{"facts":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["op","objectType","key","lifecycle","transition"],"properties":{"op":{"type":"string","enum":["transition"]},"objectType":{"type":"string","enum":["test.Order"]},"key":{"type":"string"},"lifecycle":{"type":"string","enum":["status","stage"]},"transition":{"type":"string","enum":["fulfil","complete"]}}}},"commands":{"type":"array","items":{"type":"object","additionalProperties":false,"properties":{}}},"timers":{"type":"array","items":{"type":"object","additionalProperties":false,"properties":{}}}}},"graph":{"contentType":"application/vnd.gorules.decision","nodes":[{"id":"in","name":"input","type":"inputNode"},{"id":"d","name":"decision","type":"decisionTableNode","content":{"hitPolicy":"first","inputs":[{"id":"c","name":"condition","type":"expression"}],"outputs":[{"id":"f","field":"facts","name":"facts"},{"id":"cm","field":"commands","name":"commands"},{"id":"t","field":"timers","name":"timers"}],"rules":[{"_id":"r0","condition":"","f":"[{op: 'transition', objectType: 'test.Order', key: event.input.id, lifecycle: 'status', transition: 'fulfil'}]","cm":"[]","t":"[]"}]}},{"id":"out","name":"output","type":"outputNode"}],"edges":[{"id":"e0","sourceId":"in","targetId":"d","type":"edge"},{"id":"e1","sourceId":"d","targetId":"out","type":"edge"}]}}"#,
    );
    let act: ActionRoot = j(
        r#"{"actionId":"test.order.complete","title":"Complete","scopeRequired":["orgId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","additionalProperties":false,"required":["id"],"properties":{"id":{"type":"string"}}},"outputSchema":{"type":"object","additionalProperties":false,"properties":{}},"writes":[{"entityKind":"test.Order","change":"modified"}],"synchronousRule":{"artifactId":"r.coord","version":"1.0.0"},"effectProgram":{"kind":"fire_transition","objectKind":"test.Order","entityArtifactId":"test.Order.entity","entityArtifactVersion":"1.0.0","objectIdField":"id","lifecycle":"stage","transition":"complete"}}"#,
    );
    let rules = [load_sync_rule(
        act.synchronous_rule.clone().unwrap(),
        &root,
        "norn-zen/7",
        "test",
    )];
    let mut acell = new_cell().with_types(coord_types.clone());
    acell
        .commit(commit_writes(vec![put_fact(
            fk("test.Order", "o1"),
            FV::ABSENT,
            rec(json!({"status":"promised","stage":"active"})),
        )]))
        .unwrap();
    let catalog = TypeCatalog::new(&coord_types)
        .with_action_rules(&rules)
        .with_transition_guards(&[]);
    let mut req = call(&act, "o1", "k1");
    req.input = rec(json!({"id":"o1"}));
    req.object_type = None;
    commit_action(&mut acell, &catalog, &req, &AllowAll).unwrap();
    let got = acell.load(&fk("test.Order", "o1")).unwrap().values.unwrap();
    assert_eq!(
        (
            got.get("status").and_then(norn_ir::RuntimeValue::as_str),
            got.get("stage").and_then(norn_ir::RuntimeValue::as_str)
        ),
        (Some("fulfilled"), Some("completed"))
    );
}
