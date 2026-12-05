#![cfg(feature = "native")]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]
//! Native SQLite integration coverage for atomic parent and ordered child-row action commits.

use super::{common, quantity_support as qs};
use norn_cell::{CellError, SqliteCell};
use norn_ir::{ActionRoot, ObjectTypeDef, ResourceLimitProfile};
use norn_kernel::cell_host::{FactKey, FactState, JsonObject, JsonValue, LinkKey, LinkState};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallRecord,
    ActionDenial, ActionOutcome, ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal,
    BoundedFact, CellCommit, CellHost, CommitError, CommitReceipt, DecisionRefusal, DecisionTurn,
    DueTimer, EnvelopeLimits, FactEvent, FactExpectation, FactMutation, FactVersion, FactWrite,
    LinkMutation, LinkReadTarget, LinkWrite, LogicalTime, Observed, OwnedRowsCommitProof,
    Performed, TypeCatalog, World, commit_action, commit_action_with_limits,
    commit_action_with_preparation, owned_rows_manifest_key, prepare_action_input_for_call,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, from_str, from_value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const PARENT: &str = "test.Order";
const CHILD: &str = "test.OrderLine";
const COL: &str = "lines";
const GUARD: &str = "test.RowGuard";
const FLAG: &str = "test.RowFlag";
type NativeCell = SqliteCell<FactEvent, JsonObject, JsonObject>;

const BASE_DEFS: &str = r#"[{"name":"test.Order","properties":[{"id":"title","type":{"kind":"text"}}],"links":[{"id":"lines","target":"test.OrderLine","cardinality":{"to":"many","from":"one"},"inverse":"parent"}],"ownedCollections":[{"id":"lines","childType":"test.OrderLine","rowIdProperty":"row_id","orderingKey":"idx","cascadeOnParentDelete":true,"maxRows":2}]},{"name":"test.OrderLine","properties":[{"id":"row_id","type":{"kind":"text"}},{"id":"idx","type":{"kind":"integer"}},{"id":"label","type":{"kind":"text"}},{"id":"quantity","type":{"kind":"integer"}},{"id":"double_quantity","type":{"kind":"integer"}}]},{"name":"norn.OwnedRows","properties":[{"id":"parentType","type":{"kind":"text"}},{"id":"parentKey","type":{"kind":"text"}},{"id":"collectionId","type":{"kind":"text"}},{"id":"rowIds","type":{"kind":"json-ext"}}]}]"#;
const GUARD_DEFS: &str = r#"[{"name":"test.RowGuard","properties":[{"id":"active","type":{"kind":"boolean"}},{"id":"notes","type":{"kind":"text"},"constraints":{"nullable":true}}],"links":[{"id":"flags","target":"test.RowFlag","cardinality":{"to":"many","from":"one"}}]},{"name":"test.RowFlag","properties":[{"id":"label","type":{"kind":"text"}}]}]"#;
const INPUT_SCHEMA: &str = r#"{"type":"object","properties":{"parentId":{"type":"string"},"parentValues":{"type":["null","boolean","number","string","array","object"]},"parentVersion":{"type":"string"},"rowOps":{"type":["null","boolean","number","string","array","object"]},"deleteParent":{"type":"boolean"}},"required":["parentId","parentValues","parentVersion","rowOps"],"additionalProperties":false}"#;
const QTY_VERS: &str = r#"{"type":"array","items":{"type":"object","properties":{"account":{"type":"string"},"unit":{"type":"string"},"layer":{"type":"string"},"version":{"type":"integer"}},"required":["account","unit","layer","version"],"additionalProperties":false}}"#;
const QTY_EFF: &str = r#"{"ledgerId":"stock","balanceVersionsField":"versions","operation":{"kind":"reserve","reservationIdField":"reservation","templateId":"ship","parameters":{"q":{"field":"amount","scale":0}},"ttlMs":10000}}"#;

#[rustfmt::skip]
mod h {
    use super::*;
    pub fn dec<T: DeserializeOwned>(v: Value) -> T { from_value(v).expect("d") }
    pub fn parse<T: DeserializeOwned>(s: &str) -> T { from_str(s).expect("p") }
    pub fn pk() -> FactKey { FactKey::new(PARENT, "order-1") }
    pub fn rk(id: &str) -> FactKey { FactKey::new(CHILD, id) }
    pub fn lk(id: &str) -> LinkKey { LinkKey::new(pk(), COL, rk(id)) }
    pub fn gk() -> FactKey { FactKey::new(GUARD, "guard-1") }
    pub fn mk() -> FactKey { owned_rows_manifest_key(&pk(), COL).expect("mk") }
    pub fn sv(s: &str) -> JsonValue { JsonValue::String(s.into()) }
    pub fn big_lim() -> EnvelopeLimits { EnvelopeLimits { max_output_bytes: 2 * 1024 * 1024, ..EnvelopeLimits::V1 } }
    pub fn fw(key: FactKey, v: u64, vals: Value) -> FactWrite { FactWrite { key, expected: FactVersion(v), mutation: FactMutation::Put { values: dec(vals) } } }
    pub fn put(c: &mut NativeCell, k: FactKey, v: u64, vals: Value) { c.commit(CellCommit { writes: vec![fw(k, v, vals)], ..CellCommit::default() }).expect("w"); }
    pub fn tag(r: &Result<ActionOutcome, ActionRefusal<CellError>>) -> &'static str { match r { Ok(ActionOutcome::Committed { .. }) => "committed", Ok(ActionOutcome::Replayed { .. }) => "replayed", Err(e) => e.code() } }
    pub fn inp(pv: &str, t: Option<&str>, ops: &[Value]) -> Value { json!({"parentId":"order-1","parentValues":t.map_or_else(|| json!({}), |s| json!({"title":s})),"parentVersion":pv,"rowOps":ops}) }
    pub fn del_i(pv: &str) -> Value { json!({"parentId":"order-1","parentValues":{},"parentVersion":pv,"rowOps":[],"deleteParent":true}) }
    pub fn add(id: &str, lbl: &str, qty: i64) -> Value { json!({"collection":COL,"op":"add","rowId":id,"expectedVersion":"0","values":{"label":lbl,"quantity":qty}}) }
    #[allow(clippy::needless_pass_by_value, reason = "concise test helper")]
    pub fn upd(id: &str, v: &str, vals: Value) -> Value { json!({"collection":COL,"op":"update","rowId":id,"expectedVersion":v,"values":vals}) }
    pub fn rem(id: &str, v: &str) -> Value { json!({"collection":COL,"op":"remove","rowId":id,"expectedVersion":v}) }
    pub fn reord(ids: &[(&str, &str)]) -> Value { json!({"collection":COL,"op":"reorder","rowIds":ids.iter().map(|(id, v)| json!({"rowId":id,"expectedVersion":v})).collect::<Vec<_>>()}) }
}
use h::*;

struct Allow;
impl ActionAuthorizer for Allow {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

#[rustfmt::skip]
fn defs(max: u64, flags: &str, lp: Option<&str>) -> Vec<ObjectTypeDef> {
    let mut raw: Vec<Value> = parse(BASE_DEFS);
    raw[0]["ownedCollections"][0]["maxRows"] = json!(max);
    if let Some(p) = lp { raw[0]["links"][0]["properties"] = json!([{"id":"tracking","type":{"kind":"text"},"default":p}]); }
    let cp = raw[1]["properties"].as_array_mut().expect("p");
    if flags.contains("qdef") { cp[3]["default"] = json!("5"); }
    if flags.contains("didx") { cp.push(parse(r#"{"id":"derived_idx","type":{"kind":"integer"}}"#)); }
    if flags.contains("dec") { for i in [4, 5] { cp[i]["type"] = parse(r#"{"kind":"decimal","scale":0}"#); } }
    if flags.contains("lc") {
        let alt = flags.contains("alt");
        let vals = if alt { json!([{"value":"draft"},{"value":"alternate"},{"value":"done"}]) } else { json!([{"value":"draft"},{"value":"done"}]) };
        cp.push(json!({"id":"status","type":{"kind":"enum","values":vals},"default":"draft"}));
        let init = if alt { json!(["draft","alternate"]) } else { json!(["draft"]) };
        raw[1]["lifecycles"] = json!([{"property":"status","initial":init,"terminal":["done"],"transitions":[{"id":"finish","from":["draft"],"to":"done"}]}]);
    }
    let ac_p: Vec<_> = "actionId actionArtifactId actionVersion effectKind object input effectiveInput derivedValues preconditionOutcomes actor turn transition from to rowOperations".split_ascii_whitespace().map(|id| json!({"id":id,"type":{"kind":"json-ext"},"constraints":{"nullable":true}})).collect();
    let mut out: Vec<ObjectTypeDef> = raw.into_iter().map(dec).collect();
    out.push(dec(json!({"name":ACTION_CALL_TYPE,"properties":ac_p})));
    if flags.contains("grd") { out.extend(parse::<Vec<ObjectTypeDef>>(GUARD_DEFS)); }
    out
}

#[rustfmt::skip]
fn act(id: &str, guard: &str, derive: &Value) -> ActionRoot {
    let f = common::fixtures().join("ir/commerce-sales-order-submit-invoice.action.json");
    let mut p = parse::<Value>(&std::fs::read_to_string(f).expect("r"))["payload"].clone();
    p["actionId"] = json!(id); p["inputSchema"] = parse(INPUT_SCHEMA); p["preconditions"] = json!([]);
    p["writes"] = json!([PARENT, CHILD].into_iter().flat_map(|e| ["created", "modified", "deleted"].map(|c| json!({"entityKind":e,"change":c}))).collect::<Vec<_>>());
    p["effectProgram"] = json!({"kind":"mutate_parent_with_rows","objectIdField":"parentId","objectKind":PARENT,"entityArtifactId":"test.Order.entity","entityArtifactVersion":"1.0.0","parentValuesField":"parentValues","parentVersionField":"parentVersion","rowOpsField":"rowOps","parentDeleteField":"deleteParent","collections":[{"id":COL,"preconditions":[guard],"derive":derive}]});
    dec(p)
}
fn base_act() -> ActionRoot {
    act(
        "test.order.edit",
        "self.quantity > 0",
        &json!({"double_quantity":"self.quantity * 2"}),
    )
}
#[rustfmt::skip]
fn call<'a>(a: &'a ActionRoot, key: &str, input: Value) -> ActionCall<'a> {
    ActionCall { action: a, action_artifact_id: "test.Order.edit.action", action_version: "1.0.0", scope: BTreeMap::from([("orgId".into(), "org_demo".into()), ("environmentId".into(), "dev".into())]), actor: "test:operator".into(), approved_intent: None, input: dec(input), idempotency_key: key.into(), object_type: None, trace: None, turn: DecisionTurn { id: format!("turn-{key}"), now: LogicalTime::from_millis(1_000), world: World::Main, consumes: None } }
}

struct Env {
    defs: Vec<ObjectTypeDef>,
    act: ActionRoot,
    cell: NativeCell,
}
#[rustfmt::skip]
#[allow(clippy::result_large_err, reason = "test helper")]
impl Env {
    fn new(defs: Vec<ObjectTypeDef>, act: ActionRoot) -> Self { Self { cell: NativeCell::open_in_memory(common::model_of(&defs), "org_demo/dev", |c| c.payload.clone()).expect("o"), defs, act } }
    fn base() -> Self { Self::new(defs(2, "", None), base_act()) }
    fn go(&mut self, k: &str, i: Value) -> Result<ActionOutcome, ActionRefusal<CellError>> { commit_action(&mut self.cell, &TypeCatalog::new(self.defs.iter().take(2)), &call(&self.act, k, i), &Allow) }
    fn lim(&mut self, k: &str, i: Value, l: &EnvelopeLimits) -> Result<ActionOutcome, ActionRefusal<CellError>> { commit_action_with_limits(&mut self.cell, &TypeCatalog::new(self.defs.iter().take(2)), &call(&self.act, k, i), &Allow, l) }
    fn run(&mut self, k: &str, pv: &str, t: Option<&str>, ops: &[Value]) -> Result<ActionOutcome, ActionRefusal<CellError>> { self.go(k, inp(pv, t, ops)) }
    fn ok(&mut self, k: &str, pv: &str, t: Option<&str>, ops: &[Value]) -> ActionOutcome { self.run(k, pv, t, ops).expect("ok") }
    fn big(&mut self, k: &str, pv: &str, t: Option<&str>, ops: &[Value]) -> Result<ActionOutcome, ActionRefusal<CellError>> { self.lim(k, inp(pv, t, ops), &big_lim()) }
    fn seed(&mut self) { self.ok("seed", "0", Some("initial"), &[add("row-a", "A", 1), add("row-b", "B", 2)]); }
    fn commits(&self) -> usize { self.cell.commits().expect("l").len() }
    fn val(&self, k: &FactKey) -> JsonObject { self.cell.load(k).expect("f").values.expect("v") }
    fn absent(&self, k: &FactKey) -> bool { self.cell.load(k).expect("f").values.is_none() }
    fn chk(&self, pv: u64, title: &str, rows: &[(&str, u64, i64, &str, i64)]) {
        let p = self.cell.load(&pk()).expect("p");
        assert_eq!((p.version.0, p.values.as_ref().and_then(|m| m.get("title"))), (pv, Some(&sv(title))));
        let ids: Vec<_> = rows.iter().map(|(id, ..)| *id).collect();
        assert_eq!(self.val(&mk()).get("rowIds"), Some(&dec(json!(ids))));
        for &(id, v, idx, lbl, qty) in rows {
            let r = self.cell.load(&rk(id)).expect("r");
            let m = r.values.expect("v");
            assert_eq!(r.version.0, v);
            for (k, ev) in [("row_id", json!(id)), ("idx", json!(idx)), ("label", json!(lbl)), ("quantity", json!(qty)), ("double_quantity", json!(qty.saturating_mul(2)))] { assert_eq!(m.get(k), Some(&dec(ev))); }
        }
    }
}

enum Hook {
    Race {
        raced: bool,
        revoke: Option<Arc<AtomicBool>>,
    },
    ExtraRead,
    ExtraEvent,
    DropFact,
    DropLink,
    FactRace,
    LinkRace,
}
struct HookHost {
    cell: NativeCell,
    hook: Hook,
}
#[rustfmt::skip]
impl CellHost for HookHost {
    type Event = FactEvent; type Command = JsonObject; type Input = JsonObject; type Error = CellError;
    fn load(&self, k: &FactKey) -> Result<FactState, CellError> { self.cell.load(k) }
    fn load_bounded(&self, k: &FactKey, mb: u64) -> Result<Option<BoundedFact>, CellError> { self.cell.load_bounded(k, mb) }
    fn load_link(&self, k: &LinkKey) -> Result<LinkState, CellError> { self.cell.load_link(k) }
    fn read_link_targets(&self, s: &FactKey, l: &str, mt: usize, mb: u64) -> Result<Option<Vec<LinkReadTarget>>, CellError> { self.cell.read_link_targets(s, l, mt, mb) }
    fn commit(&mut self, c: CellCommit<FactEvent, JsonObject, JsonObject>) -> Result<CommitReceipt, CommitError<CellError>> { self.cell.commit(c) }
    fn perform(&mut self) -> Result<Option<Performed<JsonObject>>, CellError> { self.cell.perform() }
    fn observe(&mut self) -> Result<Option<Observed<JsonObject>>, CellError> { self.cell.observe() }
    fn clock(&mut self) -> Result<Option<DueTimer<JsonObject>>, CellError> { self.cell.clock() }
    fn publish(&mut self, r: &CommitReceipt) -> Result<(), CellError> { self.cell.publish(r) }
    #[expect(clippy::unwrap_in_result, reason = "test fixture")]
    fn commit_owned_rows(&mut self, mut c: CellCommit<FactEvent, JsonObject, JsonObject>, p: OwnedRowsCommitProof) -> Result<CommitReceipt, CommitError<CellError>> {
        if let Hook::Race { raced, revoke } = &mut self.hook {
            let pw = c.writes.iter().find(|w| w.key.object_type.as_str() == PARENT).expect("p");
            let (key, expected, sim) = (pw.key.clone(), pw.expected, !*raced);
            *raced = true;
            let rec = self.cell.commit_owned_rows(c, p)?;
            if sim {
                if let Some(a) = revoke { a.store(false, Ordering::SeqCst); }
                return Err(CommitError::Conflict { key, expected, current: FactVersion(expected.0.saturating_add(1)) });
            }
            return Ok(rec);
        }
        assert!(c.reads.iter().any(|r| r.key == gk()) && c.link_reads.len() == 1);
        match self.hook {
            Hook::ExtraEvent => c.events.push(FactEvent::CommandEnqueued { command_id: "pa".into(), generation: 0, idempotency_key: "pa".into(), action_call: "aud".into(), payload: JsonObject::new() }),
            Hook::ExtraRead => c.reads.push(FactExpectation { key: FactKey::new(FLAG, "abs"), expected: FactVersion::ABSENT }),
            Hook::DropFact => c.reads.retain(|r| r.key != gk()),
            Hook::DropLink => c.link_reads.clear(),
            Hook::FactRace => put(&mut self.cell, gk(), 1, json!({"active":false})),
            Hook::LinkRace => {
                let fk = FactKey::new(FLAG, "flag-1");
                let l = LinkWrite { key: LinkKey::new(gk(), "flags", fk.clone()), expected: FactVersion::ABSENT, mutation: LinkMutation::Add { values: JsonObject::new() } };
                self.cell.commit(CellCommit { writes: vec![fw(fk, 0, json!({"label":"b"}))], links: vec![l], ..CellCommit::default() }).expect("r");
            }
            Hook::Race { .. } => unreachable!(),
        }
        self.cell.commit_owned_rows(c, p)
    }
}

struct Policy {
    deny: Option<&'static str>,
    flag: Option<Arc<AtomicBool>>,
    g: std::cell::Cell<usize>,
    f: std::cell::Cell<usize>,
    prep: bool,
}
#[rustfmt::skip]
impl Policy {
    fn child(deny: Option<&'static str>, flag: Option<Arc<AtomicBool>>) -> Self { Self { deny, flag, g: 0.into(), f: 0.into(), prep: false } }
    fn prep() -> Self { Self { deny: None, flag: None, g: 0.into(), f: 0.into(), prep: true } }
}
#[rustfmt::skip]
impl ActionAuthorizer for Policy {
    fn authorize(&self, r: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if self.prep { assert_eq!((r.input.get("parentId"), r.input.get("guardId")), (Some(&sv("order-1")), Some(&sv("guard-1")))); return Ok(()); }
        let lbl = self.deny.is_some_and(|l| r.target_values.and_then(|v| v.get("label")) == Some(&sv(l)));
        let rev = self.flag.as_ref().is_some_and(|a| !a.load(Ordering::SeqCst));
        if r.target.object_type.as_str() == CHILD && (lbl || rev) { Err(ActionDenial::Forbidden { reason: "denied".into() }) } else { Ok(()) }
    }
    fn authorize_read(&self, r: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if self.prep { assert_eq!(r.input.get("guardId"), Some(&sv("guard-1"))); match r.target.object_type.as_str() { GUARD => self.g.set(self.g.get().saturating_add(1)), FLAG => self.f.set(self.f.get().saturating_add(1)), _ => {} } }
        Ok(())
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> { Ok(()) }
}

#[test]
fn owned_row_finalization_quantity_reorder_and_cas_race() {
    let mut decl = base_act();
    let mut sch: Value = parse(INPUT_SCHEMA);
    sch["properties"]["versions"] = parse(QTY_VERS);
    sch["properties"]["reservation"] = json!({"type":"string"});
    sch["properties"]["amount"] = json!({"type":"string"});
    decl.input_schema = dec(sch);
    decl.quantity_effect = Some(parse(QTY_EFF));
    for amt in [5, 150] {
        let mut x = Env::new(defs(2, "", None), decl.clone());
        x.cell.commit_quantity(&qs::define(), "define").expect("d");
        let mut f = qs::post(1, "fund", "fund", 100);
        f.balance_versions = x
            .cell
            .store()
            .read()
            .quantity_balance_versions("main", &f)
            .expect("v");
        x.cell.commit_quantity(&f, "fund").expect("f");
        let rsv = qs::reserve(2, "hold", amt, 11000);
        let vers = x
            .cell
            .store()
            .read()
            .quantity_balance_versions("main", &rsv)
            .expect("v");
        let mut i = inp("0", Some("with hold"), &[add("row-a", "first", 5)]);
        i["versions"] = serde_json::to_value(&vers).expect("s");
        i["reservation"] = json!("hold");
        i["amount"] = json!(amt.to_string());
        let out = x.go("hold", i.clone());
        let rd = x.cell.store().read();
        let qv = rd.quantity_version("main", "stock").expect("v");
        let hold = rd
            .quantity_reservation("main", "stock", "hold")
            .expect("r")
            .is_some();
        if amt == 5 {
            assert_eq!((tag(&out), hold, qv), ("committed", true, 3));
            x.chk(1, "with hold", &[("row-a", 1, 1, "first", 5)]);
            assert_eq!(tag(&x.go("hold", i)), "replayed");
        } else {
            assert!(out.is_err() && !hold && qv == 2);
            assert!([pk(), rk("row-a"), mk()].iter().all(|k| x.absent(k)));
        }
    }
}

#[test]
fn owned_row_finalization_reorder_and_cas_race() {
    let mut x = Env::base();
    let ops = [add("row-a", "A", 1), add("row-b", "B", 2)];
    let ActionOutcome::Committed {
        receipt, record, ..
    } = x.ok("ca", "0", Some("initial"), &ops)
    else {
        panic!("c")
    };
    assert_eq!((x.commits(), receipt.linked.len()), (1, 2));
    assert_eq!(
        serde_json::to_value(&record).expect("s")["rowOperations"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    assert!(
        [pk(), rk("row-a"), rk("row-b"), mk()]
            .iter()
            .all(|k| receipt.written.iter().any(|w| &w.key == k))
    );
    x.chk(
        1,
        "initial",
        &[("row-a", 1, 1, "A", 1), ("row-b", 1, 2, "B", 2)],
    );
    assert!(
        ["row-a", "row-b"]
            .iter()
            .all(|id| x.cell.load_link(&lk(id)).expect("l").exists())
    );
    x.ok(
        "re",
        "1",
        Some("reordered"),
        &[reord(&[("row-b", "1"), ("row-a", "1")])],
    );
    x.chk(
        2,
        "reordered",
        &[("row-b", 2, 1, "B", 2), ("row-a", 2, 2, "A", 1)],
    );

    let (d, a) = (defs(2, "", None), base_act());
    let (ct, ri) = (
        TypeCatalog::new(d.iter().take(2)),
        inp("0", Some("once"), &[add("race-row", "R", 3)]),
    );
    for rev in [false, true] {
        let auth = Arc::new(AtomicBool::new(true));
        let hook = Hook::Race {
            raced: false,
            revoke: rev.then(|| Arc::clone(&auth)),
        };
        let mut h = HookHost {
            cell: Env::new(d.clone(), a.clone()).cell,
            hook,
        };
        let az = Policy::child(None, rev.then_some(auth));
        let res = commit_action(&mut h, &ct, &call(&a, "race", ri.clone()), &az);
        assert_eq!(h.cell.commits().expect("l").len(), 1);
        assert_eq!(
            tag(&res),
            if rev {
                "action.permission_denied"
            } else {
                "replayed"
            }
        );
    }
}

#[test]
fn row_derivations_defaults_and_lifecycle_invariants() {
    let mut x = Env::new(defs(2, "didx qdef lc", None), base_act());
    let add_def = json!({"collection":COL,"op":"add","rowId":"row-a","expectedVersion":"0","values":{"label":"A"}});
    let miss = x
        .run(
            "miss",
            "0",
            Some("req"),
            &[add_def.clone(), add("row-b", "B", 2)],
        )
        .expect_err("e");
    assert!(
        matches!(miss, ActionRefusal::Decision(DecisionRefusal::Host(CellError::MissingValue { ref owner, ref property })) if owner == CHILD && property == "derived_idx")
    );
    assert_eq!((x.commits(), x.absent(&pk())), (0, true));

    let der = json!({"double_quantity":"self.quantity * 2","derived_idx":"self.idx"});
    x.act = act(
        "test.order.edit.lc",
        "self.status == \"draft\" and self.quantity > 0",
        &der,
    );
    x.ok("add", "0", Some("ok"), &[add_def, add("row-b", "B", 2)]);
    x.chk(1, "ok", &[("row-a", 1, 1, "A", 5), ("row-b", 1, 2, "B", 2)]);
    assert_eq!(x.val(&rk("row-a")).get("status"), Some(&sv("draft")));
    assert_eq!(x.val(&rk("row-a")).get("derived_idx"), Some(&dec(json!(1))));

    x.ok(
        "ur",
        "1",
        Some("re"),
        &[
            upd("row-a", "1", json!({"quantity":3})),
            reord(&[("row-b", "1"), ("row-a", "1")]),
        ],
    );
    x.chk(2, "re", &[("row-b", 2, 1, "B", 2), ("row-a", 2, 2, "A", 3)]);
    assert_eq!(x.val(&rk("row-b")).get("derived_idx"), Some(&dec(json!(1))));
    assert_eq!(x.val(&rk("row-a")).get("derived_idx"), Some(&dec(json!(2))));

    x.ok("rm", "2", Some("rm"), &[rem("row-b", "2")]);
    assert!(x.absent(&rk("row-b")));
    assert_eq!(x.val(&rk("row-a")).get("derived_idx"), Some(&dec(json!(1))));
    x.chk(3, "rm", &[("row-a", 3, 1, "A", 3)]);

    let (md, da) = (
        defs(2, "didx qdef lc alt", None),
        act("test.order.edit", "self.quantity > 0", &der),
    );
    for st in [Some("draft"), Some("alternate"), Some("done"), None] {
        let mut mx = Env::new(md.clone(), da.clone());
        let mut op = add("row-a", "c", 1);
        if let Some(s) = st {
            op["values"]["status"] = json!(s);
        }
        let res = mx.run("raw", "0", Some("no"), &[op]);
        if st.is_some() {
            assert_eq!(tag(&res), "action.invalid_input");
            assert_eq!(mx.commits(), 0);
        } else {
            res.expect("d");
            assert_eq!(mx.val(&rk("row-a")).get("status"), Some(&sv("draft")));
        }
    }

    let cder = json!({"derived_idx":"self.idx","double_quantity":"self.derived_idx * 2"});
    let mut cx = Env::new(
        defs(2, "didx dec", None),
        act("test.order.chain", "true", &cder),
    );
    assert_eq!(
        tag(&cx.run("ch", "0", Some("i"), &[add("row-a", "A", 1)])),
        "decision.invalid_output"
    );
    assert!(cx.commits() == 0 && cx.absent(&rk("row-a")));
}

#[test]
fn budgets_atomicity_cas_guards_and_delete_markers() {
    let mut x = Env::base();
    let pid = "p".repeat(norn_ir::identifier_limits::MAX_OBJECT_KEY_BYTES);
    let mkey = owned_rows_manifest_key(&FactKey::new(PARENT, pid.clone()), COL).expect("mk");
    assert!(mkey.key.len() <= norn_ir::identifier_limits::MAX_OBJECT_KEY_BYTES);
    let mut mi = inp("0", Some("big"), &[add("row-lp", "l", 1)]);
    mi["parentId"] = json!(pid);
    x.go("big-id", mi).expect("b");
    assert_eq!(x.val(&mkey).get("parentKey"), Some(&sv(&pid)));

    let mut x = Env::base();
    let init = "p".repeat(110 * 1024);
    x.big("s", "0", Some(&init), &[add("lr", &init, 1)])
        .expect("s");
    let big_u = upd("lr", "1", json!({"label":"q".repeat(110 * 1024)}));
    assert!(x.big("u", "1", None, &[big_u]).is_err());
    assert_eq!(x.commits(), 1);
    assert!(x.absent(&FactKey::new(ACTION_CALL_TYPE, "test.order.edit/u")));

    for (sz, ok) in [(240 * 1024, true), (260 * 1024, false)] {
        let pay = "x".repeat(sz);
        let mut lx = Env::new(defs(2, "", Some(&pay)), base_act());
        lx.big("s", "0", Some("init"), &[add("row-a", "init", 1)])
            .expect("s");
        let lb = lx.cell.load_link(&lk("row-a")).expect("lk");
        assert_eq!(
            lb.values.as_ref().and_then(|v| v.get("tracking")),
            Some(&sv(&pay))
        );
        let res = lx.big("u", "1", None, &[upd("row-a", "1", json!({"label":"upd"}))]);
        if ok {
            res.expect("ok");
            lx.chk(2, "init", &[("row-a", 2, 1, "upd", 1)]);
        } else {
            assert_eq!(tag(&res), "decision.invalid_output");
            assert_eq!(lx.commits(), 1);
            assert_eq!(lx.cell.load_link(&lk("row-a")).expect("lk"), lb);
        }
    }
    for (mb, lbl) in [
        (
            EnvelopeLimits::default().max_output_bytes,
            "x".repeat(40_000),
        ),
        (1, "small".into()),
    ] {
        let mut ux = Env::base();
        let l = EnvelopeLimits {
            max_output_bytes: mb,
            ..EnvelopeLimits::default()
        };
        let res = ux.lim("o", inp("0", Some("n"), &[add("row-a", &lbl, 1)]), &l);
        assert_eq!(
            (tag(&res), ux.commits()),
            ("action.input_bound_exceeded", 0)
        );
    }

    let deny = Policy::child(Some("blocked"), None);
    let allow: &dyn ActionAuthorizer = &Allow;
    for (qty, az, den) in [(0_i64, allow, false), (0, &deny, true), (2, &deny, true)] {
        let mut x = Env::base();
        let ct = TypeCatalog::new(x.defs.iter().take(2));
        let i = inp(
            "0",
            Some("rb"),
            &[add("good", "v", 1), add("blk", "blocked", qty)],
        );
        let r = commit_action(&mut x.cell, &ct, &call(&x.act, "rc", i), az);
        assert_eq!(
            (tag(&r) == "action.permission_denied", x.commits()),
            (den, 0)
        );
        assert!(
            [pk(), mk(), rk("good"), rk("blk")]
                .iter()
                .all(|k| x.absent(k))
        );
    }
}

#[test]
fn cas_guards_replay_and_delete_markers() {
    let mut x = Env::base();
    x.seed();
    let roi = inp(
        "1",
        None,
        &[upd("row-a", "1", json!({"label":"A ro","quantity":3}))],
    );
    let ActionOutcome::Committed { record, .. } = x.go("ro", roi.clone()).expect("ro") else {
        panic!("c")
    };
    x.chk(
        2,
        "initial",
        &[("row-a", 2, 1, "A ro", 3), ("row-b", 1, 2, "B", 2)],
    );
    #[rustfmt::skip]
    let bads = [("sp", inp("1", Some("s"), &[])), ("sr", inp("2", Some("s"), &[upd("row-a", "1", json!({"label":"n","quantity":4}))])), ("op", inp("1", None, &[upd("row-b", "1", json!({"label":"n","quantity":2}))])), ("zq", inp("2", Some("n"), &[upd("row-a", "2", json!({"label":"n","quantity":0}))]))];
    for (k, bi) in bads {
        assert!(x.go(k, bi).is_err() && x.commits() == 2);
    }
    let ActionOutcome::Replayed { record: rep } = x.go("ro", roi).expect("r") else {
        panic!("rep")
    };
    assert_eq!(
        serde_json::to_value(&rep).expect("s")["rowOperations"],
        serde_json::to_value(&record).expect("s")["rowOperations"]
    );
    x.act = act(
        "test.order.rdel",
        "self.quantity < 0",
        &json!({"double_quantity":"self.quantity * 2"}),
    );
    let img = x.cell.store().image().expect("i");
    assert!(
        x.go("cf", del_i("2"))
            .expect_err("e")
            .to_string()
            .contains("self.quantity < 0")
    );
    assert_eq!(x.cell.store().image().expect("i"), img);

    #[rustfmt::skip]
    let dms = [(None, true), (Some(json!(false)), true), (Some(Value::Null), false), (Some(json!("false")), false), (Some(json!(0)), false), (Some(json!([])), false), (Some(json!({})), false)];
    for (dm, ok) in dms {
        let mut mx = Env::base();
        let mut i = inp("0", Some("ok"), &[add("row-a", "A", 2)]);
        if let Some(m) = dm {
            i["deleteParent"] = m;
        }
        if ok {
            mx.go("od", i).expect("o");
            mx.chk(1, "ok", &[("row-a", 1, 1, "A", 2)]);
        } else {
            assert_eq!(
                (tag(&mx.go("bd", i)), mx.commits()),
                ("action.invalid_input", 0)
            );
        }
    }
}

#[test]
fn collection_bounds_cascade_reorder_and_mixed_ops() {
    let mut x = Env::base();
    let three = [
        add("row-a", "A", 1),
        add("row-b", "B", 2),
        add("row-c", "C", 3),
    ];
    assert!(x.run("ob", "0", Some("3"), &three).is_err() && x.commits() == 0);
    x.seed();
    let mx = [
        upd("row-a", "1", json!({"label":"A upd","quantity":3})),
        rem("row-b", "1"),
        add("row-c", "C", 4),
        reord(&[("row-c", "0"), ("row-a", "1")]),
    ];
    let ActionOutcome::Committed {
        receipt, record, ..
    } = x.ok("mx", "1", Some("mx"), &mx)
    else {
        panic!("c")
    };
    x.chk(
        2,
        "mx",
        &[("row-c", 1, 1, "C", 4), ("row-a", 2, 2, "A upd", 3)],
    );
    assert!(x.absent(&rk("row-b")));
    assert_eq!(
        serde_json::to_value(&record).expect("s")["rowOperations"]
            .as_array()
            .map(Vec::len),
        Some(4)
    );
    let linked: BTreeSet<_> = receipt.linked.iter().map(|w| &w.key).collect();
    assert_eq!(linked, BTreeSet::from([&lk("row-c"), &lk("row-b")]));
    x.go("cas", del_i("2")).expect("d");
    assert!(
        x.absent(&pk())
            && x.absent(&rk("row-a"))
            && !x.cell.load_link(&lk("row-c")).expect("l").exists()
    );

    let adds = |n: usize| {
        (0..n)
            .map(|i| add(&format!("row-{i}"), "child", 1))
            .collect::<Vec<_>>()
    };
    let mut x31 = Env::new(defs(100, "", None), base_act());
    x31.ok("s31", "0", Some("lg"), &adds(31));
    x31.ok(
        "u31",
        "1",
        None,
        &[upd("row-0", "1", json!({"label":"updated"}))],
    );
    assert_eq!(x31.val(&rk("row-0")).get("label"), Some(&sv("updated")));
    x31.go("d31", del_i("2")).expect("d");
    assert!((0..31).all(|i| x31.absent(&rk(&format!("row-{i}")))));
}

#[test]
fn large_collection_reorder_and_envelope_limits() {
    let adds = |n: usize| {
        (0..n)
            .map(|i| add(&format!("row-{i}"), "child", 1))
            .collect::<Vec<_>>()
    };
    let mut x41 = Env::new(defs(100, "", None), base_act());
    let l64 = EnvelopeLimits {
        max_events: 64,
        ..EnvelopeLimits::V1
    };
    x41.lim("s41", inp("0", Some("lg"), &adds(41)), &l64)
        .expect("s");
    x41.ok(
        "u41",
        "1",
        None,
        &[upd("row-0", "1", json!({"label":"updated"}))],
    );
    let mut ord: Vec<_> = (0..41).map(|i| format!("row-{i}")).collect();
    ord.swap(0, 40);
    let sw: Vec<_> = ord
        .iter()
        .map(|id| (id.as_str(), if id == "row-0" { "2" } else { "1" }))
        .collect();
    x41.ok("sw", "2", None, &[reord(&sw)]);
    let mut rot = ord.clone();
    rot.rotate_left(1);
    let ver = |id: &str| match id {
        "row-0" => "3",
        "row-40" => "2",
        _ => "1",
    };
    let fs: Vec<_> = rot.iter().map(|id| (id.as_str(), ver(id))).collect();
    let bef = x41.cell.commits().expect("l");
    assert_eq!(
        tag(&x41.run("sh", "3", None, &[reord(&fs)])),
        "decision.envelope_exceeded"
    );
    assert_eq!(x41.cell.commits().expect("l"), bef);
    let mut exp = Vec::with_capacity(41);
    for (o, id) in ord.iter().enumerate() {
        let v = match id.as_str() {
            "row-0" => 3,
            "row-40" => 2,
            _ => 1,
        };
        let l = if id == "row-0" { "updated" } else { "child" };
        exp.push((id.as_str(), v, i64::try_from(o + 1).expect("i"), l, 1));
    }
    x41.chk(3, "lg", &exp);
}

#[rustfmt::skip]
#[test]
fn prepared_preconditions_proofs_and_shared_budgets() {
    let mut raw_pa = serde_json::to_value(base_act()).expect("s");
    raw_pa["inputSchema"]["properties"]["guardId"] = json!({"type":"string"});
    raw_pa["derive"] = parse(r#"[{"field":"parentId","expression":"trim(input.parentId)"},{"field":"guardId","expression":"\"guard-1\"","inputRequired":false}]"#);
    raw_pa["slice"] = parse(r#"[{"name":"guard","objectType":"test.RowGuard","key":{"property":{"from":"input","property":"guardId"}}},{"name":"flags","objectType":"test.RowFlag","key":{"link":{"from":"guard","link":"flags"}}}]"#);
    raw_pa["preconditions"] = json!(["slice.guard.active", "len(slice.flags) == 0"]);
    raw_pa["effectProgram"]["collections"][0]["derive"]["double_quantity"] = json!("input.parentId == \"order-1\" ? self.quantity * 2 : 0");
    let pa: ActionRoot = dec(raw_pa);
    let gd = defs(2, "grd", None);
    let ct = TypeCatalog::new(&gd);
    let pi = || { let mut i = inp("0", Some("prep"), &[add("row-a", "A", 2)]); i["parentId"] = json!(" order-1 "); i };
    let seeded = |active: bool| { let mut cell = Env::new(gd.clone(), pa.clone()).cell; put(&mut cell, gk(), 0, json!({"active":active})); cell };

    let mut host = HookHost { cell: seeded(true), hook: Hook::ExtraRead };
    let req = call(&pa, "pr", pi());
    let prep = prepare_action_input_for_call::<CellError>(&pa, &req.input, req.action_artifact_id, req.action_version, &req.actor).expect("p");
    let ActionOutcome::Committed { record, .. } = commit_action_with_preparation(&mut host, &ct, &req, &Policy::prep(), prep).expect("c") else { panic!("c") };
    assert_eq!(record.input, req.input);
    assert_eq!(record.effective_input.as_ref().and_then(|i| i.get("parentId")), Some(&sv("order-1")));
    assert!(record.derived_values.len() == 2 && record.precondition_outcomes.len() == 2);
    assert!(record.precondition_outcomes.iter().all(|o| o.satisfied));
    let stored = host.cell.load(&FactKey::new(ACTION_CALL_TYPE, "test.order.edit/pr")).expect("r").values.expect("v");
    assert_eq!(ActionCallRecord::from_values(&stored), Some(record));
    assert_eq!(tag(&commit_action(&mut host, &ct, &req, &Policy::prep())), "replayed");
    let mut alt = req.clone();
    alt.input.insert("parentId".into(), sv("order-1"));
    assert_eq!(tag(&commit_action(&mut host, &ct, &alt, &Policy::prep())), "action.idempotency_conflict");

    let mut cell = seeded(false);
    let res = commit_action(&mut cell, &ct, &call(&pa, "g", pi()), &Policy::prep());
    assert_eq!((tag(&res), cell.commits().expect("l").len()), ("action.precondition_failed", 1));
    #[rustfmt::skip]
    let hooks = [(Hook::FactRace, false, true), (Hook::LinkRace, true, true), (Hook::DropFact, false, false), (Hook::DropLink, true, false)];
    for (hk, is_link, race) in hooks {
        let mut hook_host = HookHost { cell: seeded(true), hook: hk };
        let err = commit_action(&mut hook_host, &ct, &call(&pa, "t", pi()), &Policy::prep()).expect_err("e");
        let cnt = hook_host.cell.commits().expect("l").len();
        if race { assert!(matches!(err, ActionRefusal::StalePreconditionRead { ref key, ref link } if *key == gk() && link.is_some() == is_link) && cnt == 2); }
        else { assert_eq!((err.code(), cnt), ("decision.invalid_output", 1)); }
    }

    let title = "p".repeat(144 * 1024);
    let upd_i = inp("1", Some("upd"), &[]);
    for (db, ok) in [(72 * 1024, true), (144 * 1024, false)] {
        let mut x = Env::new(gd.clone(), base_act());
        x.big("s", "0", Some(&title), &[add("row-a", "A", 2)]).expect("s");
        put(&mut x.cell, gk(), 0, json!({"active":true,"notes":"g".repeat(db)}));
        let az = Policy::prep();
        let out = commit_action(&mut x.cell, &ct, &call(&pa, "sb", upd_i.clone()), &az);
        if ok { out.expect("ok"); x.chk(2, "upd", &[("row-a", 1, 1, "A", 2)]); assert_eq!(az.g.get(), 1); }
        else { assert_eq!(tag(&out), "action.target_not_found"); assert_eq!((az.g.get(), az.f.get(), x.commits()), (0, 0, 2)); }
    }

    let mut rpa = pa.clone();
    rpa.preconditions = dec(json!(["slice.guard.active"]));
    let rem_n = ResourceLimitProfile::norn_limits_v1().slice.max_records - 3;
    for (fl, ok) in [(rem_n, true), (rem_n + 1, false)] {
        let mut x = Env::new(gd.clone(), base_act());
        x.big("s", "0", Some("orig"), &[add("row-a", "A", 2)]).expect("s");
        put(&mut x.cell, gk(), 0, json!({"active":true}));
        let mut fc = CellCommit::default();
        for i in 0..fl {
            let k = FactKey::new(FLAG, format!("f-{i:04}"));
            fc.writes.push(fw(k.clone(), 0, json!({"label":"f"})));
            let lw = LinkWrite { key: LinkKey::new(gk(), "flags", k), expected: FactVersion::ABSENT, mutation: LinkMutation::Add { values: JsonObject::new() } };
            fc.links.push(lw);
        }
        x.cell.commit(fc).expect("f");
        let az = Policy::prep();
        let out = commit_action(&mut x.cell, &ct, &call(&rpa, "sb", upd_i.clone()), &az);
        assert_eq!(az.g.get(), 1);
        if ok { out.expect("ok"); assert_eq!(az.f.get(), usize::try_from(fl).expect("u")); }
        else { assert_eq!((tag(&out), az.f.get(), x.commits()), ("action.slice_unavailable", 0, 3)); }
    }

    let pd = defs(100, "grd", None);
    let pct = TypeCatalog::new(&pd);
    for (fev, max_ev, ok) in [(2, 2, false), (2, 3, true), (32, 32, false), (32, 33, true)] {
        let mut c = Env::new(pd.clone(), pa.clone()).cell;
        put(&mut c, gk(), 0, json!({"active":true}));
        let mut h = HookHost { cell: c, hook: Hook::ExtraEvent };
        let adds: Vec<_> = (0..fev - 1).map(|i| add(&format!("row-{i}"), "c", 1)).collect();
        let l = EnvelopeLimits { max_events: max_ev, ..EnvelopeLimits::V1 };
        let req = call(&pa, "aud", inp("0", Some("aud"), &adds));
        let out = commit_action_with_limits(&mut h, &pct, &req, &Policy::prep(), &l);
        assert_eq!(tag(&out), if ok { "committed" } else { "decision.invalid_output" });
        assert_eq!(h.cell.commits().expect("l").len(), if ok { 2 } else { 1 });
    }
}
