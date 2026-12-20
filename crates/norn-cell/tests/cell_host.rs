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
    EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine, SqlEngine, SqlValue, Thrown, Transact,
    validate_bindings, validate_value,
};
use norn_cell::{CellError, ClaimOutcome, HostStore, Model, SqliteCell, StoreOptions};
use norn_ir::{DataQualityOutcome, ObjectTypeDef};
use norn_kernel::cell_host::{JsonObject, ObjectTypeName};
use norn_kernel::world::outbox::OutboxState;
use norn_kernel::world::outbox_ledger::ReconciliationDecision;
use norn_kernel::{
    BoundedFact, CellCommit, CellHost, Command, CommandId, CommitError, CommitReceipt, Consumed,
    DueTimer, Effect, FactEvent, FactExpectation, FactKey, FactMutation, FactState, FactVersion,
    FactWrite, Generation, LinkKey, LinkMutation, LinkReadExpectation, LinkReadTarget, LinkState,
    LinkWrite, LogicalTime, ObservationId, Observed, OwnedRowsCommitProof, Performed,
    PredicateActionRead, PredicateObject, PredicateQuery, PredicateReadExpectation,
    PredicateReadMember, Timer, TimerId,
};
use norn_testkit::cell_host::{
    CELL_FAULT_LABELS, CELL_HOST_LABELS, CELL_NETWORK_LABELS, CELL_READ_PIN_LABELS, CellOp,
    Delivery, Dispatching, FaultKind, FaultPlan, FaultTarget, Faulted, LAW_CHILD, LAW_LINK,
    LAW_OWNER, LawCommand, LawCommit, LawEvent, LawInput, LedgerEntry, Route, SimulatedCell,
    check_cell_host, law_alias, law_command, law_key, law_link_key, law_observed, law_responder,
    law_values, run_cell_host, run_cell_host_sequence,
};
use norn_testkit::hegel::TestCase;
use norn_testkit::{Coverage, Failure, Settings};
use std::collections::BTreeMap;
use std::io::Write;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value as JVal, from_str, from_value, json};
use std::fmt::Debug;
use std::path::{Path, PathBuf};

#[path = "cell_host/action_links.rs"]
mod action_links;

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
    delegate_sql_engine!(inner => read_isolation, read_cache_revision, definition_writes, execute, query, execute_batch);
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
    delegate_sql_engine!(0 => platform_table_globs, read_isolation, read_cache_revision, definition_writes, transaction);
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
struct RollbackMutant<const BUG: u8>(CallbackStorageEmulator, FaultSwitch);
impl<const BUG: u8> OpenCallbackStorage for RollbackMutant<BUG> {
    fn over(n: NativeEngine, f: &FaultSwitch) -> Self {
        Self(CallbackStorageEmulator::over(n, f), f.clone())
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
            Err(t) if BUG == SWALLOW && self.1.fired() => {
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
            let reopened = law_cell(S::open_law_engine(Some(p), &self.faults).expect("reopen"));
            if self.fired
                && let Err(error @ CellError::LedgerCorrupt { .. }) = &reopened
            {
                panic!("law violated: corrupt ledger after interruption\n{error:?}");
            }
            self.cell = reopened.expect("store");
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
    fn load_bounded(&self, k: &FactKey, max_bytes: u64) -> Result<Option<BoundedFact>, CellError> {
        self.cell.load_bounded(k, max_bytes)
    }
    fn load_link(&self, k: &LinkKey) -> Result<LinkState, CellError> {
        self.cell.load_link(k)
    }
    fn read_link_targets(
        &self,
        source: &FactKey,
        link: &str,
        max_targets: usize,
        max_key_bytes: u64,
    ) -> Result<Option<Vec<LinkReadTarget>>, CellError> {
        self.cell
            .read_link_targets(source, link, max_targets, max_key_bytes)
    }
    fn read_predicate(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
    ) -> Result<Option<Vec<PredicateObject>>, CellError> {
        self.cell.read_predicate(predicate, max_members, max_bytes)
    }
    fn read_predicate_for_action(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
        authorize: &mut dyn FnMut(&PredicateObject) -> bool,
    ) -> Result<PredicateActionRead, CellError> {
        self.cell
            .read_predicate_for_action(predicate, max_members, max_bytes, authorize)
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
    Settings::new(file!()).at_least_cases(cases)
}
type FaultHost<S, const NETWORK: bool = false> = LawSqlite<true, FaultEngine<S>, NETWORK>;

struct HostCase {
    name: &'static str,
    run: fn(&Settings) -> Result<Coverage, Failure<CellOp>>,
    replay: fn(Vec<CellOp>) -> Result<(), String>,
    labels: &'static [&'static str],
    cases: u32,
}

const fn host<H: SimulatedCell>(
    name: &'static str,
    labels: &'static [&'static str],
    cases: u32,
) -> HostCase {
    HostCase {
        name,
        run: run_cell_host::<H>,
        replay: run_cell_host_sequence::<H>,
        labels,
        cases,
    }
}

const CRASH: &[&str] = &["cell:fault.crash", "cell:fault.io_error"];
const CALLBACK: &[&str] = &[
    "cell:fault.crash",
    "cell:fault.io_error",
    "cell:fault.commit_failed",
];
const NORMAL: &[HostCase] = &[
    host::<LawSqlite<false>>("memory", CELL_READ_PIN_LABELS, 256),
    host::<LawSqlite<true>>("disk", CELL_READ_PIN_LABELS, 256),
    host::<LawSqlite<false, RestrictedEngine>>("restricted-memory", CELL_READ_PIN_LABELS, 256),
    host::<LawSqlite<true, RestrictedEngine>>("restricted-disk", CELL_READ_PIN_LABELS, 256),
    host::<LawSqlite<false, CallbackLawEngine>>("callback", CELL_READ_PIN_LABELS, 256),
];
const FAULTS: &[HostCase] = &[
    host::<FaultHost<NativeEngine>>("disk-fault", CRASH, 24),
    host::<FaultHost<RestrictedEngine>>("restricted-fault", CRASH, 24),
    host::<FaultHost<CallbackLawEngine>>("callback-fault", CALLBACK, 24),
    host::<LawSqlite<false, FaultEngine<NativeEngine>>>(
        "memory-fault",
        &["cell:fault.io_error"],
        64,
    ),
];
const NETWORK: &[HostCase] = &[
    host::<FaultHost<NativeEngine, true>>("network", CRASH, 24),
    host::<FaultHost<CallbackLawEngine, true>>("callback-network", CALLBACK, 24),
];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HostHistory {
    host: String,
    steps: Vec<CellOp>,
}

impl HostHistory {
    fn replay_saved(&self, json: &str) -> Result<(), String> {
        let saved: Self = serde_json::from_str(json).map_err(|error| error.to_string())?;
        if saved.host != self.host || saved.steps != self.steps {
            return Err("encoding changed the host history".into());
        }
        saved.replay()
    }

    fn replay(self) -> Result<(), String> {
        if self.steps.is_empty() {
            return Err("empty host history".into());
        }
        let case = [NORMAL, FAULTS, NETWORK]
            .into_iter()
            .flatten()
            .find(|c| c.name == self.host)
            .ok_or_else(|| format!("unknown host {}", self.host))?;
        (case.replay)(self.steps)
    }
}

fn run_hegel(labels: &[&str], cases: &[HostCase]) {
    assert!(!cases.is_empty());
    std::thread::scope(|scope| {
        for case in cases {
            scope.spawn(move || {
                let settings = laws(case.cases);
                let coverage = (case.run)(&settings).unwrap_or_else(|failure| {
                    if !failure.transitions.is_empty() {
                        let trace = HostHistory {
                            host: case.name.into(),
                            steps: failure.transitions.clone(),
                        };
                        let json = serde_json::to_string(&trace).expect("serialize host failure");
                        let replay = trace.replay_saved(&json);
                        let reproduced = replay.as_ref().is_err_and(|reason| {
                            !reason.is_empty()
                                && reason.lines().next() == failure.reason.lines().next()
                        });
                        let label = if reproduced {
                            "HEGEL_TRACE"
                        } else {
                            "HEGEL_PREFIX"
                        };
                        writeln!(std::io::stderr().lock(), "{label} {json}")
                            .expect("write host history");
                        assert!(
                            reproduced,
                            "only an executed prefix was recovered: {replay:?} vs {failure}"
                        );
                    }
                    panic!("{}: {failure}", case.name);
                });
                let report = json!({
                    "host": case.name,
                    "cases": coverage.cases(),
                    "transitions": coverage.executed_transitions(),
                    "rejected": coverage.rejected_transitions(),
                    "maxDepth": coverage.max_trace_len(),
                    "hits": coverage.iter().collect::<BTreeMap<_, _>>(),
                });
                writeln!(std::io::stderr().lock(), "HEGEL_COVERAGE {report}")
                    .expect("write host coverage");
                coverage.assert_non_vacuous(settings.case_budget(), settings.case_budget());
                assert!(coverage.max_trace_len() >= 16, "{coverage}");
                assert_eq!(coverage.rejected_transitions(), 0, "{coverage}");
                coverage.assert_covered(labels);
                coverage.assert_covered(case.labels);
            });
        }
    });
}

#[test]
#[ignore = "read a saved JSON host history from stdin"]
fn replay_host_history() -> Result<(), String> {
    serde_json::from_reader::<_, HostHistory>(std::io::stdin().lock())
        .map_err(|e| e.to_string())?
        .replay()
}

#[test]
fn sqlite_and_durable_object_hosts_refine_the_cell_model() {
    run_hegel(CELL_HOST_LABELS, NORMAL);
}

#[test]
fn faulted_hosts_refine_the_cell_model() {
    run_hegel(CELL_FAULT_LABELS, FAULTS);
    run_hegel(CELL_NETWORK_LABELS, NETWORK);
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

fn assert_changed_reissue_refused(payload: u8, diff: u8) {
    let mut host = FaultHost::<NativeEngine>::sim_new();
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
}

#[test]
fn historical_refusals_preserve_the_durable_image() {
    assert_changed_reissue_refused(0, 240);
    for id in [0, 2] {
        assert_tombstone_refusal(id);
    }
}

fn assert_tombstone_refusal(id: u8) {
    let read = |version| CellOp::Commit(read_then_remove_link(id, version));
    let tomb = CellOp::Commit(CellCommit {
        writes: vec![delete_absent(id)],
        ..CellCommit::empty()
    });
    for trace in [
        vec![read(0)],
        vec![tomb.clone(), read(0)],
        vec![tomb, read(1)],
    ] {
        for case in NORMAL {
            (case.replay)(trace.clone()).expect("lineage across hosts");
        }
        run_cell_host_sequence::<FaultHost<NativeEngine>>(trace).expect("lineage");
    }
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

fn interrupted_claim_history() -> [CellOp; 12] {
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
        interrupted_perform(FaultKind::Crash, 0, 14, Some(enqueue(1, 0, 16))),
        CellOp::Commit(CellCommit {
            writes: vec![put(1, 0, 129), put(2, 0, 129)],
            links: vec![owner(1, 2)],
            ..CellCommit::empty()
        }),
        interrupted_perform(FaultKind::IoError, 0, 15, None),
    ]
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
    let history = interrupted_claim_history();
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
        attempt(FaultKind::Crash, 0, 14),
        attempt(FaultKind::IoError, 0, 15),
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

#[test]
fn nightly_host_refusals_are_atomic() {
    hegel(|tc| {
        let payload = tc.draw(gs::integers::<u8>());
        let diff = tc.draw(gs::integers::<u8>().min_value(1));
        assert_changed_reissue_refused(payload, diff);
    });
}

fn mutant() -> Settings {
    Settings::new(file!())
        .without_persistence()
        .at_least_cases(64)
}
fn assert_mutant<M: SimulatedCell, H: SimulatedCell>(
    name: &str,
    laws: &[&str],
    ev: impl Fn(&CellOp) -> bool,
) {
    let f = run_cell_host::<M>(&mutant()).expect_err("mutant");
    assert!(
        !f.transitions.is_empty()
            && laws.iter().any(|&law| f.reason.contains(law))
            && f.transitions.iter().any(ev),
        "{f}"
    );
    let saved = serde_json::to_vec(&f.transitions).expect("encode counterexample");
    let decoded: Vec<CellOp> = serde_json::from_slice(&saved).expect("decode counterexample");
    assert_eq!(decoded, f.transitions);
    let replayed = run_cell_host_sequence::<M>(decoded)
        .expect_err("saved transitions must reproduce mutant failure");
    let Some(law) = laws
        .iter()
        .copied()
        .find(|&law| replayed.contains(law) && f.reason.contains(law))
    else {
        panic!("replayed reason mismatch:\nreported: {f}\nreplayed: {replayed}");
    };
    if let Some((_, prefix)) = f.transitions.split_last() {
        run_cell_host_sequence::<M>(prefix.to_vec())
            .expect("prefix before failing transition must succeed on mutant");
    }
    let steps = f.transitions.len();
    run_cell_host_sequence::<H>(f.transitions)
        .expect("mutant counterexample must pass on healthy reference host");
    let report = json!({"mutant":name, "law":law, "steps":steps});
    writeln!(std::io::stderr().lock(), "HOST_MUTANT_COVERAGE {report}")
        .expect("write host controls");
}

#[test]
fn rollback_and_result_mutants_violate_the_model() {
    const LOST: &str =
        "law violated: a perform whose claim or result is lost delivered or executed";
    const REFINES: &str = "host state does not refine the cell model";
    const FAULTED_COMMIT: &str = "law violated: a faulted commit did not fail with a host error";
    const STALE: &str = "law violated: a result is recorded only";
    const ROLLBACK: &[&str] = &[
        LOST,
        REFINES,
        "law violated: corrupt ledger after interruption",
    ];
    let mutants: [fn(); 6] = [
        || {
            assert_mutant::<
                LawSqlite<true, FaultEngine<CommitsAfterFault<NativeEngine>>>,
                FaultHost<NativeEngine>,
            >("commit-after-fault", ROLLBACK, |o| {
                matches!(o, CellOp::Faulted(_))
            });
        },
        || {
            assert_mutant::<
                LawSqlite<true, FaultEngine<CallbackLawEngine<RollbackMutant<SWALLOW>>>>,
                FaultHost<CallbackLawEngine>,
            >("swallow-rollback", ROLLBACK, |o| {
                matches!(o, CellOp::Faulted(_))
            });
        },
        || {
            assert_mutant::<
                LawSqlite<true, FaultEngine<CallbackLawEngine<RollbackMutant<HIDE>>>>,
                FaultHost<CallbackLawEngine>,
            >(
                "hide-commit-failure",
                &[LOST, FAULTED_COMMIT],
                |o| matches!(o, CellOp::Faulted(f) if f.plan.kind == FaultKind::CommitFails),
            );
        },
        || {
            assert_mutant::<
                LawSqlite<false, CallbackLawEngine<RollbackMutant<MISREAD>>>,
                LawSqlite<false, CallbackLawEngine>,
            >("misread-commit", &["commit outcome differs"], |_| true);
        },
        || {
            assert_mutant::<
                LawSqlite<false, NativeEngine, true, DOUBLE_EXECUTION>,
                LawSqlite<false, NativeEngine, true>,
            >("double-execution", &[REFINES], |o| {
                matches!(o, CellOp::Deliver(_) | CellOp::Exchange(_))
            });
        },
        || {
            assert_mutant::<
                LawSqlite<false, NativeEngine, true, STALE_RESULT>,
                LawSqlite<false, NativeEngine, true>,
            >("stale-result", &[STALE], |o| {
                matches!(o, CellOp::Deliver(_))
            });
        },
    ];
    norn_testkit::finite::check_property(mutants, |m| m());
}

#[test]
fn hegel_seed_replay_and_shrinking_match_executed_transitions() {
    type NetHealthy = LawSqlite<false, NativeEngine, true>;
    type NetDouble = LawSqlite<false, NativeEngine, true, DOUBLE_EXECUTION>;
    let unshrunk_settings = Settings::new(file!())
        .without_persistence()
        .seed(0x5eed_cafe_0001)
        .exact_cases(32)
        .without_shrinking();
    let shrunk_settings = Settings::new(file!())
        .without_persistence()
        .seed(0x5eed_cafe_0001)
        .exact_cases(32);
    let first_unshrunk = run_cell_host::<NetDouble>(&unshrunk_settings).expect_err("unshrunk");
    let second_unshrunk = run_cell_host::<NetDouble>(&unshrunk_settings).expect_err("replay");
    assert_eq!(first_unshrunk, second_unshrunk);
    let shrunk = run_cell_host::<NetDouble>(&shrunk_settings).expect_err("shrunk");
    let shrunk_again = run_cell_host::<NetDouble>(&shrunk_settings).expect_err("shrunk replay");
    assert_eq!(shrunk, shrunk_again);
    assert!(
        !shrunk.transitions.is_empty()
            && shrunk.transitions.len() <= first_unshrunk.transitions.len()
            && shrunk
                .reason
                .contains("host state does not refine the cell model"),
        "unexpected shrink outcome:\nunshrunk: {first_unshrunk}\nshrunk: {shrunk}"
    );
    for failure in [&first_unshrunk, &shrunk] {
        let err = run_cell_host_sequence::<NetDouble>(failure.transitions.clone())
            .expect_err("reported transitions must reproduce failure");
        assert!(
            err.contains("host state does not refine the cell model"),
            "{err}"
        );
        if let Some((_, prefix)) = failure.transitions.split_last() {
            run_cell_host_sequence::<NetDouble>(prefix.to_vec())
                .expect("prefix before failing transition must succeed");
        }
        run_cell_host_sequence::<NetHealthy>(failure.transitions.clone())
            .expect("counterexample must pass on healthy host");
    }
    let seeded = Settings::new(file!())
        .without_persistence()
        .seed(0x5eed_cafe_0002)
        .exact_cases(8)
        .transitions(1..16);
    let cov_a = check_cell_host::<LawSqlite<false>>(&seeded);
    let cov_b = check_cell_host::<LawSqlite<false>>(&seeded);
    assert_eq!(cov_a, cov_b);
    assert_eq!(seeded.case_budget(), 8);
    cov_a.assert_non_vacuous(seeded.case_budget(), seeded.case_budget());
    assert_eq!(cov_a.rejected_transitions(), 0, "{cov_a}");
    assert!(cov_a.max_trace_len() >= 1, "{cov_a}");
}

fn read_pin_commits(alias: bool) -> [LawCommit; 6] {
    let rel_01 = LinkKey::new(law_key(0), LAW_LINK, law_key(1));
    let rel_02 = LinkKey::new(law_key(0), LAW_LINK, law_key(2));
    let target = if alias { law_alias(2) } else { law_key(2) };
    let own_02 = LinkKey::new(law_key(0), LAW_OWNER, target.clone());
    let child_pred = PredicateQuery {
        object_type: ObjectTypeName(LAW_CHILD.to_owned()),
        filter: BTreeMap::new(),
        window: None,
    };
    [
        CellCommit {
            writes: vec![
                fw_put(law_key(0), FactVersion::ABSENT, law_values(10)),
                fw_put(law_key(1), FactVersion::ABSENT, law_values(20)),
                fw_put(law_key(2), FactVersion::ABSENT, law_values(30)),
            ],
            links: vec![
                lk(rel_01.clone(), 0, true, json!({})),
                lk(
                    LinkKey::new(law_key(0), LAW_LINK, target),
                    0,
                    true,
                    json!({}),
                ),
                lk(own_02, 0, true, json!({})),
            ],
            ..CellCommit::empty()
        },
        CellCommit {
            writes: vec![fw_put(law_key(2), FactVersion(1), law_values(31))],
            link_reads: vec![LinkReadExpectation {
                source: law_key(0),
                link: LAW_LINK.to_owned(),
                targets: vec![
                    LinkReadTarget {
                        key: rel_01.clone(),
                        version: FactVersion(1),
                    },
                    LinkReadTarget {
                        key: rel_02,
                        version: FactVersion(1),
                    },
                ],
            }],
            predicate_reads: vec![PredicateReadExpectation {
                predicate: child_pred.clone(),
                members: vec![PredicateReadMember {
                    key: law_key(2),
                    version: FactVersion(1),
                }],
            }],
            ..CellCommit::empty()
        },
        CellCommit {
            link_reads: vec![LinkReadExpectation {
                source: law_key(0),
                link: LAW_LINK.to_owned(),
                targets: Vec::new(),
            }],
            ..CellCommit::empty()
        },
        CellCommit {
            predicate_reads: vec![PredicateReadExpectation {
                predicate: child_pred,
                members: vec![PredicateReadMember {
                    key: law_key(2),
                    version: FactVersion(1),
                }],
            }],
            ..CellCommit::empty()
        },
        CellCommit {
            writes: vec![fw_put(law_alias(2), FactVersion(2), law_values(32))],
            ..CellCommit::empty()
        },
        CellCommit {
            writes: vec![FactWrite {
                key: law_key(1),
                expected: FactVersion(1),
                mutation: FactMutation::Delete,
            }],
            links: vec![lk(rel_01, 1, false, json!({}))],
            ..CellCommit::empty()
        },
    ]
}

fn assert_read_pins<H: SimulatedCell>(alias: bool) {
    let [
        setup,
        update,
        stale_link,
        stale_predicate,
        wrong_type,
        delete,
    ] = read_pin_commits(alias);
    let mut host = H::sim_new();
    host.commit(setup).expect("setup");
    let mut duplicate = update.clone();
    duplicate.reads.push(FactExpectation {
        key: law_alias(2),
        expected: FactVersion(1),
    });
    assert!(matches!(
        host.commit(duplicate),
        Err(CommitError::DuplicateKey { key }) if key == law_key(2)
    ));
    host.commit(update).expect("fresh link and predicate pins");
    for key in [law_key(2), law_alias(2)] {
        assert_eq!(
            host.load_bounded(&key, 4096).expect("load"),
            Some(BoundedFact {
                concrete_type: Some(ObjectTypeName(LAW_CHILD.to_owned())),
                state: FactState {
                    version: FactVersion(2),
                    values: Some(law_values(31))
                }
            })
        );
    }
    assert!(matches!(
        host.commit(stale_link),
        Err(CommitError::LinkReadConflict { source_key, link })
            if source_key == law_key(0) && link == LAW_LINK
    ));
    assert!(matches!(
        host.commit(stale_predicate),
        Err(CommitError::PredicateReadConflict { object_type }) if object_type.as_str() == LAW_CHILD
    ));
    assert!(matches!(
        host.commit(wrong_type),
        Err(CommitError::TypeMismatch { key, concrete })
            if key == law_alias(2) && concrete.as_str() == LAW_CHILD
    ));
    host.commit(delete).expect("remove incident link and fact");
    let targets = host
        .read_link_targets(&law_key(0), LAW_OWNER, 1, 4096)
        .expect("owner read")
        .expect("bounded");
    let stored = if alias { law_alias(2) } else { law_key(2) };
    assert_eq!(
        targets,
        vec![LinkReadTarget {
            key: LinkKey::new(law_key(0), LAW_OWNER, stored),
            version: FactVersion(1)
        }]
    );
    let declared = LinkKey::new(law_key(0), LAW_OWNER, law_alias(2));
    host.commit(CellCommit {
        link_reads: vec![LinkReadExpectation {
            source: law_key(0),
            link: LAW_OWNER.to_owned(),
            targets,
        }],
        links: vec![lk(declared.clone(), 1, true, json!({}))],
        ..CellCommit::empty()
    })
    .expect("reassert owner at its declared type");
    assert_eq!(
        host.read_link_targets(&law_key(0), LAW_OWNER, 1, 4096)
            .expect("owner after reset"),
        Some(vec![LinkReadTarget {
            key: declared,
            version: FactVersion(2)
        }])
    );
}

#[test]
fn host_replay_and_independent_observables_regression() {
    let names = [NORMAL, FAULTS, NETWORK]
        .into_iter()
        .flatten()
        .map(|case| case.name)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(names.len(), NORMAL.len() + FAULTS.len() + NETWORK.len());
    for alias in [false, true] {
        assert_read_pins::<norn_testkit::cell_host::MemoryCell<LawEvent, LawCommand, LawInput>>(
            alias,
        );
        assert_read_pins::<LawSqlite<false>>(alias);
        assert_read_pins::<LawSqlite<true>>(alias);
        assert_read_pins::<LawSqlite<false, CallbackLawEngine>>(alias);
    }
    for (name, alias) in ["memory", "disk", "callback"]
        .into_iter()
        .flat_map(|name| [(name, false), (name, true)])
    {
        let history = HostHistory {
            host: name.into(),
            steps: read_pin_commits(alias)
                .into_iter()
                .map(CellOp::Commit)
                .collect(),
        };
        let json = serde_json::to_string(&history).expect("encode history");
        assert_eq!(history.replay_saved(&json), Ok(()));
        assert!(
            history
                .replay_saved(r#"{"host":"memory","steps":["Perform"]}"#)
                .is_err()
        );
    }
    assert!(
        HostHistory {
            host: "missing".into(),
            steps: vec![CellOp::Perform]
        }
        .replay()
        .is_err()
    );
    assert!(
        HostHistory {
            host: "disk".into(),
            steps: vec![]
        }
        .replay()
        .is_err()
    );
    let stale = law_command(0, 0, 7);
    let stale_seq = vec![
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
        run_cell_host_sequence::<LawSqlite<false, NativeEngine, true>>(stale_seq.clone()),
        Ok(())
    );
    let err =
        run_cell_host_sequence::<LawSqlite<false, NativeEngine, true, STALE_RESULT>>(stale_seq)
            .expect_err("stale");
    assert!(err.contains("law violated: a result is recorded only"));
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
    c.commit(CellCommit {
        links: vec![lk(e.clone(), 0, true, json!({}))],
        ..CellCommit::empty()
    })
    .expect("link");
    let targets = c
        .read_link_targets(&FactKey::new("books.Entry", "E1"), "rel", 8, 1024)
        .expect("t")
        .expect("f");
    c.commit(CellCommit {
        link_reads: vec![LinkReadExpectation {
            source: FactKey::new("books.Entry", "E1"),
            link: "rel".into(),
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
