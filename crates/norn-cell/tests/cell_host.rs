#![cfg(feature = "native")]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use super::common::{self, delegate_sql_engine};
use crate::hegel_support::{assert_hegel, draw, gs};
use norn_cell::cell_identity::CellId;
use norn_cell::engine::{
    DefaultEngine, DoEngine, DoStorage, DoStorageEmulator, EngineFault, EngineFaultKind,
    FaultEngine, FaultSwitch, NativeEngine, SqlEngine, SqlValue, Thrown, Transact,
    validate_bindings, validate_value,
};
use norn_cell::{CellError, ClaimOutcome, HostStore, Model, SqliteCell, StoreOptions};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, ReadPath};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, IntRange};
use norn_ir::{
    ActionInputDerivation, ActionRoot, ArtifactEnvelope, DataQualityOutcome, DecisionOutput,
    LinkId, ObjectTypeDef, PropertyId,
};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::world::outbox_ledger::ReconciliationDecision;
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial,
    ActionOutcome, ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, CellCommit,
    CellHost, Command, CommandId, CommitError, CommitReceipt, Consumed, DecisionRefusal,
    DecisionTurn, DueTimer, Effect, FactEvent, FactExpectation, FactKey, FactMutation, FactState,
    FactVersion, FactWrite, Generation, LinkKey, LinkMutation, LinkReadExpectation, LinkState,
    LinkWrite, LogicalTime, ObservationId, Observed, OwnedRowsCommitProof, Performed,
    PredicateObject, PredicateQuery, PredicateReadExpectation, PredicateReadMember, Provenance,
    Timer, TypeCatalog, World, WorldId, commit_action, commit_decision, load_slice,
};
use norn_testkit::cell_host::{
    CELL_FAULT_LABELS, CELL_HOST_LABELS, CELL_NETWORK_LABELS, CellOp, Delivery, Dispatching,
    FaultKind, FaultPlan, LawCommand, LawEvent, LawInput, LedgerEntry, Route, SimulatedCell,
    check_cell_host, law_command, law_key, law_link_key, law_responder, law_values, run_cell_host,
    run_cell_host_sequence,
};
use norn_testkit::hegel::{Hegel, Settings as HegelSettings, TestCase};
use norn_testkit::{Coverage, Failure, Settings};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value as JVal, from_str, from_value, json};
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::SeqCst},
};

type LawCell<S> = SqliteCell<LawEvent, LawCommand, WireInput, S>;
type LawNative = LawCell<NativeEngine>;
type JsonHost<S = NativeEngine> = SqliteCell<FactEvent, JsonObject, JsonObject, S>;

const MISREAD: u8 = 0;
const SWALLOW: u8 = 1;
const HIDE: u8 = 2;
const DOUBLE_EXECUTION: u8 = 1;
const STALE_RESULT: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum WireInput {
    Timer(u8),
    Result(u8),
    Observed(u8),
}

#[rustfmt::skip]
mod harness {
    use super::*;
    use norn_ir::v2::core::Op;
    impl From<&LawInput> for WireInput {
        fn from(i: &LawInput) -> Self { match *i { LawInput::Timer(v) => Self::Timer(v), LawInput::Result(v) => Self::Result(v), LawInput::Observed(v) => Self::Observed(v) } }
    }
    impl From<WireInput> for LawInput {
        fn from(i: WireInput) -> Self { match i { WireInput::Timer(v) => Self::Timer(v), WireInput::Result(v) => Self::Result(v), WireInput::Observed(v) => Self::Observed(v) } }
    }
    pub fn dec<T: DeserializeOwned>(v: JVal) -> T { from_value(v).expect("dec") }
    pub fn parse<T: DeserializeOwned>(s: &str) -> T { from_str(s).expect("parse") }
    pub fn model(s: &str) -> Model { common::model_of(&parse::<Vec<_>>(s)) }
    pub fn law_model() -> Model { model(r#"[{"name":"law.Thing","properties":[{"id":"v","type":{"kind":"integer"}}],"links":[{"id":"rel","target":"law.Thing","cardinality":{"to":"many","from":"many"}},{"id":"owner","target":"law.Thing","cardinality":{"to":"one","from":"many"}}]},{"name":"law.Child","extends":"law.Thing"}]"#) }
    pub fn fw_put(key: FactKey, expected: FactVersion, values: JsonObject) -> FactWrite { FactWrite { key, expected, mutation: FactMutation::Put { values } } }
    pub fn law_due(d: DueTimer<WireInput>) -> DueTimer<LawInput> { DueTimer { timer: Timer { id: d.timer.id, due: d.timer.due, payload: d.timer.payload.into() }, incarnation: d.incarnation } }
    pub fn law_resp(cmd: &Command<LawCommand>) -> WireInput { WireInput::from(&law_responder(cmd)) }
    pub fn sim_dir() -> tempfile::TempDir { Path::new("/dev/shm").is_dir().then(|| tempfile::tempdir_in("/dev/shm").ok()).flatten().unwrap_or_else(|| tempfile::tempdir().expect("tmp")) }
    pub fn hegel(test: impl Fn(TestCase) + Send + Sync + 'static) { Hegel::new(test).settings(HegelSettings::new().test_cases(64).derandomize(true).database(None)).run(); }
    pub fn consume(c: &mut LawNative, p: &Performed<WireInput>) { c.commit(CellCommit::empty().consuming(Consumed::Result { command: p.command.clone(), generation: p.generation })).expect("cons"); }
    pub fn jcell<S: SqlEngine>(st: HostStore<S>) -> JsonHost<S> { SqliteCell::new(st, "org_demo/dev", |c: &Command<JsonObject>| c.payload.clone()).expect("c") }
    pub fn mem(m: Model) -> JsonHost { jcell(HostStore::open_in_memory(m).expect("s")) }
    pub fn fact<S: SqlEngine>(c: &mut JsonHost<S>, ty: &str, id: &str, v: JVal) { let k = FactKey::new(ty, id); let ver = c.load(&k).expect("r").version; c.commit(CellCommit { writes: vec![fw_put(k, ver, dec(v))], ..CellCommit::empty() }).expect("put"); }
    pub fn edge(s: (&str, &str), n: &str, t: (&str, &str)) -> LinkKey { LinkKey::new(FactKey::new(s.0, s.1), n, FactKey::new(t.0, t.1)) }
    pub fn lk(key: LinkKey, e: u64, add: bool, v: JVal) -> LinkWrite { LinkWrite { key, expected: FactVersion(e), mutation: if add { LinkMutation::Add { values: dec(v) } } else { LinkMutation::Remove } } }
    pub fn refuse<S: SqlEngine>(c: &mut JsonHost<S>, cm: CellCommit<FactEvent, JsonObject, JsonObject>) -> CommitError<CellError> { let bef = c.owner().image().expect("b"); let err = c.commit(cm).expect_err("refuse"); assert_eq!(c.owner().image().expect("a"), bef); err }
    pub fn pred(ty: &str, mut f: JVal) -> PredicateQuery { f["objectType"] = json!(ty); dec(f) }
    pub fn mems<S: SqlEngine>(c: &JsonHost<S>, q: &PredicateQuery) -> Vec<PredicateReadMember> { c.read_predicate(q, 16, u64::MAX).expect("r").expect("f").iter().map(PredicateObject::member).collect() }
    pub fn ppin(q: &PredicateQuery, m: Vec<PredicateReadMember>) -> PredicateReadExpectation { PredicateReadExpectation { predicate: q.clone(), members: m } }
    pub fn turn(id: &str) -> DecisionTurn { DecisionTurn { id: id.into(), now: LogicalTime::from_millis(1000), world: World::Main, consumes: None } }
    pub fn em(c: &JsonHost, ty: &str, id: &str) -> BTreeMap<String, Vec<String>> { c.owner().read().effective_markings("main", ty, id, None).expect("l").expect("c") }
    pub fn law_cell<S: LawEngine>(e: S) -> Result<LawCell<S>, CellError> { SqliteCell::new(HostStore::from_engine(e, law_model())?, "law", law_resp) }
    pub fn wire_commit(c: CellCommit<LawEvent, LawCommand, LawInput>) -> CellCommit<LawEvent, LawCommand, WireInput> {
        let effects = c.effects.into_iter().map(|e| match e { Effect::Perform(cmd) => Effect::Perform(cmd), Effect::Schedule(t) => Effect::Schedule(Timer { id: t.id, due: t.due, payload: WireInput::from(&t.payload) }), Effect::CancelTimer(id) => Effect::CancelTimer(id) }).collect();
        CellCommit { consumes: c.consumes, reads: c.reads, writes: c.writes, events: c.events, effects, links: c.links, link_reads: c.link_reads, predicate_reads: c.predicate_reads }
    }
    pub trait LawEngine: SqlEngine + Debug + Sized + 'static {
        const FAULTS: bool = false;
        const COMMIT_FAULTS: bool = false;
        fn open_law_engine(path: Option<&Path>, faults: &FaultSwitch) -> Result<Self, CellError>;
    }
    impl LawEngine for NativeEngine {
        fn open_law_engine(path: Option<&Path>, _: &FaultSwitch) -> Result<Self, CellError> { path.map_or_else(Self::open_in_memory, |p| Self::open_unsynced(p, StoreOptions::default())) }
    }
    impl<S: LawEngine> LawEngine for FaultEngine<S> {
        const FAULTS: bool = true;
        const COMMIT_FAULTS: bool = S::COMMIT_FAULTS;
        fn open_law_engine(p: Option<&Path>, f: &FaultSwitch) -> Result<Self, CellError> { S::open_law_engine(p, f).map(|i| Self::new(i, f.clone())) }
    }
    #[derive(Debug)]
    pub struct CommitsAfterFault<S> { inner: S, faults: FaultSwitch }
    impl<S: LawEngine> LawEngine for CommitsAfterFault<S> { fn open_law_engine(p: Option<&Path>, f: &FaultSwitch) -> Result<Self, CellError> { S::open_law_engine(p, f).map(|inner| Self { inner, faults: f.clone() }) } }
    impl<S: SqlEngine> SqlEngine for CommitsAfterFault<S> {
        delegate_sql_engine!(inner => read_isolation, read_cache_revision, definition_writes, execute, query, execute_batch);
        fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> { self.inner.transaction(|| match f() { r @ Err(_) if self.faults.fired() => Ok(r), r => r.map(Ok) }).and_then(|r| r) }
    }
    #[derive(Debug)]
    pub struct Restricted<S>(S);
    pub type RestrictedEngine = Restricted<NativeEngine>;
    impl<S: LawEngine> LawEngine for Restricted<S> {
        const COMMIT_FAULTS: bool = S::COMMIT_FAULTS;
        fn open_law_engine(p: Option<&Path>, f: &FaultSwitch) -> Result<Self, CellError> { S::open_law_engine(p, f).map(Self) }
    }
    impl<S: SqlEngine> SqlEngine for Restricted<S> {
        delegate_sql_engine!(0 => platform_table_globs, read_isolation, read_cache_revision, definition_writes, transaction);
        fn execute(&self, s: &str, p: &[SqlValue]) -> Result<(), CellError> { validate_do_sql(s, p)?; self.0.execute(s, p) }
        fn query(&self, s: &str, p: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
            validate_do_sql(s, p)?;
            let rows = self.0.query(s, p)?;
            for row in &rows {
                let bytes = row.iter().try_fold(0_usize, |a, v| { validate_value(v)?; a.checked_add(match v { SqlValue::Null => 0, SqlValue::Integer(_) | SqlValue::Real(_) => 8, SqlValue::Text(t) => t.len(), SqlValue::Blob(b) => b.len() }).ok_or(CellError::OutOfRange("SQL result row bytes")) })?;
                if bytes > 2_097_152 { return Err(CellError::OutOfRange("SQL result row bytes")); }
            }
            Ok(rows)
        }
        fn execute_batch(&self, s: &str) -> Result<(), CellError> { validate_do_sql(s, &[])?; self.0.execute_batch(s) }
    }
    fn validate_do_sql(sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        const BAD: &[&str] = &["begin", "commit", "rollback", "savepoint", "release", "pragma", "attach", "detach", "vacuum"];
        validate_bindings(sql, params)?;
        let (mut b, mut toks, iw) = (sql.bytes().peekable(), Vec::new(), |c: u8| c.is_ascii_alphanumeric() || c == b'_');
        while let Some(c) = b.next() {
            match c {
                b'-' if b.next_if_eq(&b'-').is_some() => while b.next().is_some_and(|x| x != b'\n') {},
                b'/' if b.next_if_eq(&b'*').is_some() => while let Some(x) = b.next() { if x == b'*' && b.next_if_eq(&b'/').is_some() { break; } },
                q @ (b'\'' | b'"' | b'`' | b'[') => { let (end, mut id) = (if q == b'[' { b']' } else { q }, Vec::new()); while let Some(x) = b.next() { if x == end && b.next_if_eq(&end).is_none() { break; } id.push(x); } if q != b'\'' { toks.push(format!("w:{}", String::from_utf8_lossy(&id).to_ascii_lowercase())); } }
                x if iw(x) => { let mut t = vec![x]; while let Some(n) = b.next_if(|&n| iw(n)) { t.push(n); } toks.push(format!("w:{}", String::from_utf8_lossy(&t).to_ascii_lowercase())); }
                x if !x.is_ascii_whitespace() => toks.push(char::from(x).to_string()),
                _ => {}
            }
        }
        for (i, t) in toks.iter().enumerate() {
            if let Some(w) = t.strip_prefix("w:") && (BAD.contains(&w) || w.starts_with("_cf_") || (matches!(w, "changes" | "last_insert_rowid") && toks.get(i.saturating_add(1)).is_some_and(|n| n == "("))) { return Err(CellError::Engine(format!("restricted SQL `{w}`"))); }
        }
        Ok(())
    }
    pub trait OpenDo: DoStorage + Debug + Sized + 'static { fn over(n: NativeEngine, f: &FaultSwitch) -> Self; }
    impl OpenDo for DoStorageEmulator { fn over(n: NativeEngine, f: &FaultSwitch) -> Self { Self::new(n).with_faults(f.clone()) } }
    impl<S: OpenDo> LawEngine for DoEngine<S> { const COMMIT_FAULTS: bool = true; fn open_law_engine(p: Option<&Path>, f: &FaultSwitch) -> Result<Self, CellError> { NativeEngine::open_law_engine(p, f).map(|n| Self::new(S::over(n, f))) } }
    pub type DoLawEngine<S = DoStorageEmulator> = Restricted<DoEngine<S>>;
    #[derive(Debug)]
    pub struct RollbackMutant<const BUG: u8>(DoStorageEmulator);
    impl<const BUG: u8> OpenDo for RollbackMutant<BUG> { fn over(n: NativeEngine, f: &FaultSwitch) -> Self { Self(DoStorageEmulator::over(n, f)) } }
    impl<const BUG: u8> DoStorage for RollbackMutant<BUG> {
        fn exec(&self, s: &str, p: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> { self.0.exec(s, p) }
        fn exec_batch(&self, s: &str) -> Result<(), CellError> { self.0.exec_batch(s) }
        fn definition_writes<T>(&self, f: impl FnOnce() -> Result<T, CellError>) -> Result<T, CellError> { self.0.definition_writes(f) }
    }
    impl<const BUG: u8> Transact for RollbackMutant<BUG> {
        type Thrown = Thrown;
        fn transaction_sync<F: FnMut() -> Result<(), Thrown>>(&self, cb: &mut F) -> Result<(), Thrown> {
            let mut sw = None;
            let r = self.0.transaction_sync(&mut || match cb() { Err(t) if BUG == SWALLOW => { sw = Some(t); Ok(()) } x => x });
            if BUG == HIDE && matches!(r, Err(Thrown::Storage(_))) { return Ok(()); }
            sw.map_or(r, Err)
        }
        fn rollback_marker(&self) -> Thrown { self.0.rollback_marker() }
        fn is_rollback_marker(&self, t: &Thrown) -> bool { BUG != MISREAD && self.0.is_rollback_marker(t) }
        fn callback_reused(&self) -> Thrown { self.0.callback_reused() }
        fn engine_error(&self, t: &Thrown) -> CellError { self.0.engine_error(t) }
    }
    pub struct LawSqlite<const R: bool, S: LawEngine = DefaultEngine, const N: bool = false, const M: u8 = 0> { pub(super) cell: LawCell<S>, file: Option<(tempfile::TempDir, PathBuf)>, faults: FaultSwitch, fired: bool, extra: u64 }
    impl<const R: bool, S: LawEngine, const N: bool, const M: u8> LawSqlite<R, S, N, M> {
        fn after(&mut self) {
            if self.faults.disarm() { self.fired = true; }
            if let Some((_, p)) = &self.file { let now = self.cell.now(); self.cell = law_cell(S::open_law_engine(Some(p), &self.faults).expect("reopen")).expect("store"); self.cell.advance_to(now); }
        }
    }
    impl<const R: bool, S: LawEngine, const N: bool, const M: u8> CellHost for LawSqlite<R, S, N, M> {
        type Event = LawEvent; type Command = LawCommand; type Input = LawInput; type Error = CellError;
        fn load(&self, k: &FactKey) -> Result<FactState, CellError> { self.cell.load(k) }
        fn load_link(&self, k: &LinkKey) -> Result<LinkState, CellError> { self.cell.load_link(k) }
        fn commit(&mut self, c: CellCommit<LawEvent, LawCommand, LawInput>) -> Result<CommitReceipt, CommitError<CellError>> { let r = self.cell.commit(wire_commit(c)); self.after(); r }
        fn commit_owned_rows(&mut self, c: CellCommit<LawEvent, LawCommand, LawInput>, p: OwnedRowsCommitProof) -> Result<CommitReceipt, CommitError<CellError>> { let r = self.cell.commit_owned_rows(wire_commit(c), p); self.after(); r }
        fn perform(&mut self) -> Result<Option<Performed<LawInput>>, CellError> { let p = self.cell.perform(); self.after(); Ok(p?.map(|p| Performed { command: p.command, generation: p.generation, input: p.input.into() })) }
        fn observe(&mut self) -> Result<Option<Observed<LawInput>>, CellError> { Ok(self.cell.observe()?.map(|o| Observed { id: o.id, provenance: o.provenance, input: o.input.into() })) }
        fn clock(&mut self) -> Result<Option<DueTimer<LawInput>>, CellError> { Ok(self.cell.clock()?.map(law_due)) }
        fn publish(&mut self, r: &CommitReceipt) -> Result<(), CellError> { self.cell.publish(r) }
    }
    impl<const R: bool, S: LawEngine, const N: bool, const M: u8> SimulatedCell for LawSqlite<R, S, N, M> {
        const COMMITS_PERFORM_CLAIMS: bool = true;
        const TRACKS_LATE_OUTCOMES: bool = true;
        const CHECKS_LINK_LINEAGE: bool = true;
        const NETWORK: bool = N;
        const FAULT_KINDS: &'static [FaultKind] = match (S::FAULTS, R, S::COMMIT_FAULTS) {
            (false, _, _) => &[], (true, false, false) => &[FaultKind::IoError], (true, true, false) => &[FaultKind::IoError, FaultKind::Crash],
            (true, false, true) => &[FaultKind::IoError, FaultKind::CommitFails], (true, true, true) => &[FaultKind::IoError, FaultKind::Crash, FaultKind::CommitFails],
        };
        fn sim_new() -> Self { let faults = FaultSwitch::default(); let file = R.then(|| { let d = sim_dir(); let p = d.path().join("cell.sqlite"); (d, p) }); let cell = law_cell(S::open_law_engine(file.as_ref().map(|(_, p)| p.as_path()), &faults).expect("e")).expect("s"); Self { cell, file, faults, fired: false, extra: 0 } }
        fn sim_arm_fault(&mut self, p: FaultPlan) { self.fired = false; let kind = match p.kind { FaultKind::Crash => EngineFaultKind::Crash, FaultKind::IoError => EngineFaultKind::Io, FaultKind::CommitFails => EngineFaultKind::Commit }; self.faults.arm(EngineFault { kind, transaction: u32::from(p.transaction), at_statement: u32::from(p.at_statement) }); }
        fn sim_disarm_fault(&mut self) -> bool { let f = self.faults.disarm(); std::mem::take(&mut self.fired) || f }
        #[allow(clippy::wildcard_enum_match_arm, reason = "test harness")]
        fn sim_dispatch(&mut self) -> Result<Option<Command<LawCommand>>, String> { let c = self.cell.claim_perform(); self.after(); match c.map_err(|e| e.to_string())? { ClaimOutcome::Fresh(cmd) => Ok(Some(cmd)), _ => Ok(None) } }
        fn sim_deliver(&mut self, cmd: &Command<LawCommand>, i: &LawInput) -> Result<bool, String> {
            let rec = self.cell.complete_perform(cmd, WireInput::from(i)); self.after();
            if rec.map_err(|e| e.to_string())?.is_some() { return Ok(true); }
            if M == DOUBLE_EXECUTION { self.extra = self.extra.saturating_add(1); }
            if M == STALE_RESULT && let Some(h) = self.sim_outbox().into_iter().next() && h.id == cmd.id && h.generation != cmd.generation { return self.cell.complete_perform(&h, WireInput::from(i)).map(|r| r.is_some()).map_err(|e| e.to_string()); }
            Ok(false)
        }
        fn sim_authorize_reissue(&mut self, cmd: &CommandId, from: Generation, next: Generation) -> Result<(), String> { let r = self.cell.reconcile_outbox(cmd, from, ReconciliationDecision::AuthorizeReissue { next_generation: next.0 }, None); self.after(); r.map(|_| ()).map_err(|e| e.to_string()) }
        fn sim_advance_to(&mut self, now: LogicalTime) { self.cell.advance_to(now); }
        fn sim_inject(&mut self, o: Observed<LawInput>) { self.cell.inject(&Observed { id: o.id, provenance: o.provenance, input: WireInput::from(&o.input) }).expect("inj"); self.after(); }
        fn sim_executions(&self) -> u64 { self.cell.executions().expect("cnt").saturating_add(self.extra) }
        fn sim_prior_outcomes(&self) -> Vec<(CommandId, Vec<u64>)> { self.cell.owner().read().outbox_prior_outcomes().expect("po").into_iter().map(|(id, g)| (CommandId(id), g)).collect() }
        fn sim_outbox(&self) -> Vec<Command<LawCommand>> { self.cell.pending_commands().expect("ob") }
        fn sim_timers(&self) -> Vec<DueTimer<LawInput>> { self.cell.pending_timers().expect("tm").into_iter().map(law_due).collect() }
        fn sim_ledger(&self) -> Vec<LedgerEntry<LawEvent>> { self.cell.commits().expect("lg").into_iter().map(|c| LedgerEntry { seq: c.seq, consumed: c.consumed, written: c.written, linked: c.linked, events: c.events }).collect() }
    }
    pub struct ReadAll(pub bool);
    impl ActionAuthorizer for ReadAll {
        fn supports_action_reference_lineage(&self, _: &norn_ir::ActionRoot) -> bool { self.0 }
        fn reveals_marking(&self, _: &str, _: &str) -> bool { true }
        fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> { Ok(()) }
        fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> { Ok(()) }
        fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> { Ok(()) }
    }
    pub fn leave_model(laws: &[ArtifactEnvelope]) -> Model {
        let mut defs: Vec<ObjectTypeDef> = parse(r#"[{"name":"hr.Employee","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"status","type":{"kind":"text"}},{"id":"national_id","type":{"kind":"text"},"constraints":{"maxLength":350000},"markings":["pii"]},{"id":"summary","type":{"kind":"text"},"constraints":{"maxLength":350000},"computed":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":350000},"op":{"kind":"read","path":{"alias":"self","property":"national_id"}}}],"result":0}}}]},{"name":"hr.LeaveRequest","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"employee_id","type":{"kind":"text"}},{"id":"days","type":{"kind":"integer"}},{"id":"created_by","type":{"kind":"text"},"constraints":{"nullable":true},"protected":true}],"links":[{"id":"employee","target":"hr.Employee","cardinality":{"to":"one","from":"many"}}]}]"#);
        let props: Vec<_> = "actionId actionArtifactId actionVersion effectKind object input effectiveInput derivedValues preconditionOutcomes parameterPins ruleBinding trace actor turn transition from to rowOperations".split_ascii_whitespace().map(|id| json!({"id":id,"type":{"kind":"json-ext"},"constraints":{"nullable":true}})).collect();
        defs.push(dec(json!({"name":ACTION_CALL_TYPE,"properties":props})));
        common::model_of(&defs).with_governing_laws(laws).expect("laws")
    }
    fn v(id: u32) -> ValueId { ValueId::from_raw(id) }
    fn prog(lets: Vec<Let>, result: u32) -> CoreProgram { CoreProgram { params: IdxVec::new(), tables: IdxVec::new(), body: Block { lets, result: v(result) } } }
    fn path(alias: &str, hops: &[&str], prop: &str) -> ReadPath { ReadPath { alias: alias.into(), hops: hops.iter().map(|&h| LinkId(h.into())).collect(), property: PropertyId(prop.into()) } }
    fn text_ty(max_bytes: u32) -> CoreType { CoreType::Text { max_bytes } }
    fn int_ty(lo: i64, hi: i64) -> CoreType { CoreType::Int(IntRange { lo, hi }) }
    fn bind(id: u32, ty: CoreType, op: Op) -> Let { Let { id: v(id), ty, op } }
    pub fn actor_stamp() -> CoreProgram {
        let docs: Vec<JVal> = parse(include_str!("fixtures/governed-create.json"));
        let act = docs.iter().find(|d| d["artifactId"] == "ledger.invoice.submit.action").expect("act");
        dec(act["payload"]["derive"][0]["expression"].clone())
    }
    pub fn emp_text_cmp(prop: &str, max_bytes: u32, fun: BinOp, rhs: &str) -> CoreProgram {
        let rhs_len = u32::try_from(rhs.len()).expect("len");
        prog(vec![bind(0, text_ty(max_bytes), Op::Read { path: path("slice", &["emp"], prop) }), bind(1, text_ty(rhs_len), Op::Const { value: Literal::Text(rhs.into()) }), bind(2, CoreType::Bool, Op::Bin { fun, lhs: v(0), rhs: v(1) })], 2)
    }
    pub fn emp_present() -> CoreProgram { prog(vec![bind(0, CoreType::Bool, Op::Exists { path: path("slice", &[], "emp") })], 0) }
    pub fn status_and_used_days() -> CoreProgram {
        let days = int_ty(-1_000_000, 1_000_000);
        let sum = int_ty(-2_000_000, 2_000_000);
        prog(vec![bind(0, text_ty(65_536), Op::Read { path: path("slice", &["emp"], "status") }), bind(1, text_ty(6), Op::Const { value: Literal::Text("active".into()) }), bind(2, CoreType::Bool, Op::Bin { fun: BinOp::Eq, lhs: v(0), rhs: v(1) }), bind(3, days.clone(), Op::Read { path: path("aggregates", &[], "used") }), bind(4, days, Op::Read { path: path("input", &[], "days") }), bind(5, sum, Op::Bin { fun: BinOp::Add, lhs: v(3), rhs: v(4) }), bind(6, int_ty(21, 21), Op::Const { value: Literal::Int(21) }), bind(7, CoreType::Bool, Op::Bin { fun: BinOp::Le, lhs: v(5), rhs: v(6) }), bind(8, CoreType::Bool, Op::Bin { fun: BinOp::And, lhs: v(2), rhs: v(7) })], 8)
    }
    pub fn all_existing_days(read_secret: bool) -> CoreProgram {
        let days = int_ty(-1_000_000, 1_000_000);
        let item = CoreType::Record { members: BTreeMap::from([("days".into(), days.clone())]) };
        let mut step_lets = vec![bind(5, days, Op::Field { record: v(4), field: "days".into() }), bind(6, int_ty(10, 10), Op::Const { value: Literal::Int(10) }), bind(7, CoreType::Bool, Op::Bin { fun: BinOp::Le, lhs: v(5), rhs: v(6) })];
        let (pred, next) = if read_secret {
            step_lets.extend([bind(8, text_ty(350_000), Op::Read { path: path("slice", &["emp"], "national_id") }), bind(9, text_ty(7), Op::Const { value: Literal::Text("unknown".into()) }), bind(10, CoreType::Bool, Op::Bin { fun: BinOp::Ne, lhs: v(8), rhs: v(9) }), bind(11, CoreType::Bool, Op::Bin { fun: BinOp::And, lhs: v(7), rhs: v(10) })]);
            (11, 12)
        } else {
            (7, 8)
        };
        step_lets.push(bind(next, CoreType::Bool, Op::Bin { fun: BinOp::And, lhs: v(3), rhs: v(pred) }));
        prog(vec![bind(0, CoreType::List { elem: Box::new(item), max_len: 10 }, Op::Read { path: path("slice", &[], "existing") }), bind(1, CoreType::Bool, Op::Const { value: Literal::Bool(true) }), bind(2, CoreType::Bool, Op::Fold { list: v(0), init: v(1), acc: v(3), elem: v(4), step: Block { lets: step_lets, result: v(next) } })], 2)
    }
    pub fn all_emps_active() -> CoreProgram {
        let item = CoreType::Record { members: BTreeMap::from([("status".into(), text_ty(65_536))]) };
        let step_lets = vec![bind(5, text_ty(65_536), Op::Field { record: v(4), field: "status".into() }), bind(6, text_ty(6), Op::Const { value: Literal::Text("active".into()) }), bind(7, CoreType::Bool, Op::Bin { fun: BinOp::Eq, lhs: v(5), rhs: v(6) }), bind(8, CoreType::Bool, Op::Bin { fun: BinOp::And, lhs: v(3), rhs: v(7) })];
        prog(vec![bind(0, CoreType::List { elem: Box::new(item), max_len: 10 }, Op::Read { path: path("slice", &[], "all_emps") }), bind(1, CoreType::Bool, Op::Const { value: Literal::Bool(true) }), bind(2, CoreType::Bool, Op::Fold { list: v(0), init: v(1), acc: v(3), elem: v(4), step: Block { lets: step_lets, result: v(8) } })], 2)
    }
    #[allow(clippy::too_many_arguments, reason = "test matrix helper")]
    pub fn call_leave(c: &mut JsonHost, cat: &TypeCatalog<'_>, id: &str, emp: &str, slices: &JVal, aggs: &JVal, conds: &[CoreProgram], mk_lk: bool, stamped: bool, proj: bool) -> &'static str {
        let req_f = if stamped { vec!["id", "employee_id", "days", "created_by"] } else { vec!["id", "employee_id", "days"] };
        let lks = if mk_lk { json!([{"link":"employee","targetType":"hr.Employee","targetIdField":"employee_id"}]) } else { json!([]) };
        let mut act: ActionRoot = dec(json!({"actionId":"hr.submit_leave","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"},"employee_id":{"type":"string"},"days":{"type":"integer"},"created_by":{"type":"string"}},"required":req_f},"outputSchema":{"type":"object","additionalProperties":false,"properties":{}},"derive":[],"slice":slices,"aggregates":aggs,"preconditions":[],"createLinks":lks,"writes":[{"entityKind":"hr.LeaveRequest","change":"created"}],"effectProgram":{"kind":"upsert_input_object","objectIdField":"id","objectKind":"hr.LeaveRequest","entityArtifactId":"hr.LeaveRequest.entity","entityArtifactVersion":"1.0.0","writeMode":{"kind":"create_only"}}}));
        if stamped { act.derive.push(ActionInputDerivation { field: "created_by".into(), expression: actor_stamp(), input_required: false }); }
        act.preconditions = conds.to_vec();
        let bef = c.owner().image().expect("b");
        let req = ActionCall { action: &act, action_artifact_id: "hr.submit_leave.action", action_version: "1.0.0", scope: BTreeMap::from([("orgId".into(), "org_demo".into()), ("environmentId".into(), "dev".into())]), actor: "employee-1".into(), approved_intent: None, input: dec(json!({"id":id,"employee_id":emp,"days":2})), idempotency_key: id.into(), object_type: None, turn: turn(id), trace: None };
        let out = commit_action(c, cat, &req, &ReadAll(proj));
        if out.is_err() { assert_eq!(c.owner().image().expect("a"), bef); }
        match out { Ok(ActionOutcome::Committed { .. }) => "committed", Err(ActionRefusal::TargetNotFound) => "concealed", Err(ActionRefusal::Decision(DecisionRefusal::ClassifiedLinkMutation)) => "classified", o => panic!("{o:?}") }
    }
}
#[cfg(kernel_trace)]
#[path = "../../../verification/kernel-v2/drivers/overlay.rs"]
mod overlay_trace;
#[cfg(kernel_trace)]
#[path = "../../../verification/kernel-v2/drivers/timers.rs"]
mod timers_trace;
use harness::*;

fn laws(cases: u32) -> Settings {
    Settings::new(file!()).cases(cases)
}
type FaultHost<S, const NETWORK: bool = false> = LawSqlite<true, FaultEngine<S>, NETWORK>;

fn assert_host_oracle_cases(labels: &[&str], faults: &[&[&str]], cases: &[fn() -> Coverage]) {
    fn check(case: fn() -> Coverage, labels: &[&str], faults: &[&str]) {
        let cov = case();
        cov.assert_covered(labels);
        cov.assert_covered(faults);
    }
    std::thread::scope(|scope| {
        for (&case, &faults) in cases.iter().zip(faults) {
            scope.spawn(move || check(case, labels, faults));
        }
    });
}
#[test]
fn sqlite_and_durable_object_hosts_refine_the_cell_model() {
    const NONE: &[&str] = &[];
    assert_host_oracle_cases(
        CELL_HOST_LABELS,
        &[NONE; 5],
        &[
            || check_cell_host::<LawSqlite<false>>(&laws(256)),
            || check_cell_host::<LawSqlite<true>>(&laws(256)),
            || check_cell_host::<LawSqlite<false, RestrictedEngine>>(&laws(256)),
            || check_cell_host::<LawSqlite<true, RestrictedEngine>>(&laws(256)),
            || check_cell_host::<LawSqlite<false, DoLawEngine>>(&laws(256)),
        ],
    );
}
#[test]
fn faulted_hosts_refine_the_cell_model() {
    type MemoryFault = LawSqlite<false, FaultEngine<NativeEngine>>;
    const IO: &[&str] = &["cell:fault.io_error"];
    const NETWORK_CRASH: &[&str] = &["cell:fault.crash"];
    const NETWORK_DO: &[&str] = &["cell:fault.crash", "cell:fault.commit_failed"];
    const CRASH: &[&str] = &["cell:fault.crash", "cell:fault.io_error"];
    const DO: &[&str] = &[
        "cell:fault.crash",
        "cell:fault.io_error",
        "cell:fault.commit_failed",
    ];
    assert_host_oracle_cases(
        CELL_FAULT_LABELS,
        &[CRASH, CRASH, DO, IO],
        &[
            || check_cell_host::<FaultHost<NativeEngine>>(&laws(16)),
            || check_cell_host::<FaultHost<RestrictedEngine>>(&laws(16)),
            || check_cell_host::<FaultHost<DoLawEngine>>(&laws(16)),
            || check_cell_host::<MemoryFault>(&laws(norn_testkit::DEFAULT_CASES)),
        ],
    );
    assert_host_oracle_cases(
        CELL_NETWORK_LABELS,
        &[NETWORK_CRASH, NETWORK_DO],
        &[
            || check_cell_host::<FaultHost<NativeEngine, true>>(&laws(12)),
            || check_cell_host::<FaultHost<DoLawEngine, true>>(&laws(12)),
        ],
    );
}

fn put_version(expected: u64) -> CellCommit<LawEvent, LawCommand, LawInput> {
    CellCommit {
        writes: vec![fw_put(law_key(0), FactVersion(expected), law_values(1))],
        ..CellCommit::empty()
    }
}

fn admission_trace<S: LawEngine>(requests: &[u64]) -> Vec<u64> {
    let mut host = LawSqlite::<false, S>::sim_new();
    let mut version = 0_u64;
    requests
        .iter()
        .map(|&expected| {
            let before = host.cell.owner().image().expect("before");
            let result = host.commit(put_version(expected));
            if expected == version {
                result.expect("fresh");
                version = version.checked_add(1).expect("bounded trace");
            } else {
                assert!(
                    matches!(result, Err(CommitError::Conflict { key, expected: e, current })
                if key == law_key(0) && e.0 == expected && current.0 == version),
                    "CAS refusal"
                );
                assert_eq!(host.cell.owner().image().expect("refused"), before);
            }
            let actual = host.load(&law_key(0)).expect("read").version.0;
            assert_eq!(actual, version);
            actual
        })
        .collect()
}

#[test]
fn admission_across_hosts() {
    let compare = |requests: &[u64]| {
        let native = admission_trace::<NativeEngine>(requests);
        assert_eq!(native, admission_trace::<DoLawEngine>(requests));
        native
    };
    hegel(move |tc| {
        let steps = tc.draw(gs::integers::<usize>().min_value(2).max_value(20));
        let mut next = 0u64;
        let requests = (0..steps)
            .map(|_| {
                let version = if tc.draw(gs::booleans()) {
                    next
                } else {
                    tc.draw(gs::integers::<u64>().max_value(20))
                };
                if version == next {
                    next = next.saturating_add(1);
                }
                version
            })
            .collect::<Vec<_>>();
        compare(&requests);
    });
    for actual in [0, 1, 2, 3, 4] {
        for expected in 0..=4 {
            compare(&(0..actual).chain([expected]).collect::<Vec<_>>());
        }
    }
}

#[test]
fn admission_canary_replay() {
    fn step<S: LawEngine>(host: &mut FaultHost<S>, inject: bool) -> u64 {
        if inject {
            host.sim_arm_fault(FaultPlan {
                kind: FaultKind::IoError,
                transaction: 0,
                at_statement: u8::MAX,
            });
        }
        assert_eq!(host.commit(put_version(0)).is_err(), inject);
        assert_eq!(host.sim_disarm_fault(), inject);
        host.load(&law_key(0)).expect("reopen").version.0
    }
    fn replay(mut enabled: bool, failures: usize) -> Vec<(&'static str, u64)> {
        let mut control = FaultHost::<NativeEngine>::sim_new();
        let mut candidate = FaultHost::<CommitsAfterFault<NativeEngine>>::sim_new();
        let mut trace = Vec::new();
        for inject in std::iter::repeat_n(true, failures).chain([false]) {
            let revision = if enabled {
                step(&mut candidate, inject)
            } else {
                step(&mut control, inject)
            };
            if inject && revision != 0 {
                enabled = false;
                trace.push(("stop:refusal-mutated", revision));
            } else {
                trace.push(("control", revision));
            }
        }
        trace
    }
    assert_hegel(8, |tc| {
        let failures = draw(&tc, 1usize..6);
        for (enabled, first) in [(false, ("control", 0)), (true, ("stop:refusal-mutated", 1))] {
            let trace = replay(enabled, failures);
            let mut expected = vec![("control", 0); failures];
            expected[0] = first;
            expected.push(("control", 1));
            assert_eq!(trace, expected);
            assert_eq!(replay(enabled, failures), trace);
        }
    });
}

fn enqueue(id: u8, generation: u64, payload: u8) -> CellCommit<LawEvent, LawCommand, LawInput> {
    CellCommit {
        effects: vec![Effect::Perform(law_command(id, generation, payload))],
        ..CellCommit::empty()
    }
}

#[test]
fn nightly_host_refusals_are_atomic() {
    type Durable = FaultHost<NativeEngine>;
    let delete = |n| FactWrite {
        key: law_key(n),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Delete,
    };
    let read = |version| {
        CellOp::Commit(CellCommit {
            reads: vec![FactExpectation {
                key: law_key(2),
                expected: FactVersion(version),
            }],
            links: vec![lk(law_link_key(0), 0, false, json!({}))],
            ..CellCommit::empty()
        })
    };
    let tombstone = CellOp::Commit(CellCommit {
        writes: vec![delete(2)],
        ..CellCommit::empty()
    });
    for trace in [
        vec![read(0)],
        vec![tombstone.clone(), read(0)],
        vec![tombstone, read(1)],
    ] {
        run_cell_host_sequence::<Durable>(trace).expect("absent, stale or unknown lineage");
    }
    hegel(move |tc| {
        let payload = tc.draw(gs::integers::<u8>());
        let diff = tc.draw(gs::integers::<u8>().min_value(1));
        let mut host = Durable::sim_new();
        let replay = |payload| enqueue(1, 0, payload);
        host.commit(CellCommit {
            writes: [0, 2]
                .map(|n| fw_put(law_key(n), FactVersion::ABSENT, law_values(0)))
                .to_vec(),
            links: vec![lk(
                LinkKey::new(law_key(0), "owner", law_key(2)),
                0,
                true,
                json!({}),
            )],
            ..replay(payload)
        })
        .expect("enqueue");
        let result = host.perform().expect("perform").expect("pending");
        let observation = norn_testkit::cell_host::law_observed(0, 0);
        host.sim_inject(observation.clone());
        host.commit(CellCommit {
            consumes: Some(observation.consumed()),
            writes: vec![delete(1)],
            ..CellCommit::empty()
        })
        .expect("consume observation");
        let before = host.cell.owner().image().expect("before");
        assert!(matches!(host.commit(replay(payload^diff)),
        Err(CommitError::Host(CellError::OutboxReissueRefused { command_id, generation: 0, reason }))
        if command_id == "c1" && reason == norn_kernel::world::outbox_ledger::OutboxLedgerRefusal::PayloadDiverged.to_string()));
        assert_eq!(host.cell.owner().image().expect("after"), before);
        host.commit(replay(payload)).expect("matching replay");
        assert_eq!(host.perform().expect("redelivery"), Some(result));
        assert_eq!(host.sim_executions(), 1);
    });
}

fn mutant() -> Settings {
    Settings::new(file!())
        .without_persistence()
        .max_shrink_iters(1)
}
fn assert_mutant(
    run: Result<Coverage, Failure<CellOp>>,
    laws: &[&str],
    ev: impl Fn(&CellOp) -> bool,
) {
    let f = run.expect_err("mutant");
    assert!(
        laws.iter().any(|&law| f.reason.contains(law)) && f.transitions.iter().any(ev),
        "{f}"
    );
}
#[test]
fn rollback_and_result_mutants_violate_the_model() {
    const LOST: &str =
        "law violated: a perform whose claim or result is lost delivered or executed";
    const REFINES: &str = "host state does not refine the cell model";
    const FAULTED_COMMIT: &str = "law violated: a faulted commit did not fail with a host error";
    fn faulted(op: &CellOp) -> bool {
        matches!(op, CellOp::Faulted(_))
    }
    let mutants: [fn(); 6] = [
        || {
            assert_mutant(
                run_cell_host::<LawSqlite<true, FaultEngine<CommitsAfterFault<NativeEngine>>>>(
                    &mutant(),
                ),
                &[LOST, REFINES],
                faulted,
            );
        },
        || {
            assert_mutant(
                run_cell_host::<LawSqlite<true, FaultEngine<DoLawEngine<RollbackMutant<SWALLOW>>>>>(
                    &mutant(),
                ),
                &[LOST, REFINES],
                faulted,
            );
        },
        || {
            assert_mutant(
                run_cell_host::<LawSqlite<true, FaultEngine<DoLawEngine<RollbackMutant<HIDE>>>>>(
                    &mutant(),
                ),
                &[LOST, FAULTED_COMMIT],
                |o| matches!(o, CellOp::Faulted(f) if f.plan.kind == FaultKind::CommitFails),
            );
        },
        || {
            assert_mutant(
                run_cell_host::<LawSqlite<false, DoLawEngine<RollbackMutant<MISREAD>>>>(&mutant()),
                &["commit outcome differs"],
                |_| true,
            );
        },
        || {
            assert_mutant(
                run_cell_host::<LawSqlite<false, NativeEngine, true, DOUBLE_EXECUTION>>(&mutant()),
                &[REFINES],
                |o| matches!(o, CellOp::Deliver(_) | CellOp::Exchange(_)),
            );
        },
        stale_result_mutant_diverges_from_the_correct_host,
    ];
    norn_testkit::finite::check_property(mutants, |mutant| mutant());
}

fn stale_result_mutant_diverges_from_the_correct_host() {
    let stale = law_command(0, 0, 7);
    let disp = Dispatching {
        prepare: None,
        reissue: Some(enqueue(0, 1, 8)),
    };
    let deliv = Delivery {
        input: law_responder(&stale),
        command: stale,
        route: Route::InOrder,
    };
    let seq = vec![
        CellOp::Commit(enqueue(0, 0, 7)),
        CellOp::Dispatch(Box::new(disp)),
        CellOp::Deliver(Box::new(deliv)),
    ];
    assert_eq!(
        run_cell_host_sequence::<LawSqlite<false, NativeEngine, true>>(seq.clone()),
        Ok(())
    );
    let err = run_cell_host_sequence::<LawSqlite<false, NativeEngine, true, STALE_RESULT>>(seq)
        .expect_err("stale");
    assert!(err.contains("law violated: a result is recorded only"));
}

#[rustfmt::skip]
#[test]
fn forks_never_interfere_with_main_or_each_other() {
    #[derive(Debug, Clone, Copy)]
    struct FP { k: u8, v: u8, enq: bool }
    #[derive(Debug, Clone, Copy)]
    enum Op { Main(FP), MPerf, MClaim, MComp, MSim, Mk(u8, Option<u8>), Stale(Option<u8>), Bad(Option<u8>, bool), Put(u8, FP), Perf(u8), Deliv(u8, u8), Ev(u8), Sim(u8, u8), Drop(u8) }
    use Op::*;
    let id = CellId::try_from("00112233445566778899aabbccddeeff".to_owned()).expect("id");
    let put = |c: &mut LawNative, w: FP| {
        let (k, g) = (law_key(w.k), c.owner().verified_head().expect("h").commits);
        let exp = c.load(&k).expect("ld").version;
        let effects = w.enq.then(|| law_command(w.k, g, w.v)).map(Effect::Perform).into_iter().collect();
        format!("{:?}", c.commit(CellCommit { writes: vec![fw_put(k, exp, law_values(w.v))], events: vec![w.v], effects, ..CellCommit::empty() }))
    };
    let counting = |st, ctr: &Arc<AtomicU64>| { let c = Arc::clone(ctr); SqliteCell::new(st, "law", move |cmd| { c.fetch_add(1, SeqCst); law_resp(cmd) }).expect("c") };
    hegel(move |tc| {
        let (ex, aex, esc) = (Arc::default(), Arc::default(), Arc::default());
        let mk = || HostStore::from_engine_bound(NativeEngine::open_in_memory().expect("o"), law_model(), &id).expect("s");
        let (mut main, mut alone) = (counting(mk(), &ex), counting(mk(), &aex));
        let (mut forks, mut hors): (BTreeMap<u8, LawNative>, BTreeMap<u8, u64>) = (BTreeMap::new(), BTreeMap::new());
        let slot = || tc.draw(gs::integers::<u8>().max_value(2));
        let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(39));
        let ops: Vec<_> = (0..steps).map(|_| {
            let (p, v, f) = (slot(), tc.draw(gs::integers::<u8>()), tc.draw(gs::booleans()).then(slot));
            let w = FP { k: slot(), v, enq: tc.draw(gs::booleans()) };
            tc.draw(gs::sampled_from(&[Main(w), MPerf, MClaim, MComp, MSim, Mk(p, f), Stale(f), Bad(f, w.enq), Put(p, w), Perf(p), Deliv(p, v), Ev(p), Sim(p, v), Drop(p)][..]))
        }).collect();
        let pre = [Main(FP { k: 0, v: 3, enq: true }), Mk(0, None), Perf(0), Deliv(0, 7), Sim(0, 7), Ev(0), Mk(1, Some(0)), MPerf];
        let snap = |m: &LawNative, fs: &BTreeMap<u8, LawNative>| { let mut mp = BTreeMap::from([(None, m.owner().image().expect("i"))]); for (&s, f) in fs { mp.insert(Some(s), f.owner().image().expect("i")); } mp };
        let mut imgs = snap(&main, &forks);
        for op in pre.into_iter().chain(ops) {
            let hit: Option<Option<u8>> = match op {
                Main(w) => { assert_eq!(put(&mut main, w), put(&mut alone, w)); Some(None) }
                MPerf => { let f = |c: &mut LawNative| match c.perform() { Ok(p) => { if let Some(ref x) = p { consume(c, x); } format!("{p:?}") } Err(e @ CellError::PerformOutcomeUnknown { .. }) => format!("{e}"), Err(e) => panic!("{e:?}") }; assert_eq!(f(&mut main), f(&mut alone)); Some(None) }
                MClaim => { let f = |c: &mut LawNative| format!("{:?}", c.claim_perform().expect("cl")); assert_eq!(f(&mut main), f(&mut alone)); Some(None) }
                MComp => { let f = |c: &mut LawNative| c.pending_commands().expect("ob").into_iter().next().map(|k| c.complete_perform(&k, law_resp(&k)).expect("cp").map(|p| { consume(c, &p); k.id.0 })); assert_eq!(f(&mut main), f(&mut alone)); Some(None) }
                MSim => { assert!(matches!(main.simulate_perform(|_| WireInput::Result(0)), Err(CellError::WorldSimulationForbidden))); None }
                Mk(s, from) if !forks.contains_key(&s) => {
                    let par = from.and_then(|f| forks.get(&f)).unwrap_or(&main);
                    let (pw, base) = (par.owner().fork_pin().map_or_else(|| "main".to_owned(), |p| p.world.clone()), par.owner().verified_head().expect("h"));
                    let hor = from.and_then(|f| hors.get(&f).copied()).unwrap_or(base.commits);
                    let (w, st) = (format!("fork-{s}"), par.owner().fork(&format!("fork-{s}"), &base).expect("fk"));
                    assert_eq!(st.image().expect("i").without_fork_pin(), par.owner().image().expect("i").without_fork_pin());
                    assert_eq!(st.fork_pin().map(|p| (&p.world, &p.parent, &p.base)), Some((&w, &pw, &base)));
                    forks.insert(s, counting(st, &esc)); hors.insert(s, hor); Some(Some(s))
                }
                Stale(from) => { let par = from.and_then(|f| forks.get(&f)).unwrap_or(&main); let mut b = par.owner().verified_head().expect("h"); b.commits += 1; assert!(matches!(par.owner().fork("stale", &b), Err(CellError::ForkStaleBase { .. }))); None }
                Bad(from, own) => { let par = from.and_then(|f| forks.get(&f)).unwrap_or(&main); let w = match (own, par.owner().fork_pin()) { (true, Some(p)) => p.world.clone(), (true, None) => "main".into(), (false, _) => String::new() }; assert!(matches!(par.owner().fork(&w, &par.owner().verified_head().expect("h")), Err(CellError::ForkInvalidWorld))); None }
                Put(s, w) => forks.get_mut(&s).map(|f| { put(f, w); Some(s) }),
                Perf(s) => forks.get_mut(&s).map(|f| { let (pend, bef) = (!f.pending_commands().expect("o").is_empty(), f.owner().image().expect("i")); match f.perform() { Err(CellError::WorldPerformForbidden) => assert!(pend && f.owner().image().expect("i") == bef), Ok(Some(p)) => consume(f, &p), Ok(None) => assert!(!pend), Err(e) => panic!("{e}") } Some(s) }),
                Deliv(s, v) => { if let Some(f) = forks.get_mut(&s) { assert!(matches!(f.complete_perform(&law_command(0, 0, v), WireInput::Result(v)), Err(CellError::WorldPerformForbidden))); } None }
                Ev(s) => { if let Some(f) = forks.get(&s) { let (st, hor) = (f.owner(), hors.get(&s).copied()); assert_eq!(st.world(), World::Fork { id: WorldId(format!("fork-{s}")) }); for seq in 1..=st.export_commit_count().expect("h") { assert!(if hor.is_some_and(|h| seq > h) { matches!(st.export_record(seq), Err(CellError::ForkEvidenceForbidden)) } else { matches!(st.export_record(seq), Ok(Some(_))) }); } assert!(matches!(st.transparency_checkpoint(), Err(CellError::ForkEvidenceForbidden))); } None }
                Sim(s, v) => forks.get_mut(&s).map(|f| { if let Some(p) = f.simulate_perform(|_| WireInput::Result(v)).expect("s") { consume(f, &p); } Some(s) }),
                Drop(s) => { forks.remove(&s); hors.remove(&s); None }
                Mk(..) => None,
            };
            let after = snap(&main, &forks);
            for (i, img) in &after { if hit != Some(*i) && let Some(prev) = imgs.get(i) { assert_eq!(img, prev, "{op:?}"); } }
            assert!(after[&None] == alone.owner().image().expect("i") && ex.load(SeqCst) == aex.load(SeqCst) && esc.load(SeqCst) == 0);
            imgs = after;
        }
    });
}

#[test]
fn effective_values_used_by_invariants_match_persisted_numbers_and_nulls() {
    let amt = parse(r#"{"name":"test.Amount","type":{"kind":"integer"}}"#);
    let (int, rf, dcm) = (
        json!({"kind":"integer"}),
        json!({"kind":"ref","name":"test.Amount"}),
        json!({"kind":"decimal","scale":2}),
    );
    let (nc, ic, dc, always) = (
        r#"{"ruleId":"amount_check","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"}},"op":{"kind":"read","path":{"alias":"self","property":"amount"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":6,"ty":{"kind":"bool"},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":2,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"unwrap","value":0}},{"id":3,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":4,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":2,"rhs":3}}],"result":4},"otherwise":{"lets":[{"id":5,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":5}}}],"result":6}}}"#,
        r#"{"ruleId":"amount_check","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"amount"}}},{"id":1,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"const","value":{"kind":"int","value":-1}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1}}],"result":2}}}"#,
        r#"{"ruleId":"amount_check","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":2,"lo":"-792281625142643375935439503.35","hi":"792281625142643375935439503.35"},"op":{"kind":"read","path":{"alias":"self","property":"amount"}}},{"id":1,"ty":{"kind":"decimal","scale":2,"lo":"-792281625142643375935439503.35","hi":"792281625142643375935439503.35"},"op":{"kind":"const","value":{"kind":"decimal","value":"-1.25"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1}}],"result":2}}}"#,
        r#"{"ruleId":"amount_check","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":0}}}"#,
    );
    hegel(move |tc| {
        let magnitude = tc.draw(gs::integers::<i32>().min_value(1).max_value(1000));
        let positive = magnitude.to_string();
        let negative = format!("-{magnitude}");
        for (ty, dv, inv, input, nullable, accepted) in [
            (
                &int,
                negative.as_str(),
                always,
                json!({}),
                true,
                Some(json!(magnitude.saturating_neg())),
            ),
            (&rf, "-1", ic, json!({}), false, None),
            (&rf, &positive, ic, json!({}), false, Some(json!(magnitude))),
            (&int, &negative, nc, json!({}), true, None),
            (
                &int,
                &negative,
                nc,
                json!({"amount":null}),
                true,
                Some(JVal::Null),
            ),
            (&int, "0", ic, json!({"amount":"-1"}), false, None),
            (&dcm, "0", dc, json!({"amount":"-1.25"}), false, None),
            (
                &dcm,
                "0",
                dc,
                json!({"amount":format!("{magnitude}.50")}),
                false,
                Some(parse::<JVal>(&format!("{magnitude}.5"))),
            ),
        ] {
            let def = dec(
                json!({"name":"test.Row","properties":[{"id":"amount","type":ty,"constraints":{"nullable":nullable},"default":dv},{"id":"label","type":{"kind":"text"},"default":"initial"}],"invariants":[{"id":"amount_check","classification":"integrity","rule":parse::<serde_json::Value>(inv),"message":"bad"}]}),
            );
            let mut c =
                mem(Model::from_definitions(&[def], std::slice::from_ref(&amt)).expect("m"));
            let k = FactKey::new("test.Row", "key");
            let bef = c.owner().image().expect("b");
            let r = c.commit(CellCommit {
                writes: vec![fw_put(k.clone(), FactVersion::ABSENT, dec(input))],
                ..CellCommit::empty()
            });
            let vals = serde_json::to_value(c.load(&k).expect("v").values).expect("j");
            if let Some(value) = accepted {
                r.expect("admitted");
                assert_eq!(vals, json!({"amount":value,"label":"initial"}));
                if value.is_null() {
                    let update = json!({"amount":null,"label":"updated"});
                    fact(&mut c, "test.Row", "key", update.clone());
                    assert_eq!(c.load(&k).expect("updated").values, Some(dec(update)));
                }
            } else {
                assert!(
                    matches!(r,Err(CommitError::InvariantViolation{id,outcome,..}) if id.as_str()=="amount_check" && matches!(*outcome,DataQualityOutcome::NotSatisfied))
                );
                assert_eq!(c.owner().image().expect("after"), bef);
                assert!(vals.is_null());
            }
        }
    });
}

#[rustfmt::skip]
#[test]
fn predicate_pins_and_instant_bounds_enforce_membership_and_validity() {
    let em = || model(r#"[{"name":"books.Entry","properties":[{"id":"account","type":{"kind":"text"}},{"id":"booked_on","type":{"kind":"date"}},{"id":"posted_at","type":{"kind":"timestamp","timezone":"offset"},"constraints":{"nullable":true}},{"id":"note","type":{"kind":"text"},"constraints":{"nullable":true}}]}]"#);
    hegel(move |tc| {
        let inc = tc.draw(gs::booleans());
        let q = pred("books.Entry", json!({"filter":{"account":"A"},"window":{"property":"booked_on","kind":"date","start":"2026-11-01","end":"2026-11-30","startInclusive":true,"endInclusive":inc}}));
        let mut c = mem(em());
        #[rustfmt::skip]
        let seeds = [("E1","A","2026-11-01",true),("E2","A","2026-11-30",inc),("E3","B","2026-11-05",false),("E4","A","2026-12-01",false)];
        for (id, a, d, hit) in seeds {
            fact(&mut c, "books.Entry", id, json!({"account":a,"booked_on":d,"note":"s"}));
            assert_eq!(mems(&c, &q).iter().any(|m| m.key.key == id), hit);
        }
        let note = tc.draw(gs::integers::<u8>()).to_string();
        #[rustfmt::skip]
        let muts = [("E4","A","2026-12-02",false),("E3","B","2026-11-06",false),("E5","A","2026-11-10",true),("E3","A","2026-11-06",true),("E1","A","2026-10-31",true),("E5","A","2026-11-10",true)];
        for (id, a, d, stale) in muts {
            let p = ppin(&q, mems(&c, &q));
            fact(&mut c, "books.Entry", id, json!({"account":a,"booked_on":d,"note":note}));
            let cm = CellCommit { predicate_reads: vec![p], ..CellCommit::empty() };
            if stale { assert_eq!(refuse(&mut c, cm).code(), "commit.predicate_read_conflict"); }
            else { c.commit(cm).expect("ok"); }
        }
        let pin = ppin(&q, mems(&c, &q));
        let key = FactKey::new("books.Entry", "E3");
        let ver = c.load(&key).expect("m").version;
        c.commit(CellCommit { writes: vec![FactWrite { key, expected: ver, mutation: FactMutation::Delete }], ..CellCommit::empty() }).expect("d");
        let cm = CellCommit { predicate_reads: vec![pin], ..CellCommit::empty() };
        assert_eq!(refuse(&mut c, cm).code(), "commit.predicate_read_conflict");
    });
    let mut c = mem(em());
    for (id, t) in [("A", "2026-11-01T01:30:00+02:00"), ("B", "2026-11-01T00:00:00Z"), ("C", "2026-10-31T23:59:59Z")] {
        fact(&mut c, "books.Entry", id, json!({"account":"A","booked_on":"2026-11-01","posted_at":t}));
    }
    let q = pred("books.Entry", json!({"window":{"property":"posted_at","kind":"timestamp","start":"2026-10-31T23:00:00Z","end":"2026-11-01T00:00:00Z","startInclusive":false,"endInclusive":false}}));
    let rows = mems(&c, &q);
    assert_eq!(rows.iter().map(|r| r.key.key.as_str()).collect::<Vec<_>>(), ["A", "C"]);
    assert_eq!(c.read_predicate(&q, 1, u64::MAX).expect("q").expect("f").len(), 2);
    assert!(c.read_predicate(&q, 16, 16).expect("q").is_none());
    let (mut rev, mut frn, mut back) = (rows.clone(), rows.clone(), q.clone());
    rev.reverse();
    frn[0].key = FactKey::new("books.Other", "A");
    let w = back.window.as_mut().expect("w");
    std::mem::swap(&mut w.start, &mut w.end);
    for ps in [vec![ppin(&q, rev)], vec![ppin(&q, frn)], vec![ppin(&back, Vec::new())], vec![ppin(&q, rows); 2]] {
        let cm = CellCommit { predicate_reads: ps, ..CellCommit::empty() };
        assert_eq!(refuse(&mut c, cm).code(), "commit.invalid_predicate_read");
    }
}

#[rustfmt::skip]
#[test]
fn interface_and_temporal_links_enforce_cas_and_narrowed_contracts() {
    let im = Model::from_definitions_with_interfaces(&parse::<Vec<_>>(r#"[{"name":"iface.Node","links":[{"id":"rel","target":"iface.Party","cardinality":{"to":"many","from":"many"},"properties":[{"id":"note","type":{"kind":"text"}}]}]},{"name":"iface.A","implements":["iface.Party"]},{"name":"iface.Child","extends":"iface.A"},{"name":"iface.B","implements":["iface.Party"]}]"#), &[], &[parse(r#"{"name":"iface.Party"}"#)]).expect("m");
    hegel(move |tc| {
        let dir = sim_dir();
        let path = dir.path().join("cell.sqlite");
        let open = || jcell(HostStore::open(&path, im.clone(), StoreOptions::default()).expect("s"));
        let mut c = open();
        for (ty, id) in [("iface.Node", "s"), ("iface.Child", "k"), ("iface.B", "k"), ("iface.B", "other")] { fact(&mut c, ty, id, json!({})); }
        let a = edge(("iface.Node", "s"), "rel", ("iface.Child", "k"));
        let al = edge(("iface.Node", "s"), "rel", ("iface.A", "k"));
        let b = edge(("iface.Node", "s"), "rel", ("iface.B", "k"));
        let chg = |k: &LinkKey, v, add| CellCommit { links: vec![lk(k.clone(), v, add, json!({"note":"priv"}))], ..CellCommit::empty() };
        assert_eq!(c.load_link(&b).expect("b").version, FactVersion::ABSENT);
        for ver in 0..tc.draw(gs::integers::<u64>().min_value(1).max_value(5)) {
            let (rm, av) = (ver * 2, ver * 2 + 1);
            assert_eq!(c.commit(chg(&a, rm, true)).expect("a").linked[0].version, FactVersion(av));
            if tc.draw(gs::booleans()) { c = open(); }
            assert_eq!(c.load_link(&a).expect("a"), c.load_link(&al).expect("al"));
            for add in [true, false] { assert!(matches!(refuse(&mut c, chg(&b, 0, add)), CommitError::EffectiveValues { .. })); }
            assert_eq!(c.load_link(&b).expect("b"), LinkState { version: FactVersion::ABSENT, values: None });
            assert!(matches!(refuse(&mut c, chg(&al, rm, false)), CommitError::LinkConflict { current, .. } if current == FactVersion(av)));
            assert_eq!(c.commit(chg(&al, av, false)).expect("r").linked[0].version, FactVersion(av + 1));
            for add in [true, false] { assert!(matches!(refuse(&mut c, chg(&b, 0, add)), CommitError::EffectiveValues { .. })); }
            assert!(matches!(refuse(&mut c, chg(&a, av, true)), CommitError::LinkConflict { .. }));
        }
        let oth = edge(("iface.Node", "s"), "rel", ("iface.B", "other"));
        assert_eq!(c.commit(chg(&oth, 0, true)).expect("o").linked[0].version, FactVersion(1));
    });

    let (t, ch) = ("acme.TemporalBase", "acme.TemporalChild");
    let defs: Vec<ObjectTypeDef> = parse(r#"[{"name":"acme.TemporalBase","links":[{"id":"rel","target":"acme.TemporalBase","cardinality":{"to":"many","from":"many"},"properties":[{"id":"service_date","type":{"kind":"date"},"default":"2024-02-29"},{"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"},"default":"2024-02-29T12:30:00+02:30"},{"id":"shared_at","type":{"kind":"ref","name":"acme.Instant"},"default":"2024-02-29T12:30:00+02:30"}]}]},{"name":"acme.TemporalChild","extends":"acme.TemporalBase","links":[{"id":"rel","target":"acme.TemporalChild","cardinality":{"to":"one","from":"one"}}]}]"#);
    let mut c = mem(Model::from_definitions(&defs, &[parse(r#"{"name":"acme.Instant","type":{"kind":"timestamp","timezone":"offset"}}"#)]).expect("m"));
    for (ty, id) in [(ch, "s1"), (ch, "t1"), (ch, "s2"), (ch, "t2"), (t, "b")] { fact(&mut c, ty, id, json!({})); }
    let add = |s, d, v| CellCommit { links: vec![lk(edge((t, s), "rel", (t, d)), 0, true, v)], ..CellCommit::empty() };
    for v in [json!({"service_date":"2025-02-29"}), json!({"occurred_at":"2025-02-29T10:00:00+00:00"})] {
        assert!(matches!(refuse(&mut c, add("s1", "t1", v)), CommitError::EffectiveValues { .. }));
    }
    assert_eq!(refuse(&mut c, add("s1", "b", json!({}))).code(), "commit.link_target");
    for (s, d, v) in [("s1", "t1", json!({"service_date":"2024-02-29","occurred_at":"2024-02-29T12:30:00+02:30"})), ("s2", "t2", json!({}))] {
        c.commit(add(s, d, v)).expect("ok");
        let got = serde_json::to_string(&c.load_link(&edge((t, s), "rel", (t, d))).expect("r").values.expect("l")).expect("s");
        assert_eq!(parse::<JVal>(&got),json!({"occurred_at":"2024-02-29T10:00:00Z","service_date":"2024-02-29","shared_at":"2024-02-29T10:00:00Z"}));
    }
}

#[test]
fn link_pins_and_deletes_use_concrete_endpoint_identity() {
    hegel(|tc| {
        let cycles = tc.draw(gs::integers::<u64>().min_value(1).max_value(6));
        let mut cell = mem(model(
            r#"[{"name":"acme.Base","links":[{"id":"rel","target":"acme.Base","cardinality":{"to":"many","from":"many"}}]},{"name":"acme.Child","extends":"acme.Base"},{"name":"acme.Other"}]"#,
        ));
        for (ty, key) in [
            ("acme.Child", "s"),
            ("acme.Child", "a"),
            ("acme.Base", "z"),
            ("acme.Other", "o"),
        ] {
            fact(&mut cell, ty, key, json!({}));
        }
        let src = FactKey::new("acme.Child", "s");
        let ea = edge(("acme.Child", "s"), "rel", ("acme.Child", "a"));
        let al = edge(("acme.Base", "s"), "rel", ("acme.Base", "a"));
        let ez = edge(("acme.Child", "s"), "rel", ("acme.Base", "z"));
        let ef = edge(("acme.Child", "s"), "rel", ("acme.Other", "o"));
        let add = |k: &LinkKey, v| lk(k.clone(), v, true, json!({}));
        let rem = |k: &LinkKey, v| lk(k.clone(), v, false, json!({}));
        let del = |ty, k| FactWrite {
            key: FactKey::new(ty, k),
            expected: FactVersion(1),
            mutation: FactMutation::Delete,
        };
        let snap = |host: &JsonHost| {
            host.read_link_targets(&src, "rel", 8, 1024)
                .expect("a")
                .expect("f")
        };
        let pins = |targets| CellCommit {
            link_reads: vec![LinkReadExpectation {
                source: src.clone(),
                link: "rel".into(),
                targets,
            }],
            ..CellCommit::empty()
        };
        let empty = snap(&cell);
        assert_eq!(empty, []);
        #[rustfmt::skip]
    let bads = [(CellCommit { links: vec![add(&ea, 0), add(&al, 0)], ..CellCommit::empty() }, "commit.duplicate_link"), (CellCommit { writes: vec![del("acme.Child", "s"), del("acme.Base", "s")], ..CellCommit::empty() }, "commit.duplicate_key"), (CellCommit { links: vec![add(&ef, 0)], ..CellCommit::empty() }, "commit.link_target"), (CellCommit { links: vec![add(&ea, 0)], writes: vec![del("acme.Base", "a")], ..CellCommit::empty() }, "commit.dangling_link")];
        for (req, code) in bads {
            assert_eq!(refuse(&mut cell, req).code(), code);
        }
        cell.commit(CellCommit {
            links: vec![add(&ea, 0), add(&ez, 0)],
            ..CellCommit::empty()
        })
        .expect("add");
        assert_eq!(
            refuse(&mut cell, pins(empty)).code(),
            "commit.link_read_conflict"
        );
        let read = snap(&cell);
        assert_eq!(read.iter().map(|t| &t.key).collect::<Vec<_>>(), [&ea, &ez]);
        cell.commit(pins(read.clone())).expect("fresh");
        let mut version = 1u64;
        for _ in 0..cycles {
            for m in [rem(&al, version), add(&ea, version.saturating_add(1))] {
                cell.commit(CellCommit {
                    links: vec![m],
                    ..CellCommit::empty()
                })
                .expect("rep");
            }
            version = version.saturating_add(2);
        }
        assert_eq!(
            refuse(&mut cell, pins(read)).code(),
            "commit.link_read_conflict"
        );
        let ds = CellCommit {
            writes: vec![del("acme.Base", "s")],
            ..CellCommit::empty()
        };
        assert_eq!(refuse(&mut cell, ds).code(), "commit.dangling_link");
        cell.commit(CellCommit {
            links: vec![rem(&ea, version), rem(&ez, 1)],
            writes: vec![del("acme.Base", "s")],
            ..CellCommit::empty()
        })
        .expect("rm");
        assert!(!cell.load_link(&al).expect("r").exists());
    });
}

#[rustfmt::skip]
#[test]
fn predicate_reference_law_and_decision_ifc_enforce_link_classification() {
    hegel(|tc| {
    let secret=format!("ssn-{}", tc.draw(gs::integers::<u64>()));
    let mut c = mem(model(r#"[{"name":"ifc.Record","properties":[{"id":"status","type":{"kind":"text"}},{"id":"tag","type":{"kind":"text"}},{"id":"ssn","type":{"kind":"text"},"markings":["pii.ssn"]},{"id":"day","type":{"kind":"date"},"markings":["pii.date"]}]},{"name":"ifc.Public","properties":[{"id":"note","type":{"kind":"text"}}],"links":[{"id":"linked","target":"ifc.Public","cardinality":{"to":"many","from":"many"}}]}]"#));
    for id in ["s", "t"] { fact(&mut c, "ifc.Public", id, json!({"note":"init"})); }
    let ed = edge(("ifc.Public", "s"), "linked", ("ifc.Public", "t"));
    let ssn = json!({"filter":{"ssn":"absent"}});
    let win = json!({"window":{"property":"day","kind":"date","start":"2027-01-01","end":"2027-12-31","startInclusive":true,"endInclusive":true}});
    let pcs = [("empty", ssn.clone(), "pii.ssn"), ("nonmatching", ssn, "pii.ssn"), ("window", win, "pii.date"), ("control", json!({"filter":{"status":"closed"}}), ""), ("dynamic", json!({"filter":{"tag":"absent"}}), "pii.ssn")];
    for (id, fields, lbl) in pcs {
        if id == "nonmatching" {
            for r in ["r1", "r2"] { fact(&mut c, "ifc.Record", r, json!({"status":"open","tag":"pub","ssn":"t","day":"2026-01-15"})); }
            c.commit(CellCommit { reads: vec![FactExpectation { key: FactKey::new("ifc.Record", "r1"), expected: FactVersion(1) }], writes: vec![fw_put(FactKey::new("ifc.Record", "r2"), FactVersion(1), parse(r#"{"status":"open","tag":"der","ssn":"t","day":"2026-01-15"}"#))], ..CellCommit::empty() }).expect("ok");
            let ls = em(&c, "ifc.Record", "r2");
            assert!(ls["status"].is_empty() && ls["tag"].contains(&"pii.ssn".to_owned()) && c.owner().read().fact_occurrence_markings("main", "ifc.Record", "r2", None).expect("o").expect("c").is_empty());
        }
        let q = pred("ifc.Record", fields);
        assert_eq!(mems(&c, &q), []);
        let (pin, rem) = (ppin(&q, Vec::new()), id == "dynamic");
        let chg = lk(ed.clone(), u64::from(rem), !rem, json!({}));
        let mut out = CellCommit { predicate_reads: vec![pin.clone()], writes: vec![fw_put(FactKey::new("ifc.Public", id), FactVersion::ABSENT, parse(r#"{"note":"der"}"#))], ..CellCommit::empty() };
        if lbl.is_empty() { out.links.push(chg); } else { assert!(matches!(refuse(&mut c, CellCommit { predicate_reads: vec![pin], links: vec![chg], ..CellCommit::empty() }), CommitError::ClassifiedLinkMutation)); }
        c.commit(out).expect("admit");
        let ls = em(&c, "ifc.Public", id);
        assert_eq!(ls["note"].contains(&lbl.to_owned()), !lbl.is_empty());
        if lbl.is_empty() { assert!(ls["note"].is_empty() && c.load_link(&ed).expect("e").exists()); }
    }

    let es = json!({"name":"emp","objectType":"hr.Employee","key":{"property":{"from":"input","property":"employee_id"}}});
    let m = leave_model(&[]);
    let (mut lc, cat) = (mem(m.clone()), m.type_catalog());
    fact(&mut lc, "hr.Employee", "E1", json!({"id":"E1","status":"active","national_id":secret}));
    fact(&mut lc, "hr.Employee", "large", json!({"id":"large","status":"active","national_id":"S".repeat(tc.draw(gs::integers::<usize>().min_value(300_000).max_value(340_000)))}));
    let (cln, mrk, summary, whole) = (emp_text_cmp("status", 65_536, BinOp::Eq, "active"), emp_text_cmp("national_id", 350_000, BinOp::Ne, "unknown"), emp_text_cmp("summary", 350_000, BinOp::Ne, ""), emp_present());
    let matrix = [("clean","E1",&cln,true,true),("marked","E1",&mrk,true,true),("marked-fact","E1",&mrk,false,true),("computed","E1",&summary,true,true),("whole","E1",&whole,true,true),("conservative","E1",&cln,true,false),("large-projected","large",&cln,true,true),("large-full","large",&cln,true,false)];
    for (id,e,expr,link,projected) in matrix {
        let expected=if !projected && e=="large" {"concealed"} else if link && (!projected || *expr!=cln) {"classified"} else {"committed"};
        assert_eq!(call_leave(&mut lc,&cat,id,e,&json!([es]),&json!([]),std::slice::from_ref(expr),link,false,projected),expected);
    }
    for (id, e) in [("clean", "E1"), ("large-projected", "large")] { assert!(lc.load_link(&edge(("hr.LeaveRequest", id), "employee", ("hr.Employee", e))).expect("e").exists() && em(&lc, "hr.LeaveRequest", id).values().all(Vec::is_empty)); }
    assert!(em(&lc, "hr.LeaveRequest", "marked-fact")["days"].contains(&"pii".to_owned()));

    let mk_law = |id: &str, prop: &str, max_bytes: u32, fun: &str, rhs: &str| dec::<ArtifactEnvelope>(json!({"artifactId":format!("hr.{id}.law"),"version":"0.1.0","kind":"law","name":id,"namespace":"hr","irVersion":"0.1","lifecycle":"draft","dependencies":[],"scope":{"orgId":"org_demo","environmentId":"dev"},"provenance":{"source":"system","sourcePath":"test"},"payload":{"id":id,"lawVersion":"0.1","modality":{"kind":"always"},"owner":"hr","provenance":{"source":"system","sourcePath":"test"},"rationale":id,"response":{"kind":"predicate","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":max_bytes},"op":{"kind":"read","path":{"alias":"self","hops":["employee"],"property":prop}}},{"id":1,"ty":{"kind":"text","maxBytes":rhs.len()},"op":{"kind":"const","value":{"kind":"text","value":rhs}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":fun,"lhs":0,"rhs":1}}],"result":2}}},"scope":{"objectTypes":["hr.LeaveRequest"],"root":{"kind":"entity","id":"hr.LeaveRequest"}},"severity":"error","subject":"hr.LeaveRequest"}}));
    let (cl, pl) = (mk_law("read_secret", "national_id", 350_000, "ne", "unknown"), mk_law("read_status", "status", 65_536, "eq", "active"));
    for (id, law, mt, st, exp) in [("law-field",&cl,true,false,"classified"),("law-stale",&cl,false,false,"classified"),("law-stamped-stale",&cl,false,true,"classified"),("law-public",&pl,true,false,"committed")] {
        let lm = leave_model(std::slice::from_ref(law));
        let mut cell = mem(lm.clone());
        fact(&mut cell, "hr.Employee", "E1", json!({"id":"E1","status":"active","national_id":"s"}));
        let lcat = if mt { lm.type_catalog().with_governing_laws(lm.law_artifacts()) } else { lm.type_catalog() };
        assert_eq!(call_leave(&mut cell, &lcat, id, "E1", &json!([es]), &json!([]), &[], true, st, true), exp);
    }
    let m2 = leave_model(&[]);
    let (mut sc, scat) = (mem(m2.clone()), m2.type_catalog());
    fact(&mut sc, "hr.Employee", "E1", json!({"id":"E1","status":"active","national_id":"secret"}));
    let ex = json!({"name":"existing","objectType":"hr.LeaveRequest","key":{"predicate":{"filter":{"employee_id":"employee_id"},"maxItems":10}}});
    let cnt = json!([{"name":"used","objectType":"hr.LeaveRequest","filter":{"employee_id":"employee_id"},"aggregate":{"kind":"sum","property":"days"},"maxItems":10}]);
    let s1 = [status_and_used_days(), all_existing_days(false)];
    let s2 = [all_existing_days(true)];
    for (id, conds, exp) in [("stamp", s1.as_slice(), "committed"), ("stamp-classified", s2.as_slice(), "classified")] { assert_eq!(call_leave(&mut sc, &scat, id, "E1", &json!([es, ex]), &cnt, conds, true, true, true), exp); }
    assert_eq!(sc.load(&FactKey::new("hr.LeaveRequest", "stamp")).expect("s").values.expect("l")["created_by"].as_str(), Some("employee-1"));
    let all = json!({"name":"all_emps","objectType":"hr.Employee","key":{"predicate":{"filter":{"id":"employee_id"},"maxItems":10}}});
    let emp_conds = [cln, all_emps_active()];
    for (id, sl) in [("point-first", json!([es, all])), ("predicate-first", json!([all, es]))] { assert_eq!(call_leave(&mut sc, &scat, id, "E1", &sl, &json!([]), &emp_conds, true, true, true), "classified"); }

    let dm = model(r#"[{"name":"ifc.Secret","properties":[{"id":"ssn","type":{"kind":"text"},"markings":["pii"]}]},{"name":"ifc.Public","properties":[{"id":"id","type":{"kind":"text"}}],"links":[{"id":"linked","target":"ifc.Public","cardinality":{"to":"many","from":"many"}}]}]"#);
    let (mut dc, dcat) = (mem(dm.clone()), dm.type_catalog());
    fact(&mut dc, "ifc.Secret", "secret", json!({"ssn":secret}));
    for id in ["s", "t"] { fact(&mut dc, "ifc.Public", id, json!({"id":id})); }
    let psl = load_slice(&dc, ["s", "t"].map(|id| FactKey::new("ifc.Public", id))).expect("p");
    let spf = ObservationId("mapping-bundle:untrusted".into());
    dc.inject(&Observed { id: spf.clone(), provenance: Provenance { source: "ext".into(), source_id: "i".into(), observed_at: LogicalTime::from_millis(500), mapping_version: "1".into() }, input: JsonObject::new() }).expect("o");
    let dout = |op, f, t, cr| -> DecisionOutput {
        let fs: Vec<_> = if cr { [f, t].into_iter().map(|i| json!({"op":"create","objectType":"ifc.Public","key":i,"values":{"id":i}})).collect() } else { Vec::new() };
        dec(json!({"facts":fs,"links":[{"op":op,"sourceType":"ifc.Public","sourceKey":f,"link":"linked","targetType":"ifc.Public","targetKey":t}],"commands":[],"timers":[]}))
    };
    for (id, op, s, t, cr, sp) in [("point-add","add","s","t",false,false),("spoofed-add","add","s","t",false,true),("new-endpoints","add","new-s","new-t",true,false),("point-remove","remove","s","t",false,false)] {
        if op == "remove" { commit_decision(&mut dc, &dcat, &psl, &turn("pub-add"), &dout("add", "s", "t", false)).expect("ok"); }
        let sl = load_slice(&dc, [FactKey::new("ifc.Secret", "secret"), FactKey::new("ifc.Public", s), FactKey::new("ifc.Public", t)]).expect("s");
        let tn = DecisionTurn { consumes: sp.then(|| Consumed::Observation { id: spf.clone() }), ..turn(id) };
        let bef = dc.owner().image().expect("b");
        let refused = commit_decision(&mut dc, &dcat, &sl, &tn, &dout(op, s, t, cr));
        assert!(matches!(refused, Err(DecisionRefusal::ClassifiedLinkMutation)) && !format!("{:?}", refused.as_ref().err()).contains(&secret) && dc.owner().image().expect("a") == bef);
    }
    let q = pred("ifc.Secret", json!({}));
    let pin = ppin(&q, mems(&dc, &q));
    assert!(matches!(refuse(&mut dc, CellCommit { consumes: Some(Consumed::Observation { id: spf }), predicate_reads: vec![pin], links: vec![lk(edge(("ifc.Public", "s"), "linked", ("ifc.Public", "t")), 1, false, json!({}))], ..CellCommit::empty() }), CommitError::ClassifiedLinkMutation));
    });
}

#[rustfmt::skip]
#[test]
fn deterministic_replays_preserve_the_ledger_and_delivered_result_on_reopen() {
    let id = CellId::try_from("00112233445566778899aabbccddeeff".to_owned()).expect("id");
    let run = move |p| {
        let d = sim_dir();
        let path = d.path().join("cell.sqlite");
        let open = || law_cell(NativeEngine::open_unsynced(&path, StoreOptions::default()).expect("e")).expect("r");
        let st = HostStore::open_bound(&path, law_model(), StoreOptions::default(), &id).expect("b");
        let mut c = SqliteCell::new(st, "law", law_resp).expect("h");
        c.commit(CellCommit { effects: vec![Effect::Perform(law_command(0, 0, p))], events: vec![p], writes: vec![fw_put(law_key(0), FactVersion::ABSENT, law_values(p))], ..CellCommit::empty() }).expect("enq");
        let ClaimOutcome::Fresh(cmd) = c.claim_perform().expect("cl") else { panic!("fresh") };
        drop(c);
        let mut c = open();
        assert!(matches!(c.perform(), Err(CellError::PerformOutcomeUnknown { generation: 0, .. })));
        let del = c.complete_perform(&cmd, WireInput::Result(p)).expect("rec").expect("act");
        drop(c);
        let mut c = open();
        assert_eq!(c.perform().expect("redel"), Some(del.clone()));
        consume(&mut c, &del);
        let res = c.owner().image().expect("img");
        drop(c);
        let mut c = open();
        assert!(c.perform().expect("none").is_none() && c.owner().image().expect("re") == res);
        res
    };
    hegel(move |tc| { let p = tc.draw(gs::integers::<u8>()); assert_eq!(run(p), run(p)); });
}

#[rustfmt::skip]
#[test]
fn sqlite_cell_enforces_limit_profile_string_and_collection_bounds() {
    hegel(|tc| {
    let excess=tc.draw(gs::integers::<usize>().min_value(1).max_value(128));
    let mut c = mem(model(r#"[{"name":"example.Task","properties":[{"id":"id","type":{"kind":"text"}},{"id":"title","type":{"kind":"text"}},{"id":"code","type":{"kind":"text"},"constraints":{"maxLength":8}},{"id":"tags","type":{"kind":"json-ext"},"constraints":{"nullable":true}}]}]"#));
    fact(&mut c, "example.Task", "ok", json!({"id":"ok","title":"Buy milk","code":"T1","tags":["a"]}));
    for (id, payload) in [("s", json!({"id":"s","title":"a".repeat(65_536usize.saturating_add(excess)),"code":"T1"})), ("t", json!({"id":"t","title":"ok","code":"1".repeat(8usize.saturating_add(excess))})), ("i", json!({"id":"i","title":"ok","code":"T1","tags":vec!["x"; 1_000usize.saturating_add(excess)]})), ("b", json!({"id":"b","title":"ok","code":"T1","tags":vec!["x".repeat(40_000usize.saturating_add(excess)); 8]}))] {
        assert!(matches!(refuse(&mut c, CellCommit { writes: vec![fw_put(FactKey::new("example.Task", id), FactVersion::ABSENT, dec(payload))], ..CellCommit::empty() }), CommitError::EffectiveValues { .. }), "{id}");
    }
    });
}
