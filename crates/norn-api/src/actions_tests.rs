//! HOST-ACTION-1: action service commit, replay, refusal, cache, parameter, checkpoint, and approval tests.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test")]
use super::{ActionCallOutcome as ACO, Refusal, *};
use crate::action_admission::prepare_action_model as prep;
use crate::action_cell::{
    self, DERIVES_LOSS as DL, MELT, MELT_ACTION as MA, OMITS_LOSS as OL, melt_body as mb, *,
};
use crate::authz::{Authorizer, DenyAll, ReadRequest, read_denied};
use crate::scope::demo_scope as scope;
use crate::test_disclosure::Disclosure;
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::{CellError, CheckpointKey, HostStore, Model, ScrubStatus, StoreOptions};
use norn_kernel::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool, atomic::Ordering};
const OP: &str = "user:operator";
const AUD: &str = "user:auditor";
const HO: &str = "user:host-only";
const HID: &str = "user:hidden";
const OE: &str = "test.order.edit";
type Host = DevHost<NativeEngine>;
type Aq = ActionQuery;
type Res = Result<ActionReceipt, Refusal>;
type BoolArc = Arc<AtomicBool>;
fn ref_eq<T: std::fmt::Debug>(r: Result<T, Refusal>, s: u16, c: &str) {
    let e = r.unwrap_err();
    assert!(e.status == s && e.code == c, "{e:?}");
}
fn e503(e: &Refusal, c: &str, rt: bool) {
    assert!(e.status == 503 && e.code == c && e.retryable == rt, "{e:?}");
}
struct Policy(bool);
impl Policy {
    fn ok(&self, a: &str) -> bool {
        (self.0 && a == OP) || (!self.0 && matches!(a, OP | AUD))
    }
    fn vis(&self, a: &str) -> Result<(), ActionDenial> {
        self.ok(a).then_some(()).ok_or(ActionDenial::Invisible)
    }
}
impl Authorizer for Policy {
    fn authorize(&self, req: &AccessRequest<'_>) -> Result<(), Refusal> {
        let ok = match (&req.operation, req.actor) {
            (Operation::WriteDefinitions | Operation::ReadDefinitions, Some(OP)) => self.0,
            (Operation::CallAction(_), Some(a)) => self.ok(a) || (!self.0 && matches!(a, HO | HID)),
            _ => false,
        };
        if ok { Ok(()) } else { DenyAll.authorize(req) }
    }
    fn read(&self, req: &ReadRequest<'_>) -> Result<(), Refusal> {
        let ok = !self.0 && req.access.principal().subject_id == AUD;
        if ok { Ok(()) } else { Err(read_denied()) }
    }
    fn read_unconditional(&self, req: &ReadRequest<'_>) -> bool {
        self.read(req).is_ok()
    }
    fn action(&self, req: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if self.ok(req.actor) {
            return Ok(());
        }
        if !self.0 && req.actor == HID {
            return Err(ActionDenial::Invisible);
        }
        let reason = codes::AUTHZ_DENIED.into();
        Err(ActionDenial::Forbidden { reason })
    }
    fn action_read(&self, req: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.vis(req.actor)
    }
    fn action_read_type(&self, req: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.vis(req.actor)
    }
    fn disclose_refusal_detail(&self, req: &RefusalDetailRequest<'_>) -> bool {
        req.actor == OP
    }
}
fn j(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}
fn raw(p: &Path) -> NativeEngine {
    NativeEngine::open(p, StoreOptions::default()).unwrap()
}
fn t_ms(ms: u64) -> LogicalTime {
    LogicalTime::from_millis(ms)
}
fn host_of(st: HostStore<NativeEngine>) -> Host {
    mk_host(st, false)
}
fn host_w(w: &str) -> Host {
    host_of(action_cell::melt_store(w, prep))
}
fn w_host(d: &[Value]) -> Host {
    mk_host(admitted_store(d, prep), true)
}
fn mk_host(st: HostStore<NativeEngine>, w: bool) -> Host {
    let h = DevHost::from_store(st, scope(), |c| c.payload.clone()).unwrap();
    h.with_authorizer(Policy(w))
}
fn scoped(org: &str) -> ActionQuery {
    let mut q = ActionQuery::default();
    (q.org_id, q.environment_id) = (Some(org.into()), Some("dev".into()));
    q
}
fn pin(v: u64) -> ActionQuery {
    let mut q = scoped("org_demo");
    q.version = Some(v);
    q
}
fn call_at<E: SqlEngine>(
    h: &DevHost<E>,
    q: &Aq,
    ac: Option<&str>,
    c: &str,
    bo: &str,
    ts: LogicalTime,
) -> Res {
    let req = decode_action_request(bo)?;
    match call_action(h, q, ac, c, &req, &Disclosure, ts)? {
        ActionAnswer::Receipt(r) => Ok(r),
        ActionAnswer::Pending(_) => Err(Refusal::host("no approval gates these actions")),
    }
}
fn call<E: SqlEngine>(h: &DevHost<E>, q: &Aq, ac: Option<&str>, c: &str, bo: &str) -> Res {
    call_at(h, q, ac, c, bo, t_ms(1_700_000_000_000))
}
fn op_at(h: &Host, bo: &str, ts: LogicalTime) -> Res {
    call_at(h, &scoped("org_demo"), Some(OP), MA, bo, ts)
}
fn op<E: SqlEngine>(h: &DevHost<E>, c: &str, bo: &str) -> Res {
    call(h, &scoped("org_demo"), Some(OP), c, bo)
}
fn dump(h: &Host) -> BTreeMap<String, Vec<String>> {
    h.cell().unwrap().owner().read().dump().unwrap()
}

#[allow(clippy::indexing_slicing, reason = "Fixed ID and kind slots")]
fn mk_doc(meta: &str, body: &str) -> Value {
    let p: Vec<_> = meta.split('|').collect();
    let (id, kind, deps) = (p[0], p[1], p.get(2).copied().unwrap_or(""));
    let base = r#"{"irVersion":"0.1","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"provenance":{"source":"authoring_sdk","sourcePath":"crates/norn-api/src/actions_tests.rs"}}"#;
    let mut e = j(base);
    let dt = r#"{"artifactId":"@D","kind":"entity","version":"1.0.0","required":true}"#;
    let ds = deps
        .split_whitespace()
        .map(|d| j(&dt.replace("@D", d)))
        .collect();
    (e["artifactId"], e["kind"], e["dependencies"]) = (json!(id), json!(kind), Value::Array(ds));
    let ej = json!({"entityVersion": "2.0", "objectType": j(body)});
    e["payload"] = if kind == "entity" { ej } else { j(body) };
    let mut sp = id.split('.');
    (e["namespace"], e["name"]) = (json!(sp.next().unwrap()), json!(sp.next().unwrap()));
    e
}
fn ob(spec: &str, vals: &str) -> String {
    let (id, rest) = spec.split_once('|').unwrap();
    let (ver, k) = rest.split_once('|').unwrap();
    format!(
        r#"{{"input":{{"parentId":"{id}","parentValues":{vals},"parentVersion":"{ver}","rowOps":[]}},"idempotencyKey":"{k}"}}"#
    )
}
pub(crate) fn rows_docs() -> Vec<Value> {
    let o = r#"{"name":"test.Order","properties":[{"id":"title","type":{"kind":"text"},"constraints":{"nullable":true}}],"links":[{"id":"lines","target":"test.OrderLine","cardinality":{"to":"many","from":"one"}}],"ownedCollections":[{"id":"lines","childType":"test.OrderLine","rowIdProperty":"row_id","orderingKey":"idx","cascadeOnParentDelete":true,"maxRows":20}]}"#;
    let l = r#"{"name":"test.OrderLine","properties":[{"id":"row_id","type":{"kind":"text"}},{"id":"idx","type":{"kind":"integer"}},{"id":"label","type":{"kind":"text"}},{"id":"quantity","type":{"kind":"integer"}},{"id":"double_quantity","type":{"kind":"integer"}}]}"#;
    let a = r#"{"actionId":"test.order.edit","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","properties":{"parentId":{"type":"string"},"parentValues":{"type":["null","boolean","number","string","array","object"]},"parentVersion":{"type":"string"},"rowOps":{"type":["null","boolean","number","string","array","object"]}},"required":["parentId","parentValues","parentVersion","rowOps"],"additionalProperties":false},"outputSchema":{"type":"object","properties":{},"additionalProperties":false},"writes":[{"entityKind":"test.Order","change":"created"},{"entityKind":"test.Order","change":"modified"},{"entityKind":"test.OrderLine","change":"created"},{"entityKind":"test.OrderLine","change":"modified"},{"entityKind":"test.OrderLine","change":"deleted"}],"effectProgram":{"kind":"mutate_parent_with_rows","objectIdField":"parentId","objectKind":"test.Order","entityArtifactId":"test.Order.entity","entityArtifactVersion":"1.0.0","parentValuesField":"parentValues","rowOpsField":"rowOps","parentVersionField":"parentVersion","collections":[{"id":"lines","preconditions":[{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":-1000000,"hi":1000000},"op":{"kind":"read","path":{"alias":"self","property":"quantity"}}},{"id":1,"ty":{"kind":"int","lo":0,"hi":0},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}}],"derive":{"double_quantity":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":-1000000,"hi":1000000},"op":{"kind":"read","path":{"alias":"self","property":"quantity"}}},{"id":1,"ty":{"kind":"int","lo":2,"hi":2},"op":{"kind":"const","value":{"kind":"int","value":2}}},{"id":2,"ty":{"kind":"int","lo":-2000000,"hi":2000000},"op":{"kind":"bin","fun":"mul","lhs":0,"rhs":1}}],"result":2}}}}]}}"#;
    let d1 = mk_doc("test.Order.entity|entity|test.OrderLine.entity", o);
    let d2 = mk_doc("test.OrderLine.entity|entity", l);
    let m3 = "test.Order.edit.action|action|test.Order.entity test.OrderLine.entity";
    vec![d1, d2, mk_doc(m3, a)]
}
fn open_melt(p: &Path, w: &str) -> Host {
    host_of(action_cell::melt_store_on(raw(p), w, prep))
}
fn twins(w: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.sqlite"), dir.path().join("b.sqlite"));
    drop(open_melt(&a, w));
    for sfx in ["", "-wal"] {
        let from = PathBuf::from(format!("{}{sfx}", a.display()));
        if from.exists() {
            std::fs::copy(&from, format!("{}{sfx}", b.display())).unwrap();
        }
    }
    (dir, a, b)
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    #[allow(clippy::many_single_char_names, reason = "Paired cell fixtures")]
    fn tamper_triggers_and_install_invalidation(generated in "law_[a-z]{4,10}") {
        let (t1, t2) = (t_ms(1_700_000_000_000), t_ms(1_700_000_000_001));
        let warm_b = mb("melt-1", "12", "10", generated.as_str());
        let next_b = mb("melt-2", "12", "10", "two");
        let reprov = |p: &Path| {
            let (m, i) = action_cell::melt_install(DL, prep, 1);
            HostStore::provision_definitions(raw(p), m, &i, "org_demo/dev").map(host_of)
        };
        let chk_tamper = |mut f: Box<dyn FnMut(&Path)>, must_500: bool| {
            let (_d, a, b) = twins(DL);
            let warm = open_melt(&a, DL);
            op_at(&warm, &warm_b, t1).unwrap();
            op_at(&open_melt(&b, DL), &warm_b, t1).unwrap();
            f(&a);
            f(&b);
            let retained = |p: &Path| -> Vec<String> {
                let q = "SELECT \"canonical_set\" || ' ' || \"receipt_sha256\" FROM \"_norn_definition_version\" ORDER BY \"version\"";
                let rows = raw(p).query(q, &[]).unwrap();
                rows.into_iter().map(|r| format!("{r:?}")).collect()
            };
            let (ret_before, before) = (retained(&a), dump(&warm));
            let wa = op_at(&warm, &next_b, t2);
            let err = wa.as_ref().unwrap_err();
            if must_500 {
                assert_eq!(err.status, 500);
            }
            match reprov(&b) {
                Ok(fh) => assert_eq!(format!("{wa:?}"), format!("{:?}", op_at(&fh, &next_b, t2))),
                Err(_) => assert_eq!(err.status, 500),
            }
            assert!(retained(&a) == ret_before && dump(&warm) == before);
            let w2 = op_at(&warm, &next_b, t2);
            assert_eq!(format!("{w2:?}"), format!("{wa:?}"));
        };
        let (_d, a, _b) = twins(DL);
        let h = open_melt(&a, DL);
        op(&h, MA, &warm_b).unwrap();
        let r0 = raw(&a);
        let upd = "UPDATE \"_norn_definition_version\" SET \"receipt_sha256\" = ?1 WHERE \"version\" = 1";
        let z64 = [SqlValue::Text("0".repeat(64))];
        r0.definition_writes(|| r0.execute(upd, &z64)).unwrap();
        drop(r0);
        let before = dump(&h);
        assert!(op(&h, MA, &next_b).unwrap_err().status == 500 && dump(&h) == before);
        let e1: fn(&mut Value) = |v| {
            v.as_array_mut().unwrap().pop();
        };
        let e2: fn(&mut Value) = |v| {
            v["edited"] = json!(true);
        };
        let t1_e = ("_norn_definition_version", "canonical_set", e1);
        let t2_e = ("_norn_definition_admission_receipt", "receipt", e2);
        for (tbl, col, edit) in [t1_e, t2_e] {
            let f = Box::new(move |p: &Path| {
                    let r = raw(p);
                    let q_sha = "SELECT \"receipt_sha256\" FROM \"_norn_definition_version\" WHERE \"version\" = 1";
                    let held: String = r.query_row(q_sha, &[], |row| row.get(0)).unwrap();
                    let q_col = format!("SELECT \"{col}\" FROM \"{tbl}\" WHERE \"version\" = 1");
                    let txt: String = r.query_row(&q_col, &[], |row| row.get(0)).unwrap();
                    let mut val = j(&txt);
                    edit(&mut val);
                    let edited = serde_json::to_string(&val).unwrap();
                    assert_ne!(edited, txt);
                    let q_up = format!("UPDATE \"{tbl}\" SET \"{col}\" = ?1 WHERE \"version\" = 1");
                    let par = [SqlValue::Text(edited)];
                    r.definition_writes(|| r.execute(&q_up, &par)).unwrap();
                    let got: String = r.query_row(q_sha, &[], |row| row.get(0)).unwrap();
                    assert_eq!(got, held);
            });
            chk_tamper(f, false);
        }
        let trig = "CREATE TRIGGER \"rewrite_definitions\" AFTER INSERT ON \"_norn_ledger\" BEGIN UPDATE \"_norn_definition_version\" SET \"canonical_set\" = '[]' WHERE \"version\" = 1; END";
        chk_tamper(Box::new(move |p| raw(p).execute_batch(trig).unwrap()), true);
        let ih = host_w(DL);
        call(&ih, &pin(1), Some(OP), MA, &warm_b).unwrap();
        let (m, i) = action_cell::melt_install(DL, prep, 1_700_000_000_001);
        assert_eq!(ih.install_definitions(m, i, Some(1)).unwrap().version, 2);
        let t3 = t_ms(1_700_000_000_002);
        let sr = call_at(&ih, &pin(1), Some(OP), MA, &next_b, t3);
        ref_eq(sr, 409, "defs.stale");
        let b3 = mb("melt-3", "12", "10", "three");
        let ok = call_at(&ih, &pin(2), Some(OP), MA, &b3, t3).unwrap();
        assert_eq!(ok.outcome, ACO::Committed);
    }
}

type Tmp = tempfile::TempDir;
#[allow(dead_code, reason = "TempDir keeps the seeded database alive")]
struct Seed(Tmp, PathBuf, Model, StoreOptions, ActionReceipt);
fn seed_rows() -> Seed {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rows.sqlite");
    let opts = StoreOptions {
        checkpoint_key: Some(CheckpointKey::from_bytes([0x5a; 32])),
        ..Default::default()
    };
    let eng = NativeEngine::open(&path, opts).unwrap();
    let store = action_cell::admitted_store_on(eng, &rows_docs(), prep);
    let (model, h) = (store.model().clone(), host_of(store));
    let b0 = ob("order-1|0|create-order-1", r#"{"title":"first"}"#);
    let created = op(&h, OE, &b0).unwrap();
    for n in 0..130_u64 {
        let fb = ob(&format!("filler-{n}|0|fill-{n}"), r#"{"title":"fill"}"#);
        op(&h, OE, &fb).unwrap();
    }
    Seed(dir, path, model, opts, created)
}
#[allow(clippy::large_enum_variant, reason = "One hook per test")]
enum HookMode {
    Fence,
    Race(PathBuf, Model, StoreOptions),
}
struct HookEngine(NativeEngine, BoolArc, BoolArc, HookMode);
impl SqlEngine for HookEngine {
    norn_cell::forward_sql_read_isolation!(0);
    fn checkpoint_key(&self) -> Option<CheckpointKey> {
        self.0.checkpoint_key()
    }
    fn external_data_version(&self) -> Result<Option<u64>, CellError> {
        self.0.external_data_version()
    }
    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.0.definition_writes(f)
    }
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        let has_f = |v: &SqlValue| matches!(v, SqlValue::Text(t) if t == "open_checkpoint:fenced");
        if matches!(self.3, HookMode::Fence)
            && self.1.load(Ordering::Acquire)
            && params.iter().any(has_f)
        {
            self.1.store(false, Ordering::Release);
            self.2.store(true, Ordering::Release);
            let m = "transient fence persistence fault".into();
            return Err(CellError::Engine(m));
        }
        self.0.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.0.query(sql, params)
    }
    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        self.0.execute_batch(sql)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        let out = self.0.transaction(f)?;
        if let HookMode::Race(p, m, o) = &self.3
            && self.1.swap(false, Ordering::AcqRel)
        {
            let sh = host_of(HostStore::open(p, m.clone(), *o)?);
            let sb = ob("order-1|1|sibling-upd", r#"{"title":"sibling-updated"}"#);
            op(&sh, OE, &sb).map_err(|e| CellError::Engine(format!("{e:?}")))?;
            self.2.store(true, Ordering::Release);
        }
        Ok(out)
    }
}
fn hook_host(s: &Seed, mode: HookMode) -> (DevHost<HookEngine>, BoolArc, BoolArc) {
    let fl = || Arc::new(AtomicBool::new(false));
    let (a, f) = (fl(), fl());
    let inner = NativeEngine::open(&s.1, s.3).unwrap();
    let eng = HookEngine(inner, Arc::clone(&a), Arc::clone(&f), mode);
    let st = HostStore::from_engine(eng, s.2.clone()).unwrap();
    let h = DevHost::from_store(st, scope(), |c| c.payload.clone()).unwrap();
    (h.with_authorizer(Policy(false)), a, f)
}
fn run_until_fenced<E: SqlEngine>(h: &DevHost<E>, now: LogicalTime) -> bool {
    loop {
        let w = crate::timers::run_due(h, now).unwrap();
        if w.failed.iter().any(|s| s.contains("fenced")) {
            return w.next.is_some();
        }
        assert!(w.next.is_some());
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn open_checkpoint_refusals_scrub_fenced_timers_retry_and_sibling_race(generated in "retry-[a-z]{4,12}") {
        use crate::timers as tm;
        use ScrubStatus::Verifying as Ver;
        let c1: fn() -> CellError = || CellError::Verifying("idempotency");
        let c2: fn() -> CellError = || CellError::Fenced("tampered".into());
        for (err, code, rt) in [(c1, codes::CELL_VERIFYING, true), (c2, codes::CELL_FENCED, false)] {
            let r1 = Refusal::from_commit_host_error(&CommitError::Host(err()));
            e503(&r1, code, rt);
            let ar = ActionRefusal::Decision(DecisionRefusal::Host(err()));
            e503(&Refusal::from_action_host_error(&ar).unwrap(), code, rt);
        }
        let is_v = |st: &ScrubStatus, ph: &str| matches!(st, Ver { phase, history_ready: false, .. } if *phase == ph);
        let s1 = seed_rows();
        let reopened = HostStore::open(&s1.1, s1.2.clone(), s1.3).unwrap();
        assert!(is_v(&reopened.scrub_status(), "receipts"));
        let h = host_of(reopened);
        let mut cell = h.cell().unwrap();
        let ce = CellHost::commit_action_quantity(&mut *cell, CellCommit::empty(), &[], "unproven");
        drop(cell);
        let er = Refusal::from_commit_host_error(&ce.unwrap_err());
        e503(&er, codes::CELL_VERIFYING, true);
        loop {
            let st = h.cell().unwrap().owner().scrub_step();
            if is_v(&st, "history") {
                break;
            }
            assert!(is_v(&st, "receipts"));
        }
        let v1 = s1.4.version;
        let nb = ob(&format!("order-1|{v1}|{generated}"), "{}");
        let np = op(&h, OE, &nb).unwrap();
        assert!(np.outcome == ACO::Committed && np.object_id == "order-1" && np.version == v1);
        e503(&op(&h, OE, &nb).unwrap_err(), codes::CELL_VERIFYING, true);
        assert_eq!(h.cell().unwrap().owner().scrub_to_end(), ScrubStatus::Idle);
        let rp = op(&h, OE, &nb).unwrap();
        assert!(rp.outcome == ACO::Replayed && rp.object_id == "order-1" && rp.version == v1);
        let seed_corrupt = || {
            let s = seed_rows();
            let q = "DELETE FROM _norn_fact_values WHERE commit_seq = 5";
            raw(&s.1).execute(q, &[]).unwrap();
            s
        };
        let now = t_ms(1_800_000_000_000);
        let s2 = seed_corrupt();
        let fh = host_of(HostStore::open(&s2.1, s2.2, s2.3).unwrap());
        assert!(!run_until_fenced(&fh, now));
        let w2 = tm::run_due(&fh, now).unwrap();
        assert!(w2.next.is_none() && w2.failed.iter().any(|s| s.contains("fenced")));
        assert_eq!(tm::next_due(&fh).unwrap(), None);
        let fb = ob(&format!("order-1|{}|call-when-fenced", s2.4.version), "{}");
        e503(&op(&fh, OE, &fb).unwrap_err(), codes::CELL_FENCED, false);
        let s3 = seed_corrupt();
        let (fhost, armed, fired) = hook_host(&s3, HookMode::Fence);
        armed.store(true, Ordering::Release);
        let has_next = run_until_fenced(&fhost, now);
        assert!(fired.load(Ordering::Acquire) && tm::is_fence_persist_pending(&fhost));
        assert!(has_next && tm::next_due(&fhost).unwrap().is_some());
        let done = tm::run_due(&fhost, now).unwrap();
        assert!(!tm::is_fence_persist_pending(&fhost) && done.next.is_none());
        assert_eq!(tm::next_due(&fhost).unwrap(), None);
        drop(fhost);
        let rf = HostStore::open(&s3.1, s3.2, s3.3);
        assert!(matches!(rf, Err(CellError::Fenced(_))));
        let s4 = seed_rows();
        let rm = HookMode::Race(s4.1.clone(), s4.2.clone(), s4.3);
        let (rhost, armed, raced) = hook_host(&s4, rm);
        let st4 = rhost.cell().unwrap().owner().scrub_to_end();
        assert_eq!(st4, ScrubStatus::Idle);
        let rb = ob(&format!("order-1|{}|noop-sibling", s4.4.version), "{}");
        armed.store(true, Ordering::Release);
        let fresh = op(&rhost, OE, &rb).unwrap();
        let c = rhost.cell().unwrap();
        let v_after = c.owner().read().version(MAIN_WORLD, "test.Order", "order-1").unwrap();
        drop(c);
        assert!(
            raced.load(Ordering::Acquire) && v_after == s4.4.version.saturating_add(1)
        );
        let replayed = op(&rhost, OE, &rb).unwrap();
        assert!(fresh.outcome == ACO::Committed && fresh.version == s4.4.version);
        assert!(replayed.outcome == ACO::Replayed && replayed.version == s4.4.version);
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn clock_deriving_actions_refuse_approval_gates_and_conditional_when_matches(generated in 1001_u16..=9000) {
        use crate::cell_definitions::plan_definitions as plan_d;
        use crate::definition_routes::{AdmitDefinitionRequest, DefinitionKinds, admit_definition};
        use norn_cell::retained::*;
        let act = "test.clock_order.create";
        let clock_docs = |derive: Option<bool>| {
            let oe = r#"{"name":"test.ClockOrder","properties":[{"id":"order_id","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"}},{"id":"stamped_at","type":{"kind":"timestamp","timezone":"utc"}}]}"#;
            let ps = r#"{"actionId":"test.clock_order.create","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","properties":{"order_id":{"type":"string"},"amount":{"type":"integer"},"stamped_at":{"type":"string"}},"required":["order_id","amount","stamped_at"],"additionalProperties":false},"outputSchema":{"type":"object","properties":{},"additionalProperties":false},"writes":[{"entityKind":"test.ClockOrder","change":"created"}],"effectProgram":{"kind":"upsert_input_object","objectIdField":"order_id","objectKind":"test.ClockOrder","entityArtifactId":"test.ClockOrder.entity","entityArtifactVersion":"1.0.0","writeMode":{"kind":"create_only"}}}"#;
            let mut p = j(ps);
            if let Some(req) = derive {
                p["derive"] =
                j(&format!(r#"[{{"field":"stamped_at","expression":{{"params":[],"body":{{"lets":[{{"id":0,"ty":{{"kind":"record","members":{{"nowIso":{{"kind":"instant"}}}}}},"op":{{"kind":"read","path":{{"alias":"self","property":"clock"}}}}}},{{"id":1,"ty":{{"kind":"instant"}},"op":{{"kind":"field","record":0,"field":"nowIso"}}}}],"result":1}}}},"inputRequired":{req}}}]"#));
            }
            let e = mk_doc("test.ClockOrder.entity|entity", oe);
            let m = "test.ClockOrder.create.action|action|test.ClockOrder.entity";
            vec![e, mk_doc(m, &p.to_string())]
        };
        let seed_gate = |h: &Host, id: &str, payload: &Value| {
            let (canon, mut c) = (serde_json::to_string(payload).unwrap(), h.cell().unwrap());
            let ro = c.owner().read();
            let a = ro.installed_definitions(None).unwrap().unwrap();
            let (model, t) = (c.owner().model().clone(), a.installed_at.saturating_add(1));
            let input = norn_cell::InstalledDefinitionInput {
                canonical_set: a.canonical_set,
                registry: a.registry,
                receipt_sha256: a.receipt_sha256,
                admission_receipt: a.admission_receipt,
                readmission: None,
                diff: json!({}),
                installed_at: t,
                layout: None,
            };
            let definition = RetainedDefinition {
                kind: "approval".into(),
                id: id.into(),
                revision: 1,
                lifecycle: RetainedLifecycle::Active,
                title: act.into(),
                payload_sha256: payload_sha256(&canon),
                payload: canon,
                signoff: None,
                authority: None,
            };
            let ch = RetainedDefinitionChange { definition, expected_revision: None };
            let v = Some(a.version);
            c.install_retained_definition(model, &input, v, &ch).unwrap();
        };
        let (org_id, environment_id) = (Some("org_demo".into()), Some("dev".into()));
        let sq = crate::scope::ScopeQuery { org_id, environment_id };
        let kinds = DefinitionKinds::default().with_roles(["admin"]);
        let gp = r#"{"action":"test.clock_order.create","decider":{"roles":["admin"]},"question":"Approve large clock order?","risk":"high","when":{"property":"amount","op":"gt","value":1000}}"#;
        let (gate_p, cdocs) = (j(gp), clock_docs(Some(false)));
        let (ch, c2h) = (w_host(&cdocs), w_host(&clock_docs(Some(true))));
        for (h, id) in [(&ch, "gate.clock_order"), (&c2h, "gate.caller_clock_order")] {
            let payload = serde_json::value::RawValue::from_string(gate_p.to_string()).unwrap();
            let (kind, id) = ("approval".into(), id.into());
            let req = AdmitDefinitionRequest { kind, id, payload };
            let st = admit_definition(h, &sq, Some(OP), &kinds, None, &req).unwrap();
            assert!(!st.admitted && st.diagnostics.iter().any(|d| d.message.contains("clock")));
        }
        let plan_has_clk = |h: &Host, body: &str| {
            let e = plan_d(h, &sq, Some(OP), &kinds, body).unwrap_err();
            e.diagnostics.iter().any(|d| d.message.contains("clock"))
        };
        let bp =
        json!({"artifacts": cdocs, "approvals": [{"kind": "approval", "id": "gate.clock_order", "payload": gate_p}]})
            .to_string();
        assert!(plan_has_clk(&ch, &bp));
        let ph = w_host(&clock_docs(None));
        seed_gate(&ph, "gate.clock_order", &gate_p);
        assert!(plan_has_clk(&ph, &json!({"artifacts": cdocs}).to_string()));
        seed_gate(&ch, "gate.clock_order", &gate_p);
        let b_sm = r#"{"input":{"order_id":"ord-small","amount":500},"idempotencyKey":"k-small"}"#;
        let b_lg = &r#"{"input":{"order_id":"ord-large","amount":2000},"idempotencyKey":"k-large"}"#
            .replace("2000", &generated.to_string());
        assert_eq!(op(&ch, act, b_sm).unwrap().outcome, ACO::Committed);
        assert_eq!(op(&ch, act, b_lg).unwrap_err().status, 400);
    }
    #[test]
    #[allow(clippy::many_single_char_names, reason = "Table coordinates")]
    fn receipts_denials_refusals_body_decoding_and_internal_names(generated in "law_[a-z]{4,10}") {
        let c1 = (OP, "melt-1", "12", "10", generated.as_str(), "2", false);
        let c2 = (AUD, "melt-a", "5", "5", "audit-1", "0", true);
        for (actor, id, inp, out, key, loss, whole) in [c1, c2] {
            let (h, q, body) = (host_w(DL), scoped("org_demo"), mb(id, inp, out, key));
            let cm = call(&h, &q, Some(actor), MA, &body).unwrap();
            assert!(cm.outcome == ACO::Committed && cm.object_type == MELT && cm.object_id == id);
            assert!(cm.version == 1 && cm.receipt.recorded_at_ms == 1_700_000_000_000);
            let c = h.cell().unwrap();
            let raw_h = c.owner().read().receipt_at(cm.receipt.commit_seq).unwrap().unwrap().hash;
            drop(c);
            let kh = keyed_receipt_handle(&[7; 32], &raw_h);
            let (want, rh) = (if whole { &raw_h } else { &kh }, &cm.receipt.receipt_hash);
            assert!(rh == want && (rh == &raw_h) == whole);
            let lv = RuntimeValue::from_json_text(loss).unwrap();
            assert_eq!(ro_obj(&h, MELT, id).values["loss_fine_g"], lv);
            let after = dump(&h);
            let rep = call(&h, &q, Some(actor), MA, &body).unwrap();
            assert!(rep.outcome == ACO::Replayed && rep.receipt == cm.receipt && rep.version == 1);
            assert!(rep.object_type == cm.object_type && rep.object_id == id && dump(&h) == after);
            let cb = mb(id, inp, "4", key);
            let cr = call(&h, &q, Some(actor), MA, &cb);
            ref_eq(cr, 409, "action.idempotency_conflict");
            assert_eq!(dump(&h), after);
        }
        let (h, body) = (host_w(DL), mb("melt-x", "12", "10", "denied"));
        let before = dump(&h);
        let opaque = serde_json::to_string(&action_denied()).unwrap();
        let c403 = |r: Res| {
            let e = r.unwrap_err();
            assert!(e.status == 403 && serde_json::to_string(&e).unwrap() == opaque);
        };
        let (unk, qd) = ("constitution.melt.unknown", scoped("org_demo"));
        for row in "d|-|m\nd|  |m\nd|user:stranger|m\no|op|m\n0|op|m\nd|op|u".lines() {
            let p: Vec<_> = row.split('|').collect();
            let org = if p[0] == "o" { "org_other" } else { "org_demo" };
            let q = if p[0] == "0" { Aq::default() } else { scoped(org) };
            let a = (p[1] != "-").then_some(if p[1] == "op" { OP } else { p[1] });
            c403(call(&h, &q, a, if p[2] == "u" { unk } else { MA }, &body));
        }
        let inv = mb("melt-x", "not-a-decimal", "10", "denied-invalid");
        let (st, bogus) = ("user:stranger", mb("melt-bogus", "12", "10", "bogus"));
        for act in [MA, unk] {
            c403(call(&h, &qd, Some(st), act, &inv));
            c403(call(&h, &pin(99), Some(st), act, &body));
            c403(call(&h, &qd, Some(HO), act, &bogus));
            c403(call(&h, &qd, Some(HID), act, &bogus));
        }
        assert_eq!(dump(&h), before);
        let lawless = host_w(OL);
        let untouched = dump(&lawless);
        let le = op(&lawless, MA, &mb("melt-l", "10", "8", "law")).unwrap_err();
        assert!(dump(&lawless) == untouched && le.status == 422 && le.code == "core.laws.violated");
        assert_eq!(le.category, crate::refusal::RefusalCategory::Precondition);
        let pr = op(&h, MA, &mb("melt-p", "4", "9", "pre"));
        ref_eq(pr, 422, "action.precondition_failed");
        let sb = mb("melt-s", "12", "10", "stale");
        ref_eq(call(&h, &pin(99), Some(OP), MA, &sb), 409, "defs.stale");
        assert_eq!(dump(&h), before);
        let c = h.cell().unwrap();
        let ro = c.owner().read();
        let ver = ro.active_definitions_version().unwrap().unwrap();
        drop(c);
        let ok = call(&h, &pin(ver), Some(OP), MA, &sb).unwrap();
        assert_eq!(ok.outcome, ACO::Committed);
    }
}

fn ro_obj(h: &Host, ty: &str, id: &str) -> norn_cell::ObjectRecord {
    let c = h.cell().unwrap();
    let ro = c.owner().read();
    ro.object(MAIN_WORLD, ty, id).unwrap().unwrap()
}
