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
    ActionCreateLink, ActionEffectProgram as AEP, ActionRoot, ActionRuleRef, ActionWrite,
    ArtifactEnvelope, KeyName, NamingCounterSeed, ObjectTypeDef, ObjectTypeName as OTN, PropertyId,
    PropertyTypeDef, UnitRef, UnitSystem, UpsertWriteMode, WriteChange, ZenExpression,
};
use norn_kernel::action::{ACTION_IDEMPOTENCY_KEY_MAX_BYTES, ActionCommandRejection};
use norn_kernel::agreement_replay::{Actual, Agreement, CandidateWriter, CheckedLaw, EvidenceKind};
use norn_kernel::cell_host::{JsonObject, JsonValue as JV};
use norn_kernel::naming_series::{
    NAMING_SERIES_COUNTER_TYPE, install_naming_counter_seeds as seed_ns,
};
use norn_kernel::{
    ActionCallRecord as ACR, ActionOutcome as AO, ActionRefusal as AR, DecisionRefusal as DR,
    EnvelopeKind as EK, FactEvent as FE, FactKey as FK, FactVersion as FV, RefusalCategory as RC,
    *,
};
use norn_testkit::expect_test::expect;
use norn_testkit::hegel::{self, generators as gs};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};

const ORDER: &str = "commerce.SalesOrder";
const QUOTE: &str = "commerce.Quote";
const NAMED: &str = "commerce.NamedOrder";
const CHILD: &str = "commerce.OwnedSeriesLine";
const N_BASE: &str = "commerce.NumberedBase";
const N_CHILD: &str = "commerce.NumberedChild";
const N_SIB: &str = "commerce.NumberedSibling";
const N_ROOT: &str = "commerce.NumberedRoot";
const N_OWN: &str = "commerce.NumberedOwner";
const N_OWN_C: &str = "commerce.NumberedOwnerChild";
const N_OUT: &str = "commerce.NumberedOutsideSibling";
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

struct NoIo;
impl CellHost for NoIo {
    type Event = FE;
    type Command = JsonObject;
    type Input = JsonObject;
    type Error = Infallible;
    fn load(&self, _: &FK) -> Result<FactState, Infallible> {
        panic!("no load")
    }
    fn load_link(&self, _: &LinkKey) -> Result<LinkState, Infallible> {
        panic!("no load_link")
    }
    fn commit(
        &mut self,
        _: CellCommit<FE, JsonObject, JsonObject>,
    ) -> Result<CommitReceipt, CommitError<Infallible>> {
        panic!("no commit")
    }
    fn perform(&mut self) -> Result<Option<Performed<JsonObject>>, Infallible> {
        panic!("no")
    }
    fn observe(&mut self) -> Result<Option<Observed<JsonObject>>, Infallible> {
        panic!("no")
    }
    fn clock(&mut self) -> Result<Option<DueTimer<JsonObject>>, Infallible> {
        panic!("no")
    }
    fn publish(&mut self, _: &CommitReceipt) -> Result<(), Infallible> {
        panic!("no")
    }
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
struct PropAuthz {
    prop: &'static str,
    allow: BTreeSet<String>,
    obs: Mutex<Vec<Option<JsonObject>>>,
}
impl PropAuthz {
    fn new(prop: &'static str, vs: &[&str]) -> Self {
        Self {
            prop,
            allow: vs.iter().map(|s| (*s).into()).collect(),
            obs: Mutex::default(),
        }
    }
    fn chk(&self, exp: &[Option<&str>]) {
        let g: Vec<_> = self
            .obs
            .lock()
            .unwrap()
            .iter()
            .map(|v| {
                v.as_ref()
                    .and_then(|o| o.get(self.prop))
                    .and_then(JV::as_str)
                    .map(str::to_owned)
            })
            .collect();
        let w: Vec<_> = exp.iter().map(|s| s.map(str::to_owned)).collect();
        assert_eq!(g, w);
    }
}
impl ActionAuthorizer for PropAuthz {
    #[expect(clippy::unwrap_in_result, reason = "test mutex")]
    fn authorize(&self, r: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        let v = r.target_values.cloned();
        let ok = v
            .as_ref()
            .and_then(|o| o.get(self.prop))
            .and_then(JV::as_str)
            .is_some_and(|s| self.allow.contains(s));
        self.obs.lock().unwrap().push(v);
        if ok {
            Ok(())
        } else {
            Err(ActionDenial::Forbidden {
                reason: format!("authz.{}_not_allowed", self.prop),
            })
        }
    }
}
struct Rev(Arc<AtomicBool>);
impl ActionAuthorizer for Rev {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if self.0.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(ActionDenial::Forbidden {
                reason: "authz.no_longer_authorized".into(),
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
fn occ_ns(c: &mut Cell, ty: &str, k: &str) {
    c.commit(create_commit(
        fk(ty, k),
        rec(json!({"name": k, "company": "ACME"})),
    ))
    .unwrap();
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

fn check_order_trace(steps: &[OStep], with_cmd: bool) {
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
    let defs = order_types();
    let cat = TypeCatalog::new(&defs);
    let ap = approve();
    let mut sr = ap.clone();
    sr.synchronous_rule = Some(ActionRuleRef {
        artifact_id: "demo.effects.rule".into(),
        version: "1.0.0".into(),
    });
    assert_eq!(
        commit_action(
            &mut NoIo,
            &cat,
            &call(&sr, "SO-1", "r"),
            &AllowWithNamingSeries
        )
        .unwrap_err()
        .code(),
        "action.unsupported_effect"
    );

    for extra in [1, 32, 128] {
        let ok = "k".repeat(ACTION_IDEMPOTENCY_KEY_MAX_BYTES + extra);
        let oi = "k".repeat(norn_ir::identifier_limits::MAX_OBJECT_KEY_BYTES + extra);
        let e1 = commit_action(
            &mut NoIo,
            &cat,
            &call(&ap, "SO-1", &ok),
            &AllowWithNamingSeries,
        )
        .unwrap_err();
        assert!(matches!(
            e1,
            AR::Command(ActionCommandRejection::IdempotencyKeyTooLong { .. })
        ));
        assert_eq!(
            (e1.category(), e1.code()),
            (RC::Limit, "action.idempotency_key_too_long")
        );
        let e2 = commit_action(
            &mut NoIo,
            &cat,
            &call(&ap, &oi, "i"),
            &AllowWithNamingSeries,
        )
        .unwrap_err();
        assert!(matches!(
            e2,
            AR::Decision(DR::IdentifierTooLong {
                field: "object key",
                ..
            })
        ));
        assert_eq!(
            (e2.category(), e2.code()),
            (RC::Limit, "commit.identifier_too_long")
        );
    }

    let mk = |a, o, s| OStep {
        act: a,
        ord: o,
        slot: s,
        ch_actor: false,
        ch_in: false,
        acc: Acc::Allow,
    };
    let (orig, inv) = (mk(Approve, 1, 0), mk(Invoice, 1, 0));
    let trace = [
        inv,
        orig,
        OStep {
            ch_in: true,
            ..orig
        },
        OStep {
            ch_actor: true,
            ..orig
        },
        OStep { ord: 3, ..orig },
        OStep {
            acc: Acc::Forbid,
            ..orig
        },
        OStep {
            acc: Acc::Invis,
            ..orig
        },
        orig,
        inv,
        inv,
        mk(Invoice, 1, 1),
        mk(Upsert, 1, 2),
        mk(Upsert, 0, 2),
        mk(Upsert, 0, 0),
        mk(Upsert, 0, 0),
        mk(Upsert, 2, 1),
        mk(Cancel, 2, 0),
    ];
    for wc in [false, true] {
        check_order_trace(&trace, wc);
    }
    for o in [0, 1] {
        for a in [Acc::Allow, Acc::Forbid, Acc::Invis] {
            check_order_trace(
                &[OStep {
                    acc: a,
                    ..mk(Approve, o, 0)
                }],
                false,
            );
        }
    }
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
        check_order_trace(&steps, tc.draw(gs::booleans()));
    })
    .run();

    let mut c = new_cell();
    let tgt = seed(&mut c, ORDER, "SO-1", "draft");
    seed(&mut c, QUOTE, "Q-1", "draft");
    for (ch, code) in [
        ("org", "action.missing_scope"),
        ("env", "action.missing_scope"),
        ("idem", "action.blank_field"),
        ("art", "action.blank_field"),
        ("ver", "action.blank_field"),
        ("in", "action.invalid_input"),
        ("kind", "artifact_set.action.effect_kind_mismatch"),
        ("eff", "action.unsupported_effect"),
    ] {
        let mut a = ap.clone();
        if ch == "eff" {
            a.effect_program = None;
        }
        let mut r = call(&a, if ch == "kind" { "Q-1" } else { "SO-1" }, "k");
        match ch {
            "org" => {
                r.scope.remove("orgId");
            }
            "env" => {
                r.scope.insert("environmentId".into(), " ".into());
            }
            "idem" => r.idempotency_key = " ".into(),
            "art" => r.action_artifact_id = " ",
            "ver" => r.action_version = "\t",
            "in" => {
                r.input.insert("so_number".into(), "".into());
            }
            "kind" => r.object_type = Some(OTN(QUOTE.into())),
            _ => {}
        }
        bad(&mut c, &cat, &r, &AllowWithNamingSeries, code);
    }
    for expr in ["false", "42", "missing_field > 0", "so_number != \"SO-1\""] {
        let mut g = ap.clone();
        g.preconditions = vec![ZenExpression(expr.into())];
        bad(
            &mut c,
            &cat,
            &call(&g, "SO-1", "k"),
            &AllowWithNamingSeries,
            "action.precondition_failed",
        );
        assert_eq!(fact_value(&c, &tgt, "status"), Some("draft".into()));
    }

    let mut stypes = order_types();
    stypes.push(j(r#"{"name":"commerce.ReviewedOrder","extends":"commerce.SalesOrder","lifecycles":[{"property":"status","initial":["draft"],"terminal":["invoiced","cancelled"],"transitions":[{"id":"approve","from":["draft"],"to":"approved","guards":["self.so_number == \"SO-reviewed\""]},{"id":"invoice","from":["approved"],"to":"invoiced"},{"id":"cancel","from":["draft","approved"],"to":"cancelled"}]}]}"#));
    let (scat, mut sc) = (TypeCatalog::new(&stypes), new_cell());
    for (id, ok) in [("SO-unreviewed", false), ("SO-reviewed", true)] {
        let k = seed(&mut sc, "commerce.ReviewedOrder", id, "draft");
        let mut r = call(&ap, id, id);
        r.object_type = Some(OTN("commerce.ReviewedOrder".into()));
        if ok {
            assert!(matches!(ca(&mut sc, &scat, &r), AO::Committed { .. }));
        } else {
            bad(
                &mut sc,
                &scat,
                &r,
                &AllowWithNamingSeries,
                "decision.guard_false",
            );
        }
        assert_eq!(
            fact_value(&sc, &k, "status"),
            Some(if ok { "approved" } else { "draft" }.into())
        );
    }

    let mut lc = new_cell();
    seed(&mut lc, ORDER, "SO-LEG", "draft");
    ca(&mut lc, &cat, &call(&ap, "SO-LEG", "k1"));
    let rk = fk(ACTION_CALL_TYPE, "commerce.sales_order.approve/k1");
    let st = lc.load(&rk).unwrap();
    let mut v = st.values.unwrap();
    v.insert("actionArtifactId".into(), JV::Null);
    v.insert("actionVersion".into(), JV::Null);
    lc.commit(put_commit(rk, st.version, v)).unwrap();
    let mut uc = call(&ap, "SO-LEG", "k1");
    uc.action_artifact_id = "v2";
    uc.action_version = "0.2.0";
    let AO::Replayed { record } = ca(&mut lc, &cat, &uc) else {
        panic!()
    };
    assert_eq!(
        (record.action_artifact_id, record.action_version),
        (None, None)
    );
}

#[test]
fn write_modes_property_authz_commands_envelopes_and_race_replay() {
    let idefs = imm_types();
    let icat = TypeCatalog::new(&idefs);
    for kind in ["create_only", "update_only", "draft_only", "upsert"] {
        let mode = if kind == "draft_only" {
            json!({"kind": kind, "lifecycle": "status", "state": "draft"})
        } else {
            json!({"kind": kind})
        };
        let act = upsert_for("commerce.sales_order.write", ORDER, mode);
        for init in [None, Some("draft"), Some("submitted")] {
            let code = match (kind, init) {
                ("create_only", Some(_)) | ("draft_only", Some("submitted")) => {
                    Some("action.write_mode_failed")
                }
                ("update_only" | "draft_only", None) => Some("action.target_not_found"),
                (_, Some("submitted")) => Some("lifecycle.validation.immutable_state_write"),
                _ => None,
            };
            let mut c = new_cell();
            if let Some(s) = init {
                seed(&mut c, ORDER, "SO-1", s);
            }
            let req = call(&act, "SO-1", "w");
            if let Some(cd) = code {
                bad(&mut c, &icat, &req, &AllowWithNamingSeries, cd);
            } else {
                assert!(matches!(ca(&mut c, &icat, &req), AO::Committed { .. }));
                let created = c
                    .ledger()
                    .last()
                    .unwrap()
                    .events
                    .iter()
                    .any(|e| matches!(e, FE::Created { .. }));
                assert_eq!(created, init.is_none());
            }
        }
    }

    let bu_defs: Vec<ObjectTypeDef> = j(
        r#"[{"name":"commerce.AuthzOrder","properties":[{"id":"so_number","type":{"kind":"text"}},{"id":"business_unit","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"},"default":"1"}]},{"name":"commerce.OwnAuthzOrder","extends":"commerce.AuthzOrder","properties":[{"id":"business_unit","type":{"kind":"text"},"default":"BU-own"}]},{"name":"commerce.OtherAuthzOrder","extends":"commerce.AuthzOrder","properties":[{"id":"business_unit","type":{"kind":"text"},"default":"BU-other"}]}]"#,
    );
    let bcat = TypeCatalog::new(&bu_defs);
    let mut bact = upsert_for(
        "commerce.authz_order.move",
        "commerce.AuthzOrder",
        json!({"kind": "upsert"}),
    );
    bact.writes = j(
        r#"[{"entityKind":"commerce.AuthzOrder","change":"created"},{"entityKind":"commerce.AuthzOrder","change":"modified"}]"#,
    );
    if let Some(norn_ir::JsonValue::Object(ps)) = bact.input_schema.get_mut("properties") {
        ps.insert("business_unit".into(), j(r#"{"type":"string"}"#));
    }
    let mut bc = new_cell();
    for (ty, u, ok) in [
        ("commerce.OwnAuthzOrder", "BU-own", true),
        ("commerce.OtherAuthzOrder", "BU-other", false),
    ] {
        let k = fk(ty, u);
        let mut r = call(&bact, u, u);
        r.object_type = Some(OTN(ty.into()));
        let au = PropAuthz::new("business_unit", &["BU-own"]);
        if ok {
            commit_action(&mut bc, &bcat, &r, &au).unwrap();
            let v = bc.load(&k).unwrap().version;
            bc.commit(commit_writes(vec![delete_fact(k, v)])).unwrap();
            bad(&mut bc, &bcat, &r, &au, "action.target_not_found");
            au.chk(&[Some(u), None]);
        } else {
            let e = bad(&mut bc, &bcat, &r, &au, "action.permission_denied");
            assert!(e.to_string().contains("authz.business_unit_not_allowed"));
            au.chk(&[Some(u)]);
            bad(
                &mut bc,
                &bcat,
                &r,
                &DenyAction(ActionDenial::Invisible),
                "action.target_not_found",
            );
        }
    }
    for (fr, to) in [("BU-A", "BU-B"), ("BU-B", "BU-A")] {
        for m in 0..4 {
            let mut c = new_cell();
            let k = fk("commerce.AuthzOrder", "ord");
            c.commit(create_commit(
                k.clone(),
                rec(json!({"so_number":"ord","business_unit":fr,"amount":1})),
            ))
            .unwrap();
            let mut r = call(&bact, "ord", "m");
            r.input.insert("business_unit".into(), to.into());
            let (oa, pa) = (m & 1 != 0, m & 2 != 0);
            let al: Vec<_> = [oa.then_some(fr), pa.then_some(to)]
                .into_iter()
                .flatten()
                .collect();
            let au = PropAuthz::new("business_unit", &al);
            if oa && pa {
                commit_action(&mut c, &bcat, &r, &au).unwrap();
            } else {
                bad(&mut c, &bcat, &r, &au, "action.permission_denied");
            }
            if oa {
                au.chk(&[Some(fr), Some(to)]);
            } else {
                au.chk(&[Some(fr)]);
            }
            assert_eq!(
                fact_value(&c, &k, "business_unit"),
                Some(if oa && pa { to } else { fr }.into())
            );
        }
    }

    let (defs, ap) = (order_types(), approve());
    let cat = TypeCatalog::new(&defs);
    for ok in [false, true] {
        let mut c = new_cell();
        seed(&mut c, ORDER, "SO-A", "draft");
        let au = PropAuthz::new(
            "status",
            if ok {
                &["draft", "approved"]
            } else {
                &["draft"]
            },
        );
        if ok {
            commit_action(&mut c, &cat, &call(&ap, "SO-A", "a"), &au).unwrap();
        } else {
            bad(
                &mut c,
                &cat,
                &call(&ap, "SO-A", "a"),
                &au,
                "action.permission_denied",
            );
        }
        au.chk(&[Some("draft"), Some("approved")]);
    }

    let up = upsert_for(
        "commerce.sales_order.edit",
        ORDER,
        json!({"kind": "upsert"}),
    );
    let mut uc = new_cell();
    for (f, v) in [
        ("status", JV::from("submitted")),
        ("so_number", JV::Bool(true)),
    ] {
        let mut r = call(&up, "new", f);
        r.input.insert(f.into(), v);
        bad(
            &mut uc,
            &cat,
            &r,
            &AllowWithNamingSeries,
            "action.invalid_input",
        );
    }

    let mut gc = new_cell();
    seed(&mut gc, ORDER, "SO-1", "draft");
    for (m, o, rs) in [
        ("123", "input.owner", "input.rows"),
        (r#""  ""#, "input.owner", "input.rows"),
        ("input.modified", "123", "input.rows"),
        ("input.modified", r#""  ""#, "input.rows"),
        ("input.modified", "input.owner", "1"),
        ("input.modified", "input.owner", "[1]"),
    ] {
        let a = approve_guarded(m, o, rs);
        bad(
            &mut gc,
            &cat,
            &gcall(&a, "g"),
            &AllowWithNamingSeries,
            "decision.invalid_output",
        );
    }
    let ga = approve_guarded("input.modified", "input.owner", "input.rows");
    ca(&mut gc, &cat, &gcall(&ga, "g"));
    let pl = serde_json::to_value(&gc.outbox()[0].payload).unwrap();
    let mut wire = String::new();
    for f in ["expectedModified", "fields", "childMerges"] {
        writeln!(wire, "{f} {}", pl[f]).unwrap();
    }
    expect![[r#"
        expectedModified "2026-10-09 13:00:00"
        fields {"description":"norn:rule/hold"}
        childMerges [{"field":"items","ownershipField":"custom_norn_owner","ownershipValue":"norn:rule/hold","rowKeyField":"item_code","rows":[{"item_code":"ITEM-1","qty":3},{"item_code":"ITEM-2","qty":5}]}]
    "#]]
    .assert_eq(&wire);

    for cnt in [1, 31] {
        let mut p = base_act();
        p["actionId"] = json!("commerce.sales_order.approve");
        p["effectProgram"]["transition"] = json!("approve");
        p["inputSchema"] = j(
            r#"{"type":"object","properties":{"so_number":{"type":"string"},"large":{"type":"string"}},"required":["so_number","large"],"additionalProperties":false}"#,
        );
        let e = "len(lower(upper(input.large)))";
        let cmd = json!({"connector":"erpnext","operation":"create","doctype":"Sales Order","fields":{"q1":e,"q2":e,"q3":e,"q4":e,"q5":e,"q6":e}});
        p["commands"] = Value::Array(vec![cmd; cnt]);
        let fa: ActionRoot = jv(p);
        let mut fc = new_cell();
        seed(&mut fc, ORDER, "SO-1", "draft");
        let mut r = call(&fa, "SO-1", "cf");
        r.input.insert("large".into(), "x".repeat(30_000).into());
        if cnt == 1 {
            ca(&mut fc, &cat, &r);
        } else {
            let err = bad(
                &mut fc,
                &cat,
                &r,
                &AllowWithNamingSeries,
                "decision.invalid_output",
            );
            assert!(
                err.to_string()
                    .contains("expression evaluation budget exhausted")
            );
        }
    }

    let (miss, conn) = (approve_cmd("input.missing"), approve_cmd("input.so_number"));
    let mut mc = new_cell();
    seed(&mut mc, ORDER, "SO-1", "draft");
    bad(
        &mut mc,
        &cat,
        &call(&miss, "SO-1", "a"),
        &AllowWithNamingSeries,
        "decision.invalid_output",
    );
    for (act, cc, ec) in [(&ap, 0, 2), (&conn, 1, 3)] {
        for me in 0..=3 {
            let mut c = new_cell();
            seed(&mut c, ORDER, "SO-1", "draft");
            let lim = EnvelopeLimits {
                max_events: me,
                max_commands: cc,
                max_timers: 0,
                ..EnvelopeLimits::V1
            };
            let r = commit_action_with_limits(
                &mut c,
                &cat,
                &call(act, "SO-1", "a"),
                &AllowWithNamingSeries,
                &lim,
            );
            if me < ec {
                assert_eq!(
                    (r.unwrap_err().code(), c.ledger().len()),
                    ("decision.envelope_exceeded", 1)
                );
            } else {
                assert!(r.is_ok());
                assert_eq!(c.ledger()[1].events.len(), usize::try_from(ec).unwrap());
                assert_eq!(c.outbox().len(), usize::try_from(cc).unwrap());
            }
        }
    }

    let mut tc = new_cell();
    seed(&mut tc, ORDER, "SO-1", "draft");
    let mut m1 = TurnEnvelopeMeter::new(TurnEnvelopeLimits {
        max_events: 1,
        max_commands: 1,
        max_timers: 1,
    });
    let dout: norn_ir::DecisionOutput = j(
        r#"{"facts":[{"op":"create","objectType":"commerce.SalesOrder","key":"SO-m","values":{"so_number":"SO-m","status":"draft"}}],"commands":[],"timers":[]}"#,
    );
    commit_decision_with_meter(&mut tc, &cat, &FactSlice::new(), &tn("d"), &dout, &mut m1).unwrap();
    let e = commit_action_with_meter(
        &mut tc,
        &cat,
        &call(&ap, "SO-1", "al"),
        &AllowWithNamingSeries,
        &mut m1,
    )
    .unwrap_err();
    assert_eq!(e.code(), "decision.turn_envelope_exceeded");
    let mut m2 = TurnEnvelopeMeter::new(TurnEnvelopeLimits {
        max_events: 2,
        max_commands: 1,
        max_timers: 1,
    });
    let rc = call(&ap, "SO-1", "mr");
    assert!(matches!(
        commit_action_with_meter(&mut tc, &cat, &rc, &AllowWithNamingSeries, &mut m2).unwrap(),
        AO::Committed { .. }
    ));
    assert!(matches!(
        commit_action_with_meter(&mut tc, &cat, &rc, &AllowWithNamingSeries, &mut m2).unwrap(),
        AO::Replayed { .. }
    ));
    assert_eq!(m2.used().events, 2);

    for cons in [false, true] {
        for rev in [false, true] {
            let auth = Arc::new(AtomicBool::new(true));
            let wa = Arc::clone(&auth);
            let mut c = new_cell();
            let o = seed(&mut c, ORDER, "SO-1", "draft");
            let mut f = call(&ap, "SO-1", "k1");
            if cons {
                let t = Timer {
                    id: TimerId("t".into()),
                    due: LogicalTime::from_millis(0),
                    payload: JsonObject::new(),
                };
                c.commit(CellCommit {
                    effects: vec![Effect::Schedule(t)],
                    ..CellCommit::empty()
                })
                .unwrap();
                f.turn.consumes = Some(c.clock().unwrap().unwrap().consumed());
            }
            let (lb, mut pend) = (c.ledger().len(), true);
            let mut h = HookCell::on_commit_with_commit(c, move |inner, prop| {
                if std::mem::take(&mut pend) {
                    inner.commit(prop.clone())?;
                    wa.store(!rev, Ordering::SeqCst);
                }
                Ok(())
            });
            let res = commit_action(&mut h, &cat, &f, &Rev(auth));
            if rev {
                assert_eq!(res.unwrap_err().code(), "action.permission_denied");
            } else {
                assert!(matches!(res, Ok(AO::Replayed { .. })));
            }
            assert_eq!(
                (
                    h.cell().ledger().len(),
                    fact_value(&*h.cell(), &o, "status")
                ),
                (lb + 1, Some("approved".into()))
            );
        }
    }
}

#[derive(Default)]
struct ConcState {
    seq: LedgerSeq,
    facts: BTreeMap<FK, FactState>,
    conc: BTreeMap<FK, OTN>,
    ledger: Vec<(LedgerSeq, Vec<FE>)>,
}
impl CommitView for ConcState {
    type Error = Infallible;
    fn pending(&self, _: &Consumed) -> Result<bool, Infallible> {
        Ok(false)
    }
    fn version(&self, k: &FK) -> Result<FV, Infallible> {
        Ok(self.facts.get(k).map_or(FV::ABSENT, |s| s.version))
    }
    fn concrete(&self, k: &FK) -> Result<Option<OTN>, Infallible> {
        Ok(self.conc.get(k).cloned())
    }
    fn link_version(&self, _: &LinkKey) -> Result<FV, Infallible> {
        Ok(FV::ABSENT)
    }
    fn links_of(&self, _: &FK) -> Result<Vec<LinkKey>, Infallible> {
        Ok(Vec::new())
    }
    fn has_link_target(
        &self,
        _: &FK,
        _: &str,
        _: &BTreeSet<FK>,
    ) -> Result<Option<bool>, Infallible> {
        Ok(Some(false))
    }
    fn has_link_source(
        &self,
        _: &OTN,
        _: &FK,
        _: &str,
        _: &BTreeSet<FK>,
    ) -> Result<Option<bool>, Infallible> {
        Ok(Some(false))
    }
}
#[derive(Clone)]
struct ConcHost(Arc<(Mutex<ConcState>, Vec<ObjectTypeDef>, Barrier, AtomicUsize)>);
impl CellHost for ConcHost {
    type Event = FE;
    type Command = JsonObject;
    type Input = JsonObject;
    type Error = Infallible;
    #[expect(clippy::unwrap_in_result, reason = "test mutex")]
    fn load(&self, k: &FK) -> Result<FactState, Infallible> {
        Ok(self
            .0
            .0
            .lock()
            .unwrap()
            .facts
            .get(k)
            .cloned()
            .unwrap_or_default())
    }
    fn load_link(&self, _: &LinkKey) -> Result<LinkState, Infallible> {
        Ok(LinkState::default())
    }
    #[expect(clippy::unwrap_in_result, reason = "test mutex")]
    fn commit(
        &mut self,
        cm: CellCommit<FE, JsonObject, JsonObject>,
    ) -> Result<CommitReceipt, CommitError<Infallible>> {
        if self.0.3.fetch_add(1, Ordering::SeqCst) < 2 {
            self.0.2.wait();
        }
        let mut st = self.0.0.lock().unwrap();
        let cat = TypeCatalog::new(&self.0.1);
        let CommitVersions { written, linked } = check_commit(&cm, &CommitModel::new(&cat), &*st)?;
        let seq = st.seq.checked_next().ok_or(CommitError::Overflow)?;
        for (w, v) in cm.writes.iter().zip(&written) {
            let vals = match &w.mutation {
                FactMutation::Put { values } => {
                    st.conc.insert(w.key.clone(), w.key.object_type.clone());
                    Some(values.clone())
                }
                FactMutation::Delete => {
                    st.conc.remove(&w.key);
                    None
                }
            };
            st.facts.insert(
                w.key.clone(),
                FactState {
                    version: v.version,
                    values: vals,
                },
            );
        }
        st.seq = seq;
        st.ledger.push((seq, cm.events));
        Ok(CommitReceipt {
            seq,
            written,
            linked,
            attribution: None,
        })
    }
    fn perform(&mut self) -> Result<Option<Performed<JsonObject>>, Infallible> {
        Ok(None)
    }
    fn observe(&mut self) -> Result<Option<Observed<JsonObject>>, Infallible> {
        Ok(None)
    }
    fn clock(&mut self) -> Result<Option<DueTimer<JsonObject>>, Infallible> {
        Ok(None)
    }
    fn publish(&mut self, _: &CommitReceipt) -> Result<(), Infallible> {
        Ok(())
    }
}

#[test]
fn naming_series_inheritance_collisions_races_history_seeds_privacy_and_parallel() {
    let sub = |n: &str, p: &str| -> ObjectTypeDef { jv(json!({"name": n, "extends": p})) };
    let inh_types = |gap| {
        let mut ts = ns_types(gap, "year");
        ts[0].name = OTN(N_BASE.into());
        ts.extend([sub(N_CHILD, N_BASE), sub(N_SIB, N_BASE)]);
        ts
    };
    let nest_types = |gap| {
        let mut ts = ns_types(gap, "year");
        let mut own = sub(N_OWN, N_ROOT);
        ts[0].name = OTN(N_ROOT.into());
        own.identity = std::mem::take(&mut ts[0].identity);
        ts.extend([own, sub(N_OWN_C, N_OWN), sub(N_OUT, N_ROOT)]);
        ts
    };

    for gap in ["gapless_within_commit", "allow_gaps"] {
        let ts = inh_types(gap);
        let cat = TypeCatalog::new(&ts);
        let mut c = new_cell().with_types(ts.clone());
        let mut cks = BTreeSet::new();
        for (ty, ik, exp) in [
            (N_BASE, "b1", "SO-ACME-2025-00001"),
            (N_CHILD, "c2", "SO-ACME-2025-00002"),
            (N_BASE, "b3", "SO-ACME-2025-00003"),
        ] {
            let a = ns_act(&format!("n.{ik}"), ty);
            let AO::Committed { record, .. } = ca(&mut c, &cat, &ncall(&a, "ACME", ik, T25)) else {
                panic!()
            };
            assert_eq!(
                (
                    record.object.object_type.as_str(),
                    record.object.key.as_str()
                ),
                (ty, exp)
            );
            let ck = c.ledger().last().unwrap().events.iter().find_map(|e| {
                if let FE::NamingSeriesAllocated { counter, .. } = e {
                    Some(counter.clone())
                } else {
                    None
                }
            });
            cks.insert(ck.unwrap());
        }
        assert_eq!(cks.len(), 1);
        assert!(
            seed_ns(&mut c, &cat, &[nseed(N_CHILD, 4)])
                .unwrap_err()
                .to_string()
                .contains("does not own")
        );

        let (dir, nest) = (ns_types(gap, "year"), nest_types(gap));
        for (dts, occ, tgt, root) in [
            (&dir, NAMED, NAMED, NAMED),
            (&ts, N_BASE, N_CHILD, N_BASE),
            (&ts, N_SIB, N_CHILD, N_BASE),
            (&nest, N_OUT, N_OWN, N_ROOT),
            (&nest, N_OUT, N_OWN_C, N_ROOT),
        ] {
            let dc = TypeCatalog::new(dts);
            let mut cc = new_cell().with_types(dts.clone());
            occ_ns(&mut cc, occ, "SO-ACME-2025-00001");
            let a = ns_act("n.col", tgt);
            let r = commit_action(
                &mut cc,
                &dc,
                &ncall(&a, "ACME", "col", T25),
                &AllowWithNamingSeries,
            );
            if gap == "gapless_within_commit" {
                assert_eq!(
                    (r.unwrap_err().code(), cc.ledger().len()),
                    ("decision.invalid_output", 1)
                );
            } else {
                assert_eq!(okey(r.unwrap()), "SO-ACME-2025-00002");
                assert!(cc.load(&fk(tgt, "SO-ACME-2025-00002")).unwrap().exists());
            }
            assert!(cc.load(&fk(root, "SO-ACME-2025-00001")).unwrap().exists());
        }

        let mut imts = ns_types(gap, "year");
        imts[0].immutable = true;
        let (ic, ia) = (TypeCatalog::new(&imts), ns_act("n.imm", NAMED));
        let (rt, ra) = (imts.clone(), ia.clone());
        let mut ih = HookCell::on_commit_once(new_cell().with_types(imts.clone()), move |inner| {
            assert_eq!(
                okey(ca(
                    inner,
                    &TypeCatalog::new(&rt),
                    &ncall(&ra, "ACME", "riv", T25)
                )),
                "SO-ACME-2025-00001"
            );
        });
        let r = commit_action(
            &mut ih,
            &ic,
            &ncall(&ia, "ACME", "los", T25),
            &AllowWithNamingSeries,
        )
        .unwrap();
        assert_eq!(okey(r), "SO-ACME-2025-00002");

        let inj = Arc::new(AtomicBool::new(false));
        let ih2 = Arc::clone(&inj);
        let mut ch =
            HookCell::on_commit_with_commit(new_cell().with_types(ts.clone()), move |inner, cm| {
                let hit = cm
                    .writes
                    .iter()
                    .any(|w| w.key == fk(N_CHILD, "SO-ACME-2025-00001"));
                if hit && !ih2.swap(true, Ordering::SeqCst) {
                    let v = rec(json!({"name": "SO-ACME-2025-00001", "company": "ACME"}));
                    CellHost::commit(inner, create_commit(fk(N_BASE, "SO-ACME-2025-00001"), v))?;
                }
                Ok(())
            });
        let ca_a = ns_act("n.cr", N_CHILD);
        let cr = commit_action(
            &mut ch,
            &cat,
            &ncall(&ca_a, "ACME", "cr", T25),
            &AllowWithNamingSeries,
        );
        if gap == "gapless_within_commit" {
            assert_eq!(cr.unwrap_err().code(), "decision.invalid_output");
        } else {
            assert_eq!(okey(cr.unwrap()), "SO-ACME-2025-00002");
        }
        assert!(inj.load(Ordering::SeqCst));
    }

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
    for ec in [false, true] {
        check_ser(
            &[
                ("ACME", 1, false),
                ("ACME", 1, true),
                ("ACME", 2, false),
                ("ACME", 3, true),
                ("OTHER", 4, true),
            ],
            ec,
        );
    }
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

    let ts = ns_types("gapless_within_commit", "year");
    let (cat, mut c, a) = (
        TypeCatalog::new(&ts),
        new_cell(),
        ns_act("commerce.named_order.create", NAMED),
    );
    let tm = Timer {
        id: TimerId("ce".into()),
        due: LogicalTime::from_millis(0),
        payload: JsonObject::new(),
    };
    c.commit(CellCommit {
        effects: vec![Effect::Schedule(tm)],
        ..CellCommit::empty()
    })
    .unwrap();
    let cons = c.clock().unwrap().unwrap().consumed();
    c.commit(CellCommit {
        consumes: Some(cons.clone()),
        ..CellCommit::empty()
    })
    .unwrap();
    let (mut h, mut nc) = (HookCell::new(c), ncall(&a, "ACME", "ce", T25));
    nc.turn.consumes = Some(cons);
    assert_eq!(
        commit_action(&mut h, &cat, &nc, &AllowWithNamingSeries)
            .unwrap_err()
            .code(),
        "decision.not_pending"
    );
    assert_eq!(h.commit_calls(), 1);

    let mut fts = ns_types("gapless_within_commit", "year");
    fts[0]
        .properties
        .push(j(r#"{"id":"large","type":{"kind":"text"}}"#));
    let (fcat, mut fa) = (TypeCatalog::new(&fts), ns_act("n.fuel", NAMED));
    fa.input_schema = j(
        r#"{"type":"object","properties":{"name":{"type":"string"},"company":{"type":"string"},"large":{"type":"string"}},"required":["company","large"],"additionalProperties":false}"#,
    );
    let exp = "len(lower(upper(input.large)))";
    fa.preconditions = vec![ZenExpression(format!("{exp} > 0")); 240];
    let fcmd = json!({"connector":"erpnext","operation":"update","doctype":"Named Order","name":"input.name","fields":{"p1":exp,"p2":exp,"p3":exp,"p4":exp,"p5":exp,"p6":exp}});
    fa.commands = jv(Value::Array(vec![fcmd; 30]));
    for (id, pre, cmd) in [("p", true, false), ("c", false, true), ("b", true, true)] {
        let mut w = fa.clone();
        if !pre {
            w.preconditions.clear();
        }
        if !cmd {
            w.commands.clear();
        }
        let (mut fc, mut r) = (new_cell(), ncall(&w, "ACME", id, T25));
        r.input.insert("large".into(), "x".repeat(6_200).into());
        let res = commit_action(&mut fc, &fcat, &r, &AllowWithNamingSeries);
        if pre && cmd {
            assert_eq!(res.unwrap_err().code(), "decision.invalid_output");
        } else {
            assert_eq!(okey(res.unwrap()), "SO-ACME-2025-00001");
        }
    }

    let mut rc = new_cell();
    assert_eq!(
        okey(ca(&mut rc, &cat, &ncall(&a, "ACME", "rv", T25))),
        "SO-ACME-2025-00001"
    );
    let (mut tp, mut ts2) = (a.clone(), a.clone());
    tp.preconditions = vec![ZenExpression("name == \"BLOCKED\"".into())];
    ts2.input_schema = j(
        r#"{"type":"object","additionalProperties":false,"properties":{"name":{"type":"string"},"company":{"type":"string"}},"required":["company","name"]}"#,
    );
    assert!(matches!(
        ca(&mut rc, &cat, &ncall(&a, "ACME", "rv", T26)),
        AO::Replayed { .. }
    ));
    bad(
        &mut rc,
        &cat,
        &ncall(&tp, "ACME", "rv", T26),
        &AllowWithNamingSeries,
        "action.precondition_failed",
    );
    bad(
        &mut rc,
        &cat,
        &ncall(&ts2, "ACME", "rv", T26),
        &AllowWithNamingSeries,
        "action.invalid_input",
    );

    let (mut sc, mut bad_p) = (new_cell(), a.clone());
    bad_p.preconditions = vec![ZenExpression("false".into())];
    bad(
        &mut sc,
        &cat,
        &ncall(&bad_p, "ACME", "rej", T25),
        &AllowWithNamingSeries,
        "action.precondition_failed",
    );
    let sd = nseed(NAMED, 37);
    seed_ns(&mut sc, &cat, std::slice::from_ref(&sd)).unwrap();
    assert!(
        seed_ns(&mut sc, &cat, std::slice::from_ref(&sd))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        okey(ca(&mut sc, &cat, &ncall(&a, "ACME", "s38", T25))),
        "SO-ACME-2025-00038"
    );
    let mut ch_ts = ns_types("gapless_within_commit", "year");
    ch_ts[0].identity[0].naming_series.as_mut().unwrap().pattern =
        "ORDER-{company}-{YYYY}-{#####}".into();
    let ce = commit_action(
        &mut sc,
        &TypeCatalog::new(&ch_ts),
        &ncall(&a, "ACME", "cp", T25),
        &AllowWithNamingSeries,
    )
    .unwrap_err();
    assert!(
        ce.to_string()
            .contains("different naming-series declaration")
    );
    assert!(
        seed_ns(&mut sc, &cat, &[NamingCounterSeed { current: 12, ..sd }])
            .unwrap_err()
            .to_string()
            .contains("cannot lower")
    );

    let mut mc = new_cell();
    let mut sup = ncall(&a, "ACME", "m1", T25);
    sup.input.insert("name".into(), "SO-ACME-2025-00001".into());
    bad(
        &mut mc,
        &cat,
        &sup,
        &AllowWithNamingSeries,
        "action.invalid_input",
    );
    let mut up_ns = a.clone();
    if let Some(AEP::UpsertInputObject { write_mode, .. }) = &mut up_ns.effect_program {
        *write_mode = UpsertWriteMode::Upsert;
    }
    let mut sup2 = ncall(&up_ns, "ACME", "m2", T25);
    sup2.input.insert("name".into(), "CALLER".into());
    bad(
        &mut mc,
        &cat,
        &sup2,
        &AllowWithNamingSeries,
        "action.write_mode_failed",
    );

    for st in [
        "fresh",
        "occupied",
        "exhausted",
        "malformed",
        "precondition",
    ] {
        let mut pc = new_cell();
        if matches!(st, "exhausted" | "malformed") {
            let cur = if st == "exhausted" { 99_999 } else { 0 };
            let r = seed_ns(&mut pc, &cat, &[nseed(NAMED, cur)])
                .unwrap()
                .unwrap();
            if st == "malformed" {
                let k = r.written[0].key.clone();
                let s = pc.load(&k).unwrap();
                let mut v = s.values.unwrap();
                v.insert("current".into(), "bad".into());
                pc.commit(put_commit(k, s.version, v)).unwrap();
            }
        }
        if st == "occupied" {
            occ_ns(&mut pc, NAMED, "SO-ACME-2025-00001");
        }
        let mut pa = a.clone();
        if st == "precondition" {
            pa.preconditions = vec![ZenExpression("false".into())];
        }
        for den in [
            ActionDenial::Invisible,
            ActionDenial::Forbidden { reason: "d".into() },
        ] {
            bad(
                &mut pc,
                &cat,
                &ncall(&pa, "ACME", "pr", T25),
                &DenyAction(den),
                "action.target_not_found",
            );
        }
    }

    let ph = ConcHost(Arc::new((
        Mutex::default(),
        ts.clone(),
        Barrier::new(2),
        AtomicUsize::new(0),
    )));
    let pks: BTreeSet<_> = std::thread::scope(|s| {
        let hs = ["p1", "p2"].map(|sl| {
            let (mut h, a, c) = (ph.clone(), &a, &cat);
            s.spawn(move || {
                okey(commit_action(&mut h, c, &ncall(a, "ACME", sl, T25), &MatchKey).unwrap())
            })
        });
        hs.into_iter().map(|w| w.join().unwrap()).collect()
    });
    assert_eq!(
        pks,
        BTreeSet::from(["SO-ACME-2025-00001".into(), "SO-ACME-2025-00002".into()])
    );
    assert_eq!(ph.0.0.lock().unwrap().ledger.len(), 2);

    let mut laws: Vec<Value> = j(include_str!("../../../fixtures/law-ir/laws.json"));
    laws[0]["artifactId"] = json!("commerce.company.law");
    laws[0]["dependencies"][0]["artifactId"] = json!("commerce.NamedOrder.entity");
    laws[0]["payload"]["subject"] = json!(NAMED);
    laws[0]["payload"]["scope"] =
        json!({"root": {"kind": "entity", "id": NAMED}, "objectTypes": [NAMED]});
    laws[0]["payload"]["response"] =
        json!({"kind": "predicate", "expression": "self.company == ''"});
    let lvs: Vec<ArtifactEnvelope> = vec![jv(laws[0].clone())];
    let lcat = TypeCatalog::new(&ts).with_governing_laws(&lvs);
    let mut lc = new_cell()
        .with_types(ts.clone())
        .with_governing_laws(lvs.clone());
    assert!(
        seed_ns(&mut lc, &lcat, &[nseed(NAMED, 37)])
            .unwrap()
            .is_some()
    );
    assert_eq!(
        okey(ca(&mut lc, &lcat, &ncall(&a, "ACME", "rl", T25))),
        "SO-ACME-2025-00038"
    );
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
    let mut qreq = ocall(
        &qact,
        "uq",
        "0",
        json!({"name": "ORDER-1", "company": "ACME"}),
        json!([oadd("row-c")]),
    );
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
            let req = ocall(
                &a,
                "rf",
                "0",
                json!({"name": "ORDER-1", "company": "ACME"}),
                json!(rows),
            );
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
        &ocall(
            &act,
            "seed",
            "0",
            json!({"name": "ORDER-1", "company": "ACME"}),
            json!([oadd("row-a"), oadd("row-b")]),
        ),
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
    ca(
        &mut mc,
        &mcat,
        &ocall(
            &mact,
            "cm",
            "0",
            json!({"name": "ORDER-1", "company": "ACME"}),
            json!([]),
        ),
    );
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
        &ocall(
            &bact,
            "ts",
            "0",
            json!({"name": "ORDER-1", "company": "ACME"}),
            json!([]),
        ),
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
        let req = ocall(
            &act,
            "p",
            "0",
            json!({"name": "ORDER-1", "company": "ACME"}),
            json!([row]),
        );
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

fn sync_writer() -> SynchronousRule {
    let arts: Vec<Value> = j(include_str!("fixtures/action-writer.json"));
    let root = jv(arts
        .iter()
        .find(|a| a["artifactId"] == "example.atomic.writer.rule")
        .unwrap()["payload"]
        .clone());
    let db = norn_decisions::DecisionBinding {
        profile_id: "norn-zen/7".into(),
        environment_hash: "test".into(),
    };
    SynchronousRule::admit(
        ActionRuleRef {
            artifact_id: "example.atomic.writer.rule".into(),
            version: "1.0.0".into(),
        },
        &root,
        &BTreeMap::new(),
        db,
    )
    .unwrap()
}

#[test]
fn synchronous_rules_links_receipts_agreement_trace_intent_and_tombstones() {
    let env: Value = j(include_str!(
        "../../../registry/core/artifacts/party.Brand.entity.json"
    ));
    let vts: Value = j(include_str!(
        "../../../registry/core/artifacts/core.value_types.entity.json"
    ));
    let bts: Vec<ObjectTypeDef> = vec![
        jv(env["payload"]["objectType"].clone()),
        j(r#"{"name":"party.Organization"}"#),
    ];
    let pts: Vec<PropertyTypeDef> = jv(vts["payload"]["propertyTypes"].clone());
    let mut bp = base_act();
    bp["actionId"] = json!("party.brand.create");
    bp["preconditions"] = json!([]);
    bp["inputSchema"] = j(
        r#"{"type":"object","properties":{"brand_code":{"type":"string"},"display_name":{"type":"string"}},"required":["brand_code","display_name"],"additionalProperties":false}"#,
    );
    bp["outputSchema"] = bp["inputSchema"].clone();
    bp["writes"] = j(r#"[{"entityKind":"party.Brand","change":"created"}]"#);
    bp["effectProgram"] = j(
        r#"{"kind":"upsert_input_object","objectIdField":"brand_code","objectKind":"party.Brand","entityArtifactId":"party.Brand.entity","entityArtifactVersion":"0.1.0","writeMode":{"kind":"create_only"}}"#,
    );
    let ba: ActionRoot = jv(bp);
    let mut br = call(&ba, "BRAND-1", "bo");
    br.input = j(r#"{"brand_code":"BRAND-1","display_name":"Brand"}"#);
    let mut bc = new_cell()
        .with_types(bts.clone())
        .with_property_types(pts.clone());
    let e = commit_action(
        &mut bc,
        &TypeCatalog::new(&bts).with_property_types(&pts),
        &br,
        &AllowWithNamingSeries,
    )
    .unwrap_err();
    assert!(e.to_string().contains("required link `legal_entity`"));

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
        let mut c = new_cell();
        seed(&mut c, ORDER, "SO-1", "draft");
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

    let rules = [sync_writer()];
    let rcat = TypeCatalog::new(&defs).with_action_rules(&rules);
    let mut sact = approve_cmd("input.so_number");
    sact.synchronous_rule = Some(ActionRuleRef {
        artifact_id: "example.atomic.writer.rule".into(),
        version: "1.0.0".into(),
    });
    sact.writes.push(ActionWrite {
        entity_kind: QUOTE.into(),
        change: WriteChange::Created,
    });
    struct DenyQuote;
    impl ActionAuthorizer for DenyQuote {
        fn authorize(&self, r: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
            if r.target.object_type.as_str() == QUOTE {
                Err(ActionDenial::Forbidden { reason: "f".into() })
            } else {
                Ok(())
            }
        }
    }
    for actor in ["agent:a", "agent:ops"] {
        let mut c = new_cell();
        let o = seed(&mut c, ORDER, "SO-1", "draft");
        let mut req = call(&sact, "SO-1", "ar");
        req.actor = actor.into();
        ca(&mut c, &rcat, &req);
        assert_eq!(
            (
                c.ledger().len(),
                c.ledger().last().unwrap().written.len(),
                c.outbox().len()
            ),
            (2, 3, 1)
        );
        assert!(
            fact_value(&c, &o, "status") == Some("approved".into())
                && c.load(&fk(QUOTE, actor)).unwrap().exists()
        );
        assert!(matches!(ca(&mut c, &rcat, &req), AO::Replayed { .. }));
        req.scope.insert("orgId".into(), "diff".into());
        bad(
            &mut c,
            &rcat,
            &req,
            &AllowWithNamingSeries,
            "action.idempotency_conflict",
        );
        req.scope = demo_scope();
        let mut dc = new_cell();
        seed(&mut dc, ORDER, "SO-1", "draft");
        bad(&mut dc, &rcat, &req, &DenyQuote, "action.permission_denied");
        let mut uncov = sact.clone();
        uncov.writes.retain(|w| w.entity_kind == ORDER);
        bad(
            &mut dc,
            &rcat,
            &call(&uncov, "SO-1", "u"),
            &AllowWithNamingSeries,
            "core.txn.unchecked_writer",
        );
    }

    let mut rc = new_cell();
    seed(&mut rc, ORDER, "SO-1", "draft");
    let AO::Committed { mut record, .. } = ca(&mut rc, &cat, &call(&approve(), "SO-1", "rb"))
    else {
        unreachable!()
    };
    record.rule_binding = Some("a".repeat(64));
    let mut rv: JsonObject = jv(serde_json::to_value(&record).unwrap());
    assert_eq!(ACR::from_values(&rv), Some(record));
    rv.insert("ruleBinding".into(), JV::Null);
    assert_eq!(ACR::from_values(&rv).map(|r| r.rule_binding), Some(None));
    rv.insert("ruleBinding".into(), JV::Bool(true));
    assert!(ACR::from_values(&rv).is_none());

    let fref: AR<()> = norn_decisions::DecisionError::BudgetExhausted {
        limit: 10,
        used: 11,
    }
    .into();
    let flim = ResourceLimitProfile::norn_limits_v1().turn.fuel_units;
    assert!(matches!(fref, AR::ExpressionBudgetExceeded { limit } if limit == flim));
    assert_eq!(
        (fref.code(), fref.category()),
        ("action.expression_budget_exceeded", RC::Limit)
    );

    let mut lts = order_types();
    lts[0] = lts[1].clone();
    lts[0].name = OTN(ORDER.into());
    for (i, lk, t) in [(0, "quote", QUOTE), (1, "order", ORDER)] {
        lts[i].links.push(jv(
            json!({"id": lk, "target": t, "cardinality": {"to": "one", "from": "many"}}),
        ));
    }
    let lcat = TypeCatalog::new(&lts).with_action_rules(&rules);
    let mut la = approve();
    la.synchronous_rule = Some(ActionRuleRef {
        artifact_id: "example.atomic.writer.rule".into(),
        version: "1.0.0".into(),
    });
    la.writes.push(ActionWrite {
        entity_kind: QUOTE.into(),
        change: WriteChange::Created,
    });
    la.create_links = j(
        r#"[{"link":"quote","targetType":"commerce.Quote","targetIdField":"so_number"},{"source":{"objectType":"commerce.Quote","idField":"so_number"},"link":"order","targetType":"commerce.SalesOrder","targetIdField":"so_number"}]"#,
    );
    let mut lc = new_cell().with_types(lts.clone());
    let lo = seed(&mut lc, ORDER, "ABC", "draft");
    let mut lreq = call(&la, "ABC", "al");
    lreq.actor = "ABC".into();
    ca(&mut lc, &lcat, &lreq);
    let lq = fk(QUOTE, "ABC");
    assert!(
        lc.load_link(&LinkKey::new(lo.clone(), "quote", lq.clone()))
            .unwrap()
            .exists()
    );
    assert!(
        lc.load_link(&LinkKey::new(lq, "order", lo))
            .unwrap()
            .exists()
    );
    assert!(matches!(ca(&mut lc, &lcat, &lreq), AO::Replayed { .. }));
    let mut la2 = la.clone();
    la2.create_links[0].target_type = ORDER.into();
    let mut lref = new_cell().with_types(lts.clone());
    seed(&mut lref, ORDER, "ABC", "draft");
    let mut lreq2 = call(&la2, "ABC", "al2");
    lreq2.actor = "ABC".into();
    bad(
        &mut lref,
        &lcat,
        &lreq2,
        &AllowWithNamingSeries,
        "core.txn.unchecked_writer",
    );

    let mut too_many = approve();
    let cl = ActionCreateLink {
        source: None,
        link: "quote".into(),
        target_type: QUOTE.into(),
        target_id_field: "so_number".into(),
    };
    too_many.create_links = vec![cl; 17];
    assert_eq!(
        commit_action(
            &mut NoIo,
            &cat,
            &call(&too_many, "SO-1", "tm"),
            &AllowWithNamingSeries
        )
        .unwrap_err()
        .code(),
        "core.txn.unchecked_writer"
    );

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
        let db = DecisionBinding {
            profile_id: norn_expr::check::CHECKER_PROFILE.into(),
            environment_hash: "lr".into(),
        };
        let rs = [SynchronousRule::admit(
            aact.synchronous_rule.clone().unwrap(),
            &jv(r),
            &BTreeMap::new(),
            db,
        )
        .unwrap()];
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

    let ap = approve();
    let tr = TraceContext {
        trace_id: "trace-1".into(),
        intent_ref: Some("goal:1".into()),
        session_digest: Some(norn_ir::function::Digest(format!(
            "sha256:{}",
            "b".repeat(64)
        ))),
    };
    let mut tr_vals = None;
    for t in [None, Some(tr)] {
        let mut c = new_cell();
        seed(&mut c, ORDER, "SO-1", "draft");
        let mut req = call(&ap, "SO-1", "tr");
        req.trace = t.clone();
        let AO::Committed { record, .. } = ca(&mut c, &cat, &req) else {
            panic!()
        };
        let st = c
            .load(&fk(ACTION_CALL_TYPE, "commerce.sales_order.approve/tr"))
            .unwrap()
            .values
            .unwrap();
        assert_eq!(
            (
                record.trace.clone(),
                st.contains_key("trace"),
                ACR::from_values(&st)
            ),
            (t.clone(), t.is_some(), Some(record.clone()))
        );
        assert_eq!(ca(&mut c, &cat, &req), AO::Replayed { record });
        if let Some(mut ch) = t {
            ch.trace_id = "diff".into();
            for nxt in [Some(ch), None] {
                req.trace = nxt;
                bad(
                    &mut c,
                    &cat,
                    &req,
                    &AllowWithNamingSeries,
                    "action.idempotency_conflict",
                );
            }
            tr_vals = Some(st);
        }
    }
    for (id, int, dig) in [
        ("   ".into(), None, None),
        ("x".repeat(MAX_TRACE_ID_BYTES + 1), None, None),
        ("a\nb".into(), None, None),
        ("ok".into(), Some(" ".into()), None),
        (
            "ok".into(),
            Some("i".repeat(MAX_INTENT_REF_BYTES + 1)),
            None,
        ),
        ("ok".into(), None, Some("raw".into())),
        (
            "ok".into(),
            None,
            Some(format!("sha256:{}", "A".repeat(64))),
        ),
    ] {
        let mut r = call(&ap, "SO-1", "bt");
        r.trace = Some(TraceContext {
            trace_id: id,
            intent_ref: int,
            session_digest: dig.map(norn_ir::function::Digest),
        });
        assert_eq!(
            commit_action(&mut NoIo, &cat, &r, &AllowWithNamingSeries)
                .unwrap_err()
                .code(),
            "action.invalid_input"
        );
    }
    let mut cor = tr_vals.unwrap();
    cor.insert(
        "trace".into(),
        j(r#"{"traceId":"t","sessionDigest":"bad"}"#),
    );
    assert!(ACR::from_values(&cor).is_none());

    let mut sub_ts = order_types();
    sub_ts[0].properties.push(j(
        r#"{"id":"note","type":{"kind":"text"},"constraints":{"nullable":true}}"#,
    ));
    sub_ts.push(j(
        r#"{"name":"commerce.ReviewedOrder","extends":"commerce.SalesOrder"}"#,
    ));
    let (sub_cat, mut sub_c) = (
        TypeCatalog::new(&sub_ts),
        new_cell().with_types(sub_ts.clone()),
    );
    let conc = seed(&mut sub_c, "commerce.ReviewedOrder", "SO-sub", "draft");
    let mut bp2 = base_act();
    bp2["actionId"] = json!("commerce.bump");
    bp2["preconditions"] = json!([]);
    bp2["inputSchema"] = j(
        r#"{"type":"object","properties":{"so_number":{"type":"string"},"note":{"type":"string"}},"required":["so_number","note"],"additionalProperties":false}"#,
    );
    bp2["effectProgram"] = j(
        r#"{"kind":"upsert_input_object","objectIdField":"so_number","objectKind":"commerce.SalesOrder","entityArtifactId":"commerce.SalesOrder.entity","entityArtifactVersion":"0.1.0","writeMode":{"kind":"upsert"}}"#,
    );
    let b1: ActionRoot = jv(bp2.clone());
    let mut bc1 = call(&b1, "SO-sub", "b1");
    bc1.input = j(r#"{"so_number":"SO-sub","note":"ready"}"#);
    bc1.object_type = Some(OTN("commerce.ReviewedOrder".into()));
    let AO::Committed {
        target_version: v1, ..
    } = ca(&mut sub_c, &sub_cat, &bc1)
    else {
        panic!()
    };
    assert_eq!((v1, sub_c.load(&conc).unwrap().version), (FV(2), FV(2)));
    bp2["actionId"] = json!("commerce.noop");
    bp2["slice"] = j(
        r#"[{"name":"reviewed","objectType":"commerce.ReviewedOrder","key":{"property":{"from":"input","property":"so_number"}}}]"#,
    );
    bp2["preconditions"] = json!(["slice.reviewed.note == \"ready\""]);
    let b2: ActionRoot = jv(bp2);
    let mut bc2 = call(&b2, "SO-sub", "b2");
    bc2.input = j(r#"{"so_number":"SO-sub","note":"ready"}"#);
    bc2.object_type = Some(OTN(ORDER.into()));
    let AO::Committed {
        target_version: v2, ..
    } = commit_action(&mut sub_c, &sub_cat, &bc2, &AllowAll).unwrap()
    else {
        panic!()
    };
    assert_eq!((v2, sub_c.load(&conc).unwrap().version), (FV(3), FV(3)));
    assert!(matches!(
        commit_action(&mut sub_c, &sub_cat, &bc2, &AllowAll).unwrap(),
        AO::Replayed { .. }
    ));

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
    let mut ic = new_cell();
    let itgt = seed(&mut ic, ORDER, "SO-1", "draft");
    let iact = approve_cmd("input.so_number");
    let gr = call(&iact, "SO-1", "a1");
    let dig = idig(&ic, &cat, &gr);
    assert!(dig.is_some() && ic.ledger().len() == 1);
    let mut o1 = gr.clone();
    o1.approved_intent = dig.clone();
    o1.turn.id = "other".into();
    bad(
        &mut ic,
        &cat,
        &o1,
        &AllowWithNamingSeries,
        "action.approved_intent_changed",
    );
    ic.commit(put_commit(
        itgt,
        FV(1),
        j(r#"{"so_number":"SO-1","status":"draft"}"#),
    ))
    .unwrap();
    let mut o2 = gr.clone();
    o2.approved_intent = dig.clone();
    bad(
        &mut ic,
        &cat,
        &o2,
        &AllowWithNamingSeries,
        "action.approved_intent_changed",
    );
    let reg = idig(&ic, &cat, &gr);
    assert!(reg.is_some() && reg != dig);
    let mut o3 = gr;
    o3.approved_intent = reg;
    assert!(matches!(ca(&mut ic, &cat, &o3), AO::Committed { .. }));

    let mut uc = new_cell();
    seed(&mut uc, ORDER, "SO-1", "draft");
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
    bad(
        &mut uc,
        &cat,
        &decomp,
        &AllowWithNamingSeries,
        "action.approved_intent_changed",
    );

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
    let oreq = ocall(
        &oa,
        "kot",
        "0",
        json!({"name": "ORDER-1", "company": "ACME"}),
        json!([oadd("R1")]),
    );
    assert!(matches!(
        commit_action(&mut oc, &ocat, &oreq, &AllowWithNamingSeries),
        Err(AR::TargetNotFound)
    ));
}
