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
    CallbackEngine, CallbackStorage, CallbackStorageEmulator, DefaultEngine, EngineFault,
    EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine, ReadIsolation, SqlEngine, SqlValue,
    Thrown, Transact, validate_bindings, validate_value,
};
use norn_cell::{CellError, ClaimOutcome, HostStore, Model, SqliteCell, StoreOptions};
use norn_ir::{DataQualityOutcome, ObjectTypeDef};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::world::outbox::OutboxState;
use norn_kernel::world::outbox_ledger::ReconciliationDecision;
use norn_kernel::{
    CellCommit, CellHost, Command, CommandId, CommitError, CommitReceipt, Consumed, DueTimer,
    Effect, FactEvent, FactExpectation, FactKey, FactMutation, FactState, FactVersion, FactWrite,
    Generation, LinkKey, LinkMutation, LinkReadExpectation, LinkState, LinkWrite, LogicalTime,
    ObservationId, Observed, OwnedRowsCommitProof, Performed, PredicateObject, PredicateQuery,
    PredicateReadExpectation, PredicateReadMember, Timer, TimerId,
};
use norn_testkit::cell_host::{
    CELL_FAULT_LABELS, CELL_HOST_LABELS, CELL_NETWORK_LABELS, CellOp, Delivery, Dispatching,
    FaultKind, FaultPlan, FaultTarget, Faulted, LAW_OWNER, LawCommand, LawCommit, LawEvent,
    LawInput, LedgerEntry, Route, SimulatedCell, check_cell_host, law_alias, law_command, law_key,
    law_link_key, law_observed, law_responder, law_values, run_cell_host, run_cell_host_sequence,
};
use norn_testkit::hegel::TestCase;
use norn_testkit::{Coverage, Failure, Settings};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value as JVal, from_str, from_value, json};
use std::fmt::Debug;
use std::path::{Path, PathBuf};

type LawCell<S> = SqliteCell<LawEvent, LawCommand, WireInput, S>;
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

impl From<&LawInput> for WireInput {
    fn from(i: &LawInput) -> Self {
        match *i {
            LawInput::Timer(v) => Self::Timer(v),
            LawInput::Result(v) => Self::Result(v),
            LawInput::Observed(v) => Self::Observed(v),
        }
    }
}
impl From<WireInput> for LawInput {
    fn from(i: WireInput) -> Self {
        match i {
            WireInput::Timer(v) => Self::Timer(v),
            WireInput::Result(v) => Self::Result(v),
            WireInput::Observed(v) => Self::Observed(v),
        }
    }
}

fn dec<T: DeserializeOwned>(v: JVal) -> T {
    from_value(v).expect("dec")
}
fn parse<T: DeserializeOwned>(s: &str) -> T {
    from_str(s).expect("parse")
}
fn model(s: &str) -> Model {
    common::model_of(&parse::<Vec<ObjectTypeDef>>(s))
}
fn law_model() -> Model {
    model(
        r#"[{"name":"law.Thing","properties":[{"id":"v","type":{"kind":"integer"}}],"links":[{"id":"rel","target":"law.Thing","cardinality":{"to":"many","from":"many"}},{"id":"owner","target":"law.Thing","cardinality":{"to":"one","from":"many"}}]},{"name":"law.Child","extends":"law.Thing"}]"#,
    )
}
fn fw_put(key: FactKey, expected: FactVersion, values: JsonObject) -> FactWrite {
    FactWrite {
        key,
        expected,
        mutation: FactMutation::Put { values },
    }
}
fn law_due(d: DueTimer<WireInput>) -> DueTimer<LawInput> {
    DueTimer {
        timer: Timer {
            id: d.timer.id,
            due: d.timer.due,
            payload: d.timer.payload.into(),
        },
        incarnation: d.incarnation,
    }
}
fn law_resp(cmd: &Command<LawCommand>) -> WireInput {
    WireInput::from(&law_responder(cmd))
}
fn sim_dir() -> tempfile::TempDir {
    Path::new("/dev/shm")
        .is_dir()
        .then(|| tempfile::tempdir_in("/dev/shm").ok())
        .flatten()
        .unwrap_or_else(|| tempfile::tempdir().expect("tmp"))
}
fn hegel(test: impl Fn(TestCase) + Send + Sync + 'static) {
    norn_testkit::assert_hegel(64, test);
}
fn consume(c: &mut LawCell<NativeEngine>, p: &Performed<WireInput>) {
    c.commit(CellCommit::empty().consuming(Consumed::Result {
        command: p.command.clone(),
        generation: p.generation,
    }))
    .expect("cons");
}
fn mem(m: Model) -> JsonHost {
    SqliteCell::new(
        HostStore::open_in_memory(m).expect("s"),
        "org_demo/dev",
        |c: &Command<JsonObject>| c.payload.clone(),
    )
    .expect("c")
}
fn fact<S: SqlEngine>(c: &mut JsonHost<S>, ty: &str, id: &str, v: JVal) {
    let k = FactKey::new(ty, id);
    let ver = c.load(&k).expect("r").version;
    c.commit(CellCommit {
        writes: vec![fw_put(k, ver, dec(v))],
        ..CellCommit::empty()
    })
    .expect("put");
}
fn edge(s: (&str, &str), n: &str, t: (&str, &str)) -> LinkKey {
    LinkKey::new(FactKey::new(s.0, s.1), n, FactKey::new(t.0, t.1))
}
fn lk(key: LinkKey, e: u64, add: bool, v: JVal) -> LinkWrite {
    LinkWrite {
        key,
        expected: FactVersion(e),
        mutation: if add {
            LinkMutation::Add { values: dec(v) }
        } else {
            LinkMutation::Remove
        },
    }
}
fn refuse<S: SqlEngine>(
    c: &mut JsonHost<S>,
    cm: CellCommit<FactEvent, JsonObject, JsonObject>,
) -> CommitError<CellError> {
    let bef = c.owner().image().expect("b");
    let err = c.commit(cm).expect_err("refuse");
    assert_eq!(c.owner().image().expect("a"), bef);
    err
}
fn law_cell<S: LawEngine>(e: S) -> Result<LawCell<S>, CellError> {
    SqliteCell::new(HostStore::from_engine(e, law_model())?, "law", law_resp)
}
fn wire_commit(
    c: CellCommit<LawEvent, LawCommand, LawInput>,
) -> CellCommit<LawEvent, LawCommand, WireInput> {
    let effects = c
        .effects
        .into_iter()
        .map(|e| match e {
            Effect::Perform(cmd) => Effect::Perform(cmd),
            Effect::Schedule(t) => Effect::Schedule(Timer {
                id: t.id,
                due: t.due,
                payload: WireInput::from(&t.payload),
            }),
            Effect::CancelTimer(id) => Effect::CancelTimer(id),
        })
        .collect();
    CellCommit {
        consumes: c.consumes,
        reads: c.reads,
        writes: c.writes,
        events: c.events,
        effects,
        links: c.links,
        link_reads: c.link_reads,
        predicate_reads: c.predicate_reads,
    }
}

trait LawEngine: SqlEngine + Debug + Sized + 'static {
    const FAULTS: bool = false;
    const COMMIT_FAULTS: bool = false;
    fn open_law_engine(path: Option<&Path>, faults: &FaultSwitch) -> Result<Self, CellError>;
}
impl LawEngine for NativeEngine {
    fn open_law_engine(path: Option<&Path>, _: &FaultSwitch) -> Result<Self, CellError> {
        path.map_or_else(Self::open_in_memory, |p| {
            Self::open_unsynced(p, StoreOptions::default())
        })
    }
}
impl<S: LawEngine> LawEngine for FaultEngine<S> {
    const FAULTS: bool = true;
    const COMMIT_FAULTS: bool = S::COMMIT_FAULTS;
    fn open_law_engine(p: Option<&Path>, f: &FaultSwitch) -> Result<Self, CellError> {
        S::open_law_engine(p, f).map(|i| Self::new(i, f.clone()))
    }
}

#[derive(Debug)]
struct CommitsAfterFault<S> {
    inner: S,
    faults: FaultSwitch,
}
impl<S: LawEngine> LawEngine for CommitsAfterFault<S> {
    fn open_law_engine(p: Option<&Path>, f: &FaultSwitch) -> Result<Self, CellError> {
        S::open_law_engine(p, f).map(|inner| Self {
            inner,
            faults: f.clone(),
        })
    }
}
impl<S: SqlEngine> SqlEngine for CommitsAfterFault<S> {
    delegate_sql_engine!(inner => read_isolation, read_cache_revision, payload_limit, definition_writes, execute, query, execute_batch);
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.inner
            .transaction(|| match f() {
                r @ Err(_) if self.faults.fired() => Ok(r),
                r => r.map(Ok),
            })
            .and_then(|r| r)
    }
}

#[derive(Debug)]
struct Restricted<S>(S);
type RestrictedEngine = Restricted<NativeEngine>;
impl<S: LawEngine> LawEngine for Restricted<S> {
    const COMMIT_FAULTS: bool = S::COMMIT_FAULTS;
    fn open_law_engine(p: Option<&Path>, f: &FaultSwitch) -> Result<Self, CellError> {
        S::open_law_engine(p, f).map(Self)
    }
}
impl<S: SqlEngine> SqlEngine for Restricted<S> {
    delegate_sql_engine!(0 => platform_table_globs, read_isolation, read_cache_revision, payload_limit, definition_writes);
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        let seen = || {
            let rows = self.0.query("SELECT total_changes()", &[]);
            (
                rows.expect("rows"),
                self.0.read_cache_revision().expect("counter"),
            )
        };
        if self.0.read_isolation() != ReadIsolation::ExclusiveSynchronous {
            return self.0.transaction(f);
        }
        let ((rows, counter), mut refused) = (seen(), false);
        let ended = self.0.transaction(|| f().inspect_err(|_| refused = true));
        let (rows_after, counter_after) = seen();
        if refused {
            assert_eq!(
                counter, counter_after,
                "a refused save raised the write counter"
            );
        } else if ended.is_ok() && rows != rows_after {
            assert_ne!(
                counter, counter_after,
                "a save left the write counter alone"
            );
        }
        ended
    }
    fn execute(&self, s: &str, p: &[SqlValue]) -> Result<(), CellError> {
        validate_bindings(s, p)?;
        self.0.execute(s, p)
    }
    fn query(&self, s: &str, p: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        validate_bindings(s, p)?;
        let rows = self.0.query(s, p)?;
        for row in &rows {
            for v in row {
                validate_value(v)?;
            }
        }
        Ok(rows)
    }
    fn execute_batch(&self, s: &str) -> Result<(), CellError> {
        validate_bindings(s, &[])?;
        self.0.execute_batch(s)
    }
}

trait OpenCallbackStorage: CallbackStorage + Debug + Sized + 'static {
    fn over(n: NativeEngine, f: &FaultSwitch) -> Self;
}
impl OpenCallbackStorage for CallbackStorageEmulator {
    fn over(n: NativeEngine, f: &FaultSwitch) -> Self {
        Self::new(n).with_faults(f.clone())
    }
}
impl<S: OpenCallbackStorage> LawEngine for CallbackEngine<S> {
    const COMMIT_FAULTS: bool = true;
    fn open_law_engine(p: Option<&Path>, f: &FaultSwitch) -> Result<Self, CellError> {
        NativeEngine::open_law_engine(p, f).map(|n| Self::new(S::over(n, f)))
    }
}
type CallbackLawEngine<S = CallbackStorageEmulator> = Restricted<CallbackEngine<S>>;

#[derive(Debug)]
struct RollbackMutant<const BUG: u8>(CallbackStorageEmulator);
impl<const BUG: u8> OpenCallbackStorage for RollbackMutant<BUG> {
    fn over(n: NativeEngine, f: &FaultSwitch) -> Self {
        Self(CallbackStorageEmulator::over(n, f))
    }
}
impl<const BUG: u8> CallbackStorage for RollbackMutant<BUG> {
    fn exec(&self, s: &str, p: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.0.exec(s, p)
    }
    fn exec_batch(&self, s: &str) -> Result<(), CellError> {
        self.0.exec_batch(s)
    }
    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.0.definition_writes(f)
    }
}
impl<const BUG: u8> Transact for RollbackMutant<BUG> {
    type Thrown = Thrown;
    fn transaction_sync<F: FnMut() -> Result<(), Thrown>>(&self, cb: &mut F) -> Result<(), Thrown> {
        let mut sw = None;
        let r = self.0.transaction_sync(&mut || match cb() {
            Err(t) if BUG == SWALLOW => {
                sw = Some(t);
                Ok(())
            }
            x => x,
        });
        if BUG == HIDE && matches!(r, Err(Thrown::Storage(_))) {
            return Ok(());
        }
        sw.map_or(r, Err)
    }
    fn rollback_marker(&self) -> Thrown {
        self.0.rollback_marker()
    }
    fn is_rollback_marker(&self, t: &Thrown) -> bool {
        BUG != MISREAD && self.0.is_rollback_marker(t)
    }
    fn callback_reused(&self) -> Thrown {
        self.0.callback_reused()
    }
    fn engine_error(&self, t: &Thrown) -> CellError {
        self.0.engine_error(t)
    }
}

struct LawSqlite<
    const R: bool,
    S: LawEngine = DefaultEngine,
    const N: bool = false,
    const M: u8 = 0,
> {
    cell: LawCell<S>,
    file: Option<(tempfile::TempDir, PathBuf)>,
    faults: FaultSwitch,
    fired: bool,
    extra: u64,
}
impl<const R: bool, S: LawEngine, const N: bool, const M: u8> LawSqlite<R, S, N, M> {
    fn after(&mut self) {
        if self.faults.disarm() {
            self.fired = true;
        }
        if let Some((_, p)) = &self.file {
            let now = self.cell.now();
            self.cell = law_cell(S::open_law_engine(Some(p), &self.faults).expect("reopen"))
                .expect("store");
            self.cell.advance_to(now);
        }
    }
}
impl<const R: bool, S: LawEngine, const N: bool, const M: u8> CellHost for LawSqlite<R, S, N, M> {
    type Event = LawEvent;
    type Command = LawCommand;
    type Input = LawInput;
    type Error = CellError;
    fn load(&self, k: &FactKey) -> Result<FactState, CellError> {
        self.cell.load(k)
    }
    fn load_link(&self, k: &LinkKey) -> Result<LinkState, CellError> {
        self.cell.load_link(k)
    }
    fn commit(
        &mut self,
        c: CellCommit<LawEvent, LawCommand, LawInput>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        let r = self.cell.commit(wire_commit(c));
        self.after();
        r
    }
    fn commit_owned_rows(
        &mut self,
        c: CellCommit<LawEvent, LawCommand, LawInput>,
        p: OwnedRowsCommitProof,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        let r = self.cell.commit_owned_rows(wire_commit(c), p);
        self.after();
        r
    }
    fn perform(&mut self) -> Result<Option<Performed<LawInput>>, CellError> {
        let p = self.cell.perform();
        self.after();
        Ok(p?.map(|p| Performed {
            command: p.command,
            generation: p.generation,
            input: p.input.into(),
        }))
    }
    fn observe(&mut self) -> Result<Option<Observed<LawInput>>, CellError> {
        Ok(self.cell.observe()?.map(|o| Observed {
            id: o.id,
            provenance: o.provenance,
            input: o.input.into(),
        }))
    }
    fn clock(&mut self) -> Result<Option<DueTimer<LawInput>>, CellError> {
        Ok(self.cell.clock()?.map(law_due))
    }
    fn publish(&mut self, r: &CommitReceipt) -> Result<(), CellError> {
        self.cell.publish(r)
    }
}
impl<const R: bool, S: LawEngine, const N: bool, const M: u8> SimulatedCell
    for LawSqlite<R, S, N, M>
{
    const COMMITS_PERFORM_CLAIMS: bool = true;
    const TRACKS_LATE_OUTCOMES: bool = true;
    const CHECKS_LINK_LINEAGE: bool = true;
    const NETWORK: bool = N;
    const FAULT_KINDS: &'static [FaultKind] = match (S::FAULTS, R, S::COMMIT_FAULTS) {
        (false, _, _) => &[],
        (true, false, false) => &[FaultKind::IoError],
        (true, true, false) => &[FaultKind::IoError, FaultKind::Crash],
        (true, false, true) => &[FaultKind::IoError, FaultKind::CommitFails],
        (true, true, true) => &[FaultKind::IoError, FaultKind::Crash, FaultKind::CommitFails],
    };
    fn sim_new() -> Self {
        let faults = FaultSwitch::default();
        let file = R.then(|| {
            let d = sim_dir();
            let p = d.path().join("cell.sqlite");
            (d, p)
        });
        let cell = law_cell(
            S::open_law_engine(file.as_ref().map(|(_, p)| p.as_path()), &faults).expect("e"),
        )
        .expect("s");
        Self {
            cell,
            file,
            faults,
            fired: false,
            extra: 0,
        }
    }
    fn sim_unresolved_claim(&self) -> Result<Option<(CommandId, Generation)>, String> {
        let reader = self.cell.owner().read();
        let Some(head) = reader.head_command().map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let id = head.command.command_id;
        let ledger = reader
            .outbox_ledger(&id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("pending command {id} has no ledger"))?;
        match ledger.head_projection().state {
            OutboxState::Requested | OutboxState::Succeeded | OutboxState::Failed => Ok(None),
            OutboxState::Dispatched { generation } | OutboxState::OutcomeUnknown { generation } => {
                Ok(Some((CommandId(id), Generation(generation))))
            }
            state @ (OutboxState::CompensationPending { .. }
            | OutboxState::Compensated
            | OutboxState::Withdrawn { .. }
            | OutboxState::Consumed { .. }
            | OutboxState::ReconciliationRequired { .. }) => Err(format!(
                "unexpected pending command {id} in state {state:?}"
            )),
        }
    }
    fn sim_arm_fault(&mut self, p: FaultPlan) {
        self.fired = false;
        let kind = match p.kind {
            FaultKind::Crash => EngineFaultKind::Crash,
            FaultKind::IoError => EngineFaultKind::Io,
            FaultKind::CommitFails => EngineFaultKind::Commit,
        };
        self.faults.arm(EngineFault {
            kind,
            transaction: u32::from(p.transaction),
            at_statement: u32::from(p.at_statement),
        });
    }
    fn sim_disarm_fault(&mut self) -> bool {
        let f = self.faults.disarm();
        std::mem::take(&mut self.fired) || f
    }
    #[allow(clippy::wildcard_enum_match_arm, reason = "test harness")]
    fn sim_dispatch(&mut self) -> Result<Option<Command<LawCommand>>, String> {
        let c = self.cell.claim_perform();
        self.after();
        match c.map_err(|e| e.to_string())? {
            ClaimOutcome::Fresh(cmd) => Ok(Some(cmd)),
            _ => Ok(None),
        }
    }
    fn sim_deliver(&mut self, cmd: &Command<LawCommand>, i: &LawInput) -> Result<bool, String> {
        let rec = self.cell.complete_perform(cmd, WireInput::from(i));
        self.after();
        if rec.map_err(|e| e.to_string())?.is_some() {
            return Ok(true);
        }
        if M == DOUBLE_EXECUTION {
            self.extra = self.extra.saturating_add(1);
        }
        if M == STALE_RESULT
            && let Some(h) = self.sim_outbox().into_iter().next()
            && h.id == cmd.id
            && h.generation != cmd.generation
        {
            return self
                .cell
                .complete_perform(&h, WireInput::from(i))
                .map(|r| r.is_some())
                .map_err(|e| e.to_string());
        }
        Ok(false)
    }
    fn sim_authorize_reissue(
        &mut self,
        cmd: &CommandId,
        from: Generation,
        next: Generation,
    ) -> Result<(), String> {
        let r = self.cell.reconcile_outbox(
            cmd,
            from,
            ReconciliationDecision::AuthorizeReissue {
                next_generation: next.0,
            },
            None,
        );
        self.after();
        r.map(|_| ()).map_err(|e| e.to_string())
    }
    fn sim_advance_to(&mut self, now: LogicalTime) {
        self.cell.advance_to(now);
    }
    fn sim_inject(&mut self, o: Observed<LawInput>) {
        self.cell
            .inject(&Observed {
                id: o.id,
                provenance: o.provenance,
                input: WireInput::from(&o.input),
            })
            .expect("inj");
        self.after();
    }
    fn sim_executions(&self) -> u64 {
        self.cell
            .executions()
            .expect("cnt")
            .saturating_add(self.extra)
    }
    fn sim_prior_outcomes(&self) -> Vec<(CommandId, Vec<u64>)> {
        self.cell
            .owner()
            .read()
            .outbox_prior_outcomes()
            .expect("po")
            .into_iter()
            .map(|(id, g)| (CommandId(id), g))
            .collect()
    }
    fn sim_outbox(&self) -> Vec<Command<LawCommand>> {
        self.cell.pending_commands().expect("ob")
    }
    fn sim_timers(&self) -> Vec<DueTimer<LawInput>> {
        self.cell
            .pending_timers()
            .expect("tm")
            .into_iter()
            .map(law_due)
            .collect()
    }
    fn sim_ledger(&self) -> Vec<LedgerEntry<LawEvent>> {
        self.cell
            .commits()
            .expect("lg")
            .into_iter()
            .map(|c| LedgerEntry {
                seq: c.seq,
                consumed: c.consumed,
                written: c.written,
                linked: c.linked,
                events: c.events,
            })
            .collect()
    }
}

#[cfg(kernel_trace)]
#[path = "../../../verification/kernel-v2/drivers/overlay.rs"]
mod overlay_trace;
#[cfg(kernel_trace)]
#[path = "../../../verification/kernel-v2/drivers/timers.rs"]
mod timers_trace;

fn laws(cases: u32) -> Settings {
    Settings::new(file!()).cases(cases)
}
type FaultHost<S, const NETWORK: bool = false> = LawSqlite<true, FaultEngine<S>, NETWORK>;

fn assert_host_oracle_cases(labels: &[&str], faults: &[&[&str]], cases: &[fn() -> Coverage]) {
    std::thread::scope(|scope| {
        for (&case, &faults) in cases.iter().zip(faults) {
            scope.spawn(move || {
                let cov = case();
                cov.assert_covered(labels);
                cov.assert_covered(faults);
            });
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
            || check_cell_host::<LawSqlite<false, CallbackLawEngine>>(&laws(256)),
        ],
    );
}

#[test]
fn faulted_hosts_refine_the_cell_model() {
    type MemoryFault = LawSqlite<false, FaultEngine<NativeEngine>>;
    const IO: &[&str] = &["cell:fault.io_error"];
    const NET_CRASH: &[&str] = &["cell:fault.crash"];
    const NET_CALLBACK: &[&str] = &["cell:fault.crash", "cell:fault.commit_failed"];
    const CRASH: &[&str] = &["cell:fault.crash", "cell:fault.io_error"];
    const CALLBACK: &[&str] = &[
        "cell:fault.crash",
        "cell:fault.io_error",
        "cell:fault.commit_failed",
    ];
    assert_host_oracle_cases(
        CELL_FAULT_LABELS,
        &[CRASH, CRASH, CALLBACK, IO],
        &[
            || check_cell_host::<FaultHost<NativeEngine>>(&laws(16)),
            || check_cell_host::<FaultHost<RestrictedEngine>>(&laws(16)),
            || check_cell_host::<FaultHost<CallbackLawEngine>>(&laws(16)),
            || check_cell_host::<MemoryFault>(&laws(norn_testkit::DEFAULT_CASES)),
        ],
    );
    assert_host_oracle_cases(
        CELL_NETWORK_LABELS,
        &[NET_CRASH, NET_CALLBACK],
        &[
            || check_cell_host::<FaultHost<NativeEngine, true>>(&laws(12)),
            || check_cell_host::<FaultHost<CallbackLawEngine, true>>(&laws(12)),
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
                version = version.checked_add(1).expect("bounded");
            } else {
                assert!(matches!(result, Err(CommitError::Conflict { key, expected: e, current }) if key == law_key(0) && e.0 == expected && current.0 == version));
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
        assert_eq!(native, admission_trace::<CallbackLawEngine>(requests));
        native
    };
    hegel(move |tc| {
        let steps = tc.draw(gs::integers::<usize>().min_value(2).max_value(20));
        let mut next = 0u64;
        let requests: Vec<_> = (0..steps)
            .map(|_| {
                let v = if tc.draw(gs::booleans()) {
                    next
                } else {
                    tc.draw(gs::integers::<u64>().max_value(20))
                };
                if v == next {
                    next = next.saturating_add(1);
                }
                v
            })
            .collect();
        compare(&requests);
    });
    for actual in 0..=4 {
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
        std::iter::repeat_n(true, failures)
            .chain([false])
            .map(|inject| {
                let rev = if enabled {
                    step(&mut candidate, inject)
                } else {
                    step(&mut control, inject)
                };
                if inject && rev != 0 {
                    enabled = false;
                    ("stop:refusal-mutated", rev)
                } else {
                    ("control", rev)
                }
            })
            .collect()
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

#[derive(Clone, Copy)]
struct TypedWrite {
    child: bool,
    put: bool,
}

fn typed_histories(length: usize) -> Vec<Vec<TypedWrite>> {
    let writes = [(false, false), (false, true), (true, false), (true, true)]
        .map(|(child, put)| TypedWrite { child, put });
    (0..length).fold(vec![Vec::new()], |histories, _| {
        histories
            .iter()
            .flat_map(|history| {
                writes.map(|write| history.iter().copied().chain([write]).collect())
            })
            .collect()
    })
}

fn typed_commit<E, C, I>(
    write: TypedWrite,
    version: u64,
    values: JsonObject,
) -> CellCommit<E, C, I> {
    CellCommit {
        writes: vec![FactWrite {
            key: if write.child {
                law_key(2)
            } else {
                law_alias(2)
            },
            expected: FactVersion(version),
            mutation: if write.put {
                FactMutation::Put { values }
            } else {
                FactMutation::Delete
            },
        }],
        ..CellCommit::empty()
    }
}

#[test]
fn a_deletion_is_recorded_under_the_type_the_record_had() {
    for history in typed_histories(4) {
        let (mut version, mut held, mut live) = (0_u64, None, false);
        let commits = history
            .into_iter()
            .map(|write| {
                let commit = typed_commit(write, version, law_values(1));
                let accepted = if write.put {
                    version == 0 || (live && held == Some(write.child))
                } else {
                    !live || held == Some(true) || !write.child
                };
                if accepted {
                    version = version.saturating_add(1);
                    live = write.put;
                    if write.put {
                        held = Some(write.child);
                    }
                }
                CellOp::Commit(commit)
            })
            .collect::<Vec<_>>();
        assert_eq!(
            run_cell_host_sequence::<LawSqlite<false>>(commits.clone()),
            Ok(())
        );
        assert_eq!(
            run_cell_host_sequence::<LawSqlite<false, CallbackLawEngine>>(commits),
            Ok(())
        );
    }
}

#[test]
fn a_deletion_keeps_every_marking_of_the_version_before_it()
-> Result<(), Box<dyn std::error::Error>> {
    let property =
        |markings: &[&str]| json!({"id": "v", "type": {"kind": "integer"}, "markings": markings});
    let mut admitted = Vec::new();
    let subsets: [&[&str]; 4] = [&[], &["law.a"], &["law.b"], &["law.a", "law.b"]];
    for (parent, child) in subsets
        .into_iter()
        .flat_map(|parent| subsets.map(|child| (parent, child)))
    {
        let defs: Vec<ObjectTypeDef> = from_value(json!([
            {"name": "law.Thing", "properties": [property(parent)]},
            {"name": "law.Child", "extends": "law.Thing", "properties": [property(child)]},
        ]))?;
        let Ok(model) = Model::from_definitions(&defs, &[]) else {
            continue;
        };
        admitted.push((parent, child));
        for history in typed_histories(3) {
            let mut cell = mem(model.clone());
            let mut before = std::collections::BTreeSet::new();
            for write in history {
                let version = cell.load(&law_alias(2))?.version.0;
                let Ok(receipt) = cell.commit(typed_commit(write, version, law_values(1))) else {
                    continue;
                };
                for row in receipt.written {
                    let after: std::collections::BTreeSet<String> = cell
                        .owner()
                        .read()
                        .effective_markings(
                            norn_cell::MAIN_WORLD,
                            row.key.object_type.as_str(),
                            &row.key.key,
                            Some(row.version.0),
                        )?
                        .and_then(|markings| markings.get("v").cloned())
                        .into_iter()
                        .flatten()
                        .collect();
                    assert!(before.is_subset(&after), "{before:?} {after:?}");
                    before = after;
                }
            }
        }
    }
    assert!(
        subsets
            .into_iter()
            .all(|own| admitted.contains(&(own, own))),
        "{admitted:?}"
    );
    Ok(())
}

fn enqueue(id: u8, generation: u64, payload: u8) -> CellCommit<LawEvent, LawCommand, LawInput> {
    CellCommit {
        effects: vec![Effect::Perform(law_command(id, generation, payload))],
        ..CellCommit::empty()
    }
}

fn delete_absent(n: u8) -> FactWrite {
    FactWrite {
        key: law_key(n),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Delete,
    }
}

fn read_then_remove_link(n: u8, version: u64) -> CellCommit<LawEvent, LawCommand, LawInput> {
    CellCommit {
        reads: vec![FactExpectation {
            key: law_key(n),
            expected: FactVersion(version),
        }],
        links: vec![lk(law_link_key(0), 0, false, json!({}))],
        ..CellCommit::empty()
    }
}

fn assert_deleted_row_link_refused<const R: bool, S: LawEngine>(n: u8) {
    let tomb = CellCommit {
        writes: vec![delete_absent(n)],
        ..CellCommit::empty()
    };
    let mut host = LawSqlite::<R, S>::sim_new();
    host.commit(tomb.clone()).expect("tombstone");
    let key = law_key(n);
    let reader = host.cell.owner().read();
    let markings = |version| {
        reader
            .effective_markings(
                norn_cell::MAIN_WORLD,
                key.object_type.as_str(),
                &key.key,
                version,
            )
            .expect("lineage")
    };
    assert!(markings(Some(1)).is_some());
    assert_eq!(markings(None), None);
    let before = host.cell.owner().image().expect("before");
    let refusal = host.commit(read_then_remove_link(n, 1));
    assert!(
        matches!(refusal, Err(CommitError::ClassifiedLinkMutation)),
        "{refusal:?}"
    );
    assert_eq!(host.cell.owner().image().expect("after"), before);
    let mut live = LawSqlite::<R, S>::sim_new();
    live.commit(CellCommit {
        writes: vec![fw_put(key, FactVersion::ABSENT, law_values(1))],
        ..CellCommit::empty()
    })
    .expect("live");
    live.commit(read_then_remove_link(n, 1))
        .expect("live unmarked source");
    run_cell_host_sequence::<LawSqlite<R, S>>(vec![
        CellOp::Commit(tomb),
        CellOp::Commit(read_then_remove_link(n, 1)),
    ])
    .expect("lineage");
}

pub(super) fn deleted_row_link_refusal_regression() {
    for n in [2, 0] {
        assert_deleted_row_link_refused::<true, FaultEngine<NativeEngine>>(n);
        assert_deleted_row_link_refused::<false, NativeEngine>(n);
        assert_deleted_row_link_refused::<false, CallbackLawEngine>(n);
    }
}

#[test]
fn nightly_host_refusals_are_atomic() {
    type Durable = FaultHost<NativeEngine>;
    let read = |v| CellOp::Commit(read_then_remove_link(2, v));
    let tomb = CellOp::Commit(CellCommit {
        writes: vec![delete_absent(2)],
        ..CellCommit::empty()
    });
    for trace in [
        vec![read(0)],
        vec![tomb.clone(), read(0)],
        vec![tomb, read(1)],
    ] {
        run_cell_host_sequence::<Durable>(trace).expect("lineage");
    }
    hegel(move |tc| {
        let payload = tc.draw(gs::integers::<u8>());
        let diff = tc.draw(gs::integers::<u8>().min_value(1));
        let mut host = Durable::sim_new();
        let replay = |p| enqueue(1, 0, p);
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
        let obs = law_observed(0, 0);
        host.sim_inject(obs.clone());
        host.commit(CellCommit {
            consumes: Some(obs.consumed()),
            writes: vec![delete_absent(1)],
            ..CellCommit::empty()
        })
        .expect("consume");
        let before = host.cell.owner().image().expect("before");
        assert!(matches!(
            host.commit(replay(payload ^ diff)),
            Err(CommitError::Host(CellError::OutboxReissueRefused { command_id, generation: 0, .. })) if command_id == "c1"
        ));
        assert_eq!(host.cell.owner().image().expect("after"), before);
        host.commit(replay(payload)).expect("matching replay");
        assert_eq!(host.perform().expect("redelivery"), Some(result));
        assert_eq!(host.sim_executions(), 1);
    });
}

fn interrupted_perform(
    kind: FaultKind,
    transaction: u8,
    at_statement: u8,
    prepare: Option<LawCommit>,
) -> CellOp {
    CellOp::Faulted(Box::new(Faulted {
        plan: FaultPlan {
            kind,
            transaction,
            at_statement,
        },
        prepare,
        target: FaultTarget::Perform,
    }))
}

fn interrupted_claim_history(at_statement: u8) -> [CellOp; 12] {
    let put = |n, version, value| fw_put(law_key(n), FactVersion(version), law_values(value));
    let owner = |source, target| {
        lk(
            LinkKey::new(law_key(source), LAW_OWNER, law_key(target)),
            0,
            true,
            json!({}),
        )
    };
    [
        CellOp::Commit(CellCommit {
            writes: vec![put(0, 0, 82), put(2, 0, 82)],
            links: vec![owner(0, 2), owner(0, 0)],
            ..CellCommit::empty()
        }),
        CellOp::Advance(1),
        CellOp::Commit(CellCommit {
            consumes: Some(Consumed::Result {
                command: CommandId("c-unknown".to_owned()),
                generation: Generation(0),
            }),
            writes: vec![put(2, 0, 178), put(2, 1, 19)],
            events: vec![147],
            effects: ["t0", "t1"]
                .map(|id| Effect::CancelTimer(TimerId(id.to_owned())))
                .to_vec(),
            ..CellCommit::empty()
        }),
        CellOp::Perform,
        CellOp::Commit(CellCommit {
            consumes: Some(Consumed::Observation {
                id: ObservationId("o-unknown".to_owned()),
            }),
            reads: vec![FactExpectation {
                key: law_key(1),
                expected: FactVersion(1),
            }],
            ..CellCommit::empty()
        }),
        CellOp::Inject {
            id: 0,
            payload: 249,
        },
        CellOp::Perform,
        CellOp::Inject { id: 2, payload: 43 },
        CellOp::Perform,
        interrupted_perform(FaultKind::Crash, 0, at_statement, Some(enqueue(1, 0, 16))),
        CellOp::Commit(CellCommit {
            writes: vec![put(1, 0, 129), put(2, 0, 129)],
            links: vec![owner(1, 2)],
            ..CellCommit::empty()
        }),
        interrupted_perform(FaultKind::IoError, 0, at_statement, None),
    ]
}

fn last_statement_of_a_claim() -> u8 {
    let leaks = |at_statement: &u8| {
        let history = interrupted_claim_history(*at_statement);
        let (through_claim, _) = history.split_at(10);
        run_cell_host_sequence::<FaultHost<CommitsAfterFault<NativeEngine>>>(through_claim.to_vec())
            .is_err()
    };
    (0..32)
        .rev()
        .find(leaks)
        .expect("a claim has a last statement")
}

fn assert_leak_at_claim<H: SimulatedCell>(history: &[CellOp; 12]) {
    let (prefix, _) = history.split_at(9);
    run_cell_host_sequence::<H>(prefix.to_vec()).expect("clean prefix before claim");
    let (through_claim, _) = history.split_at(10);
    let first = run_cell_host_sequence::<H>(through_claim.to_vec())
        .expect_err("the interrupted claim must already be visible");
    assert!(
        first.contains("host state does not refine the cell model: unresolved claim"),
        "{first}"
    );
    let full =
        run_cell_host_sequence::<H>(history.to_vec()).expect_err("claim leaked before retry");
    assert_eq!(full, first);
}

#[test]
fn failed_claims_are_distinct_from_claims_with_a_lost_result() {
    let last = last_statement_of_a_claim();
    let history = interrupted_claim_history(last);
    run_cell_host_sequence::<FaultHost<NativeEngine>>(history.to_vec()).expect("native history");
    run_cell_host_sequence::<FaultHost<CallbackLawEngine>>(history.to_vec())
        .expect("callback history");
    assert_leak_at_claim::<FaultHost<CommitsAfterFault<NativeEngine>>>(&history);
    assert_leak_at_claim::<FaultHost<CallbackLawEngine<RollbackMutant<SWALLOW>>>>(&history);
    let attempt = |kind, transaction, at_statement| {
        interrupted_perform(kind, transaction, at_statement, None)
    };
    let mut trace = vec![
        CellOp::Commit(enqueue(1, 0, 16)),
        attempt(FaultKind::Crash, 0, last),
        attempt(FaultKind::IoError, 0, last),
        attempt(FaultKind::Crash, 1, u8::MAX),
        CellOp::Perform,
    ];
    run_cell_host_sequence::<FaultHost<NativeEngine>>(trace.clone()).expect("native claim");
    run_cell_host_sequence::<FaultHost<CallbackLawEngine>>(trace.clone()).expect("callback claim");
    trace.truncate(1);
    trace.push(attempt(FaultKind::IoError, 0, u8::MAX));
    let reason =
        run_cell_host_sequence::<FaultHost<CommitsAfterFault<NativeEngine>>>(trace.clone())
            .expect_err("a leaked claim must fail before retry");
    assert!(
        reason.contains("host state does not refine the cell model"),
        "{reason}"
    );
    run_cell_host_sequence::<FaultHost<NativeEngine>>(trace).expect("healthy rollback");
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
    let mutants: [fn(); 6] = [
        || {
            assert_mutant(
                run_cell_host::<LawSqlite<true, FaultEngine<CommitsAfterFault<NativeEngine>>>>(
                    &mutant(),
                ),
                &[LOST, REFINES],
                |o| matches!(o, CellOp::Faulted(_)),
            );
        },
        || {
            assert_mutant(
                run_cell_host::<
                    LawSqlite<true, FaultEngine<CallbackLawEngine<RollbackMutant<SWALLOW>>>>,
                >(&mutant()),
                &[LOST, REFINES],
                |o| matches!(o, CellOp::Faulted(_)),
            );
        },
        || {
            assert_mutant(
                run_cell_host::<
                    LawSqlite<true, FaultEngine<CallbackLawEngine<RollbackMutant<HIDE>>>>,
                >(&mutant()),
                &[LOST, FAULTED_COMMIT],
                |o| matches!(o, CellOp::Faulted(f) if f.plan.kind == FaultKind::CommitFails),
            );
        },
        || {
            assert_mutant(
                run_cell_host::<LawSqlite<false, CallbackLawEngine<RollbackMutant<MISREAD>>>>(
                    &mutant(),
                ),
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
        || {
            let stale = law_command(0, 0, 7);
            let seq = vec![
                CellOp::Commit(enqueue(0, 0, 7)),
                CellOp::Dispatch(Box::new(Dispatching {
                    prepare: None,
                    reissue: Some(enqueue(0, 1, 8)),
                })),
                CellOp::Deliver(Box::new(Delivery {
                    input: law_responder(&stale),
                    command: stale,
                    route: Route::InOrder,
                })),
            ];
            assert_eq!(
                run_cell_host_sequence::<LawSqlite<false, NativeEngine, true>>(seq.clone()),
                Ok(())
            );
            let err =
                run_cell_host_sequence::<LawSqlite<false, NativeEngine, true, STALE_RESULT>>(seq)
                    .expect_err("stale");
            assert!(err.contains("law violated: a result is recorded only"));
        },
    ];
    norn_testkit::finite::check_property(mutants, |m| m());
}

#[test]
fn deterministic_replays_preserve_the_ledger_and_delivered_result_on_reopen() {
    let id = CellId::try_from("00112233445566778899aabbccddeeff".to_owned()).expect("id");
    let run = move |p| {
        let d = sim_dir();
        let path = d.path().join("cell.sqlite");
        let open = || {
            law_cell(NativeEngine::open_unsynced(&path, StoreOptions::default()).expect("e"))
                .expect("r")
        };
        let st =
            HostStore::open_bound(&path, law_model(), StoreOptions::default(), &id).expect("b");
        let mut c = SqliteCell::new(st, "law", law_resp).expect("h");
        c.commit(CellCommit {
            effects: vec![Effect::Perform(law_command(0, 0, p))],
            events: vec![p],
            writes: vec![fw_put(law_key(0), FactVersion::ABSENT, law_values(p))],
            ..CellCommit::empty()
        })
        .expect("enq");
        let ClaimOutcome::Fresh(cmd) = c.claim_perform().expect("cl") else {
            panic!("fresh")
        };
        drop(c);
        let mut c = open();
        assert!(matches!(
            c.perform(),
            Err(CellError::PerformOutcomeUnknown { generation: 0, .. })
        ));
        let del = c
            .complete_perform(&cmd, WireInput::Result(p))
            .expect("rec")
            .expect("act");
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
    hegel(move |tc| {
        let p = tc.draw(gs::integers::<u8>());
        assert_eq!(run(p), run(p));
    });
}

#[test]
#[allow(clippy::too_many_lines, reason = "table-driven cell contract suite")]
fn invariants_predicate_pins_links_and_bounds_enforce_cell_contracts() {
    let mut c = mem(model(
        r#"[{"name":"books.Entry","properties":[{"id":"account","type":{"kind":"text"}},{"id":"booked_on","type":{"kind":"date"}},{"id":"code","type":{"kind":"text"},"constraints":{"maxLength":8}}],"links":[{"id":"rel","target":"books.Entry","cardinality":{"to":"many","from":"many"}}]}]"#,
    ));
    fact(
        &mut c,
        "books.Entry",
        "E1",
        json!({"account":"A","booked_on":"2026-11-01","code":"C1"}),
    );
    fact(
        &mut c,
        "books.Entry",
        "E2",
        json!({"account":"B","booked_on":"2026-11-10","code":"C2"}),
    );
    let q: PredicateQuery = dec(json!({"objectType":"books.Entry","filter":{"account":"A"}}));
    let mems = |h: &JsonHost| -> Vec<PredicateReadMember> {
        h.read_predicate(&q, 16, u64::MAX)
            .expect("r")
            .expect("f")
            .iter()
            .map(PredicateObject::member)
            .collect()
    };
    let pin = PredicateReadExpectation {
        predicate: q.clone(),
        members: mems(&c),
    };
    fact(
        &mut c,
        "books.Entry",
        "E3",
        json!({"account":"A","booked_on":"2026-11-05","code":"C3"}),
    );
    assert_eq!(
        refuse(
            &mut c,
            CellCommit {
                predicate_reads: vec![pin],
                ..CellCommit::empty()
            }
        )
        .code(),
        "commit.predicate_read_conflict"
    );
    let e = edge(("books.Entry", "E1"), "rel", ("books.Entry", "E2"));
    let unlinked = || CellCommit {
        link_reads: vec![LinkReadExpectation {
            source: FactKey::new("books.Entry", "E1"),
            link: "rel".into(),
            held_by: None,
            targets: Vec::new(),
        }],
        ..CellCommit::empty()
    };
    c.commit(unlinked()).expect("empty");
    c.commit(CellCommit {
        links: vec![lk(e.clone(), 0, true, json!({}))],
        ..CellCommit::empty()
    })
    .expect("link");
    assert_eq!(
        refuse(&mut c, unlinked()).code(),
        "commit.link_read_conflict"
    );
    let targets = c
        .read_link_targets(&FactKey::new("books.Entry", "E1"), "rel", 8, 1024)
        .expect("t")
        .expect("f");
    c.commit(CellCommit {
        link_reads: vec![LinkReadExpectation {
            source: FactKey::new("books.Entry", "E1"),
            link: "rel".into(),
            held_by: None,
            targets: targets.clone(),
        }],
        ..CellCommit::empty()
    })
    .expect("fresh");
    c.commit(CellCommit {
        links: vec![lk(e, 1, false, json!({}))],
        ..CellCommit::empty()
    })
    .expect("rm");
    assert_eq!(
        refuse(
            &mut c,
            CellCommit {
                link_reads: vec![LinkReadExpectation {
                    source: FactKey::new("books.Entry", "E1"),
                    link: "rel".into(),
                    held_by: None,
                    targets
                }],
                ..CellCommit::empty()
            }
        )
        .code(),
        "commit.link_read_conflict"
    );
    for (id, code) in [("long", "123456789"), ("huge", &"a".repeat(66_000))] {
        assert!(matches!(
            refuse(
                &mut c,
                CellCommit {
                    writes: vec![fw_put(
                        FactKey::new("books.Entry", id),
                        FactVersion::ABSENT,
                        dec(json!({"account":"A","booked_on":"2026-11-01","code":code}))
                    )],
                    ..CellCommit::empty()
                }
            ),
            CommitError::EffectiveValues { .. }
        ));
    }
    let inv_def: ObjectTypeDef = dec(
        json!({"name":"test.Row","properties":[{"id":"amount","type":{"kind":"integer"},"default":"0"}],"invariants":[{"id":"nonneg","classification":"integrity","rule":{"ruleId":"nonneg","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"amount"}}},{"id":1,"ty":{"kind":"int","lo":0,"hi":0},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":0,"rhs":1}}],"result":2}}},"message":"bad"}]}),
    );
    let mut ic = mem(Model::from_definitions(&[inv_def], &[]).expect("m"));
    assert!(matches!(
        refuse(&mut ic, CellCommit { writes: vec![fw_put(FactKey::new("test.Row", "k"), FactVersion::ABSENT, dec(json!({"amount":-1})))], ..CellCommit::empty() }),
        CommitError::InvariantViolation { id, outcome, .. } if id.as_str() == "nonneg" && matches!(*outcome, DataQualityOutcome::NotSatisfied)
    ));
}
