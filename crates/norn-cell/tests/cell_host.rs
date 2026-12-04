#![cfg(feature = "native")]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]
//! SQLite host refinement, fork isolation, and commit admission.

use super::common::{self, delegate_sql_engine};

use std::fmt::Debug;
use std::path::{Path, PathBuf};

use norn_cell::engine::{
    DefaultEngine, DoEngine, DoStorage, DoStorageEmulator, EngineFault, EngineFaultKind,
    FaultEngine, FaultSwitch, NativeEngine, SqlEngine, SqlValue, Thrown, Transact,
    validate_bindings, validate_value,
};
use norn_cell::{CellError, CellStore, ClaimOutcome, Model, SqliteCell, StoreOptions};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    CellCommit, CellHost, Command, CommandId, CommitError, CommitReceipt, Consumed, DueTimer,
    Effect, FactKey, FactMutation, FactState, FactVersion, FactWrite, Generation, LinkKey,
    LinkMutation, LinkReadExpectation, LinkState, LinkWrite, LogicalTime, Observed,
    OwnedRowsCommitProof, Performed, PredicateObject, PredicateQuery, PredicateReadExpectation,
    PredicateReadMember, Timer,
};
use norn_testkit::Settings;
use norn_testkit::cell_host::{
    CELL_FAULT_LABELS, CELL_HOST_LABELS, CELL_NETWORK_LABELS, CellOp, Delivery, Dispatching,
    FaultKind, FaultPlan, LawCommand, LawEvent, LawInput, LedgerEntry, Route, SimulatedCell,
    check_cell_host, law_command, law_key, law_responder, law_values, run_cell_host,
    run_cell_host_sequence,
};
use norn_testkit::expect_test::expect;
use norn_testkit::hegel::{Hegel, Settings as HegelSettings, TestCase, generators as gs};
use serde::{Deserialize, Serialize};
use serde_json::json;

// ------------------------------------------------------------------ laws
/// `LawInput` with serde, so the SQLite driver can store it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum WireInput {
    Timer(u8),
    Result(u8),
    Observed(u8),
}

impl From<&LawInput> for WireInput {
    fn from(input: &LawInput) -> Self {
        match input {
            LawInput::Timer(value) => Self::Timer(*value),
            LawInput::Result(value) => Self::Result(*value),
            LawInput::Observed(value) => Self::Observed(*value),
        }
    }
}

impl From<WireInput> for LawInput {
    fn from(input: WireInput) -> Self {
        match input {
            WireInput::Timer(value) => Self::Timer(value),
            WireInput::Result(value) => Self::Result(value),
            WireInput::Observed(value) => Self::Observed(value),
        }
    }
}

fn law_due(due: DueTimer<WireInput>) -> DueTimer<LawInput> {
    let Timer {
        id,
        due: at,
        payload,
    } = due.timer;
    DueTimer {
        timer: Timer {
            id,
            due: at,
            payload: payload.into(),
        },
        incarnation: due.incarnation,
    }
}

fn law_model() -> Model {
    common::model_of(&[
        serde_json::from_value(json!({
            "name": "law.Thing",
            "properties": [{ "id": "v", "type": { "kind": "integer" } }],
            "links": [
                { "id": "rel", "target": "law.Thing", "cardinality": { "to": "many", "from": "many" } },
                { "id": "owner", "target": "law.Thing", "cardinality": { "to": "one", "from": "many" } }
            ]
        }))
        .expect("decodes"),
        serde_json::from_value(json!({ "name": "law.Child", "extends": "law.Thing" }))
            .expect("decodes"),
    ])
}

fn fw_put(key: FactKey, expected: FactVersion, values: JsonObject) -> FactWrite {
    FactWrite {
        key,
        expected,
        mutation: FactMutation::Put { values },
    }
}

fn w_commit<E, C, I>(writes: Vec<FactWrite>) -> CellCommit<E, C, I> {
    CellCommit {
        writes,
        ..CellCommit::empty()
    }
}

fn lw_commit<E, C, I>(links: Vec<LinkWrite>) -> CellCommit<E, C, I> {
    CellCommit {
        links,
        ..CellCommit::empty()
    }
}

type LawCell<S> = SqliteCell<LawEvent, LawCommand, WireInput, S>;

fn law_cell_responder(command: &Command<LawCommand>) -> WireInput {
    WireInput::from(&law_responder(command))
}

/// Injected crashes require reopen, so use a RAM-backed file when available.
fn simulator_dir() -> tempfile::TempDir {
    let shm = Path::new("/dev/shm");
    shm.is_dir()
        .then(|| tempfile::tempdir_in(shm).ok())
        .flatten()
        .unwrap_or_else(|| tempfile::tempdir().expect("tempdir"))
}

trait LawEngine: SqlEngine + Debug + Sized + 'static {
    const FAULTS: bool = false;
    const COMMIT_FAULTS: bool = false;

    fn open_law_engine(path: Option<&Path>, faults: &FaultSwitch) -> Result<Self, CellError>;
}

impl LawEngine for NativeEngine {
    fn open_law_engine(path: Option<&Path>, _: &FaultSwitch) -> Result<Self, CellError> {
        path.map_or_else(Self::open_in_memory, |path| {
            Self::open_unsynced(path, StoreOptions::default())
        })
    }
}

impl<S: LawEngine> LawEngine for FaultEngine<S> {
    const FAULTS: bool = true;
    const COMMIT_FAULTS: bool = S::COMMIT_FAULTS;

    fn open_law_engine(path: Option<&Path>, faults: &FaultSwitch) -> Result<Self, CellError> {
        S::open_law_engine(path, faults).map(|inner| Self::new(inner, faults.clone()))
    }
}

/// A mutant that commits the writes of an operation after its fault fires.
#[derive(Debug)]
struct CommitsAfterFault<S> {
    inner: S,
    faults: FaultSwitch,
}

impl<S: LawEngine> LawEngine for CommitsAfterFault<S> {
    fn open_law_engine(path: Option<&Path>, faults: &FaultSwitch) -> Result<Self, CellError> {
        S::open_law_engine(path, faults).map(|inner| Self {
            inner,
            faults: faults.clone(),
        })
    }
}

impl<S: SqlEngine> SqlEngine for CommitsAfterFault<S> {
    delegate_sql_engine!(inner => read_isolation, read_cache_revision, definition_writes, execute, query, execute_batch);

    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.inner
            .transaction(|| {
                let result = f();
                if result.is_err() && self.faults.fired() {
                    // The bug: commit what the faulted transaction wrote.
                    Ok(result)
                } else {
                    result.map(Ok)
                }
            })
            .and_then(|result| result)
    }
}
// Exercise the Workers transaction glue through the same SQL subset used
// for the SQLite control.
#[derive(Debug)]
struct Restricted<S>(S);

impl<S: LawEngine> LawEngine for Restricted<S> {
    const COMMIT_FAULTS: bool = S::COMMIT_FAULTS;

    fn open_law_engine(path: Option<&Path>, faults: &FaultSwitch) -> Result<Self, CellError> {
        S::open_law_engine(path, faults).map(Self)
    }
}

impl<S: SqlEngine> SqlEngine for Restricted<S> {
    delegate_sql_engine!(0 => platform_table_globs, read_isolation, read_cache_revision, definition_writes, transaction);

    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        validate_do_sql(sql, params)?;
        self.0.execute(sql, params)
    }

    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        validate_do_sql(sql, params)?;
        validate_do_rows(self.0.query(sql, params)?)
    }

    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        validate_do_sql(sql, &[])?;
        self.0.execute_batch(sql)
    }
}

type RestrictedEngine = Restricted<NativeEngine>;
const MAX_RESULT_ROW_BYTES: usize = 2_097_152;

fn validate_do_rows(rows: Vec<Vec<SqlValue>>) -> Result<Vec<Vec<SqlValue>>, CellError> {
    for row in &rows {
        let bytes = row.iter().try_fold(0_usize, |total, value| {
            validate_value(value)?;
            let size = match value {
                SqlValue::Null => 0,
                SqlValue::Integer(_) | SqlValue::Real(_) => 8,
                SqlValue::Text(text) => text.len(),
                SqlValue::Blob(blob) => blob.len(),
            };
            total
                .checked_add(size)
                .ok_or(CellError::OutOfRange("SQL result row bytes"))
        })?;
        if bytes > MAX_RESULT_ROW_BYTES {
            return Err(CellError::OutOfRange("SQL result row bytes"));
        }
    }
    Ok(rows)
}
/// Its commits fail on the driver's armed commit faults.
trait OpenDo: DoStorage + Debug + Sized + 'static {
    fn over(native: NativeEngine, faults: &FaultSwitch) -> Self;
}

impl OpenDo for DoStorageEmulator {
    fn over(native: NativeEngine, faults: &FaultSwitch) -> Self {
        Self::new(native).with_faults(faults.clone())
    }
}

impl<S: OpenDo> LawEngine for DoEngine<S> {
    const COMMIT_FAULTS: bool = true;

    fn open_law_engine(path: Option<&Path>, faults: &FaultSwitch) -> Result<Self, CellError> {
        NativeEngine::open_law_engine(path, faults).map(|native| Self::new(S::over(native, faults)))
    }
}

/// The Durable Object engine natively: the Workers transaction glue over the
/// `transactionSync` emulator, restricted to the DO SQL subset.
type DoLawEngine<S = DoStorageEmulator> = Restricted<DoEngine<S>>;

const MISREAD: u8 = 0;
const SWALLOW: u8 = 1;
const HIDE: u8 = 2;

#[derive(Debug)]
struct RollbackMutant<const BUG: u8>(DoStorageEmulator);

impl<const BUG: u8> OpenDo for RollbackMutant<BUG> {
    fn over(native: NativeEngine, faults: &FaultSwitch) -> Self {
        Self(DoStorageEmulator::over(native, faults))
    }
}

impl<const BUG: u8> DoStorage for RollbackMutant<BUG> {
    fn exec(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.0.exec(sql, params)
    }

    fn exec_batch(&self, sql: &str) -> Result<(), CellError> {
        self.0.exec_batch(sql)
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

    fn transaction_sync<F: FnMut() -> Result<(), Thrown>>(
        &self,
        callback: &mut F,
    ) -> Result<(), Thrown> {
        let mut swallowed = None;
        let result = self.0.transaction_sync(&mut || match callback() {
            Err(thrown) if BUG == SWALLOW => {
                swallowed = Some(thrown);
                Ok(())
            }
            result => result,
        });
        if BUG == HIDE && matches!(result, Err(Thrown::Storage(_))) {
            return Ok(());
        }
        swallowed.map_or(result, Err)
    }

    fn rollback_marker(&self) -> Thrown {
        self.0.rollback_marker()
    }

    fn is_rollback_marker(&self, thrown: &Thrown) -> bool {
        BUG != MISREAD && self.0.is_rollback_marker(thrown)
    }

    fn callback_reused(&self) -> Thrown {
        self.0.callback_reused()
    }

    fn engine_error(&self, thrown: &Thrown) -> CellError {
        self.0.engine_error(thrown)
    }
}

/// Tokens and quoted identifiers are inspected; comments and string literals
/// are skipped so they cannot accidentally hide a forbidden operation.
fn validate_do_sql(sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
    const FORBIDDEN: &[&str] = &[
        "begin",
        "commit",
        "rollback",
        "savepoint",
        "release",
        "pragma",
        "attach",
        "detach",
        "vacuum",
    ];
    validate_bindings(sql, params)?;
    let tokens = sql_tokens(sql);
    for (index, token) in tokens.iter().enumerate() {
        let Some(word) = token.strip_prefix("word:") else {
            continue;
        };
        if FORBIDDEN.contains(&word) || word.starts_with("_cf_") {
            return Err(CellError::Engine(format!("restricted SQL token `{word}`")));
        }
        if matches!(word, "changes" | "last_insert_rowid")
            && tokens
                .get(index.saturating_add(1))
                .is_some_and(|next| next == "(")
        {
            return Err(CellError::Engine(format!(
                "restricted SQL function `{word}`"
            )));
        }
    }
    Ok(())
}

fn sql_tokens(sql: &str) -> Vec<String> {
    let mut bytes = sql.bytes().peekable();
    let mut tokens = Vec::new();
    let word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    while let Some(first) = bytes.next() {
        match first {
            b'-' if bytes.next_if_eq(&b'-').is_some() => {
                for byte in bytes.by_ref() {
                    if byte == b'\n' {
                        break;
                    }
                }
            }
            b'/' if bytes.next_if_eq(&b'*').is_some() => {
                while let Some(byte) = bytes.next() {
                    if byte == b'*' && bytes.next_if_eq(&b'/').is_some() {
                        break;
                    }
                }
            }
            quote @ (b'\'' | b'"' | b'`' | b'[') => {
                let close = if quote == b'[' { b']' } else { quote };
                let mut identifier = Vec::new();
                while let Some(byte) = bytes.next() {
                    if byte == close && bytes.next_if_eq(&close).is_none() {
                        break;
                    }
                    identifier.push(byte);
                }
                if quote != b'\'' {
                    tokens.push(format!(
                        "word:{}",
                        String::from_utf8_lossy(&identifier).to_ascii_lowercase()
                    ));
                }
            }
            byte if word(byte) => {
                let mut token = vec![byte];
                while let Some(byte) = bytes.next_if(|byte| word(*byte)) {
                    token.push(byte);
                }
                tokens.push(format!(
                    "word:{}",
                    String::from_utf8_lossy(&token).to_ascii_lowercase()
                ));
            }
            byte if !byte.is_ascii_whitespace() => tokens.push(char::from(byte).to_string()),
            _ => {}
        }
    }
    tokens
}

fn wire_commit(
    commit: CellCommit<LawEvent, LawCommand, LawInput>,
) -> CellCommit<LawEvent, LawCommand, WireInput> {
    let effects = commit
        .effects
        .into_iter()
        .map(|effect| match effect {
            Effect::Perform(command) => Effect::Perform(command),
            Effect::Schedule(timer) => Effect::Schedule(Timer {
                id: timer.id,
                due: timer.due,
                payload: WireInput::from(&timer.payload),
            }),
            Effect::CancelTimer(id) => Effect::CancelTimer(id),
        })
        .collect();
    CellCommit {
        consumes: commit.consumes,
        reads: commit.reads,
        writes: commit.writes,
        events: commit.events,
        effects,
        links: commit.links,
        link_reads: commit.link_reads,
        predicate_reads: commit.predicate_reads,
    }
}

fn law_cell<S: LawEngine>(engine: S) -> Result<LawCell<S>, CellError> {
    let store = CellStore::from_engine(engine, law_model())?;
    SqliteCell::new(store, "law", law_cell_responder)
}

struct LawSqlite<
    const REOPEN: bool,
    S: LawEngine = DefaultEngine,
    const NETWORK: bool = false,
    const MUTANT: u8 = 0,
> {
    cell: LawCell<S>,
    file: Option<(tempfile::TempDir, PathBuf)>,
    faults: FaultSwitch,
    fired: bool,
    extra_executions: u64,
}

impl<const REOPEN: bool, S: LawEngine, const NETWORK: bool, const MUTANT: u8>
    LawSqlite<REOPEN, S, NETWORK, MUTANT>
{
    fn after_write(&mut self) {
        if self.faults.disarm() {
            self.fired = true;
        }
        if let Some((_, path)) = &self.file {
            let now = self.cell.now();
            self.cell = law_cell(S::open_law_engine(Some(path), &self.faults).expect("reopens"))
                .expect("rebuilds store");
            self.cell.advance_to(now);
        }
    }
}

impl<const REOPEN: bool, S: LawEngine, const NETWORK: bool, const MUTANT: u8> CellHost
    for LawSqlite<REOPEN, S, NETWORK, MUTANT>
{
    type Event = LawEvent;
    type Command = LawCommand;
    type Input = LawInput;
    type Error = CellError;

    fn load(&self, key: &FactKey) -> Result<FactState, CellError> {
        self.cell.load(key)
    }

    fn load_link(&self, key: &LinkKey) -> Result<LinkState, CellError> {
        self.cell.load_link(key)
    }

    fn commit(
        &mut self,
        commit: CellCommit<LawEvent, LawCommand, LawInput>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        let receipt = self.cell.commit(wire_commit(commit));
        self.after_write();
        receipt
    }

    fn commit_owned_rows(
        &mut self,
        commit: CellCommit<LawEvent, LawCommand, LawInput>,
        proof: OwnedRowsCommitProof,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        let receipt = self.cell.commit_owned_rows(wire_commit(commit), proof);
        self.after_write();
        receipt
    }

    fn perform(&mut self) -> Result<Option<Performed<LawInput>>, CellError> {
        let performed = self.cell.perform();
        self.after_write();
        Ok(performed?.map(|performed| Performed {
            command: performed.command,
            generation: performed.generation,
            input: performed.input.into(),
        }))
    }

    fn observe(&mut self) -> Result<Option<Observed<LawInput>>, CellError> {
        Ok(self.cell.observe()?.map(|observed| Observed {
            id: observed.id,
            provenance: observed.provenance,
            input: observed.input.into(),
        }))
    }

    fn clock(&mut self) -> Result<Option<DueTimer<LawInput>>, CellError> {
        Ok(self.cell.clock()?.map(law_due))
    }

    fn publish(&mut self, receipt: &CommitReceipt) -> Result<(), CellError> {
        self.cell.publish(receipt)
    }
}

impl<const REOPEN: bool, S: LawEngine, const NETWORK: bool, const MUTANT: u8> SimulatedCell
    for LawSqlite<REOPEN, S, NETWORK, MUTANT>
{
    const COMMITS_PERFORM_CLAIMS: bool = true;
    const TRACKS_LATE_OUTCOMES: bool = true;
    const NETWORK: bool = NETWORK;
    const FAULT_KINDS: &'static [FaultKind] = match (S::FAULTS, REOPEN, S::COMMIT_FAULTS) {
        (false, _, _) => &[],
        (true, false, false) => &[FaultKind::IoError],
        (true, true, false) => &[FaultKind::IoError, FaultKind::Crash],
        (true, false, true) => &[FaultKind::IoError, FaultKind::CommitFails],
        (true, true, true) => &[FaultKind::IoError, FaultKind::Crash, FaultKind::CommitFails],
    };

    fn sim_new() -> Self {
        let faults = FaultSwitch::default();
        let file = REOPEN.then(|| {
            let dir = simulator_dir();
            let path = dir.path().join("cell.sqlite");
            (dir, path)
        });
        let path = file.as_ref().map(|(_, path)| path.as_path());
        let cell = law_cell(S::open_law_engine(path, &faults).expect("engine")).expect("store");
        Self {
            cell,
            file,
            faults,
            fired: false,
            extra_executions: 0,
        }
    }

    fn sim_arm_fault(&mut self, plan: FaultPlan) {
        self.fired = false;
        self.faults.arm(EngineFault {
            kind: match plan.kind {
                FaultKind::Crash => EngineFaultKind::Crash,
                FaultKind::IoError => EngineFaultKind::Io,
                FaultKind::CommitFails => EngineFaultKind::Commit,
            },
            transaction: u32::from(plan.transaction),
            at_statement: u32::from(plan.at_statement),
        });
    }

    fn sim_disarm_fault(&mut self) -> bool {
        let fired = self.faults.disarm();
        std::mem::take(&mut self.fired) || fired
    }

    fn sim_dispatch(&mut self) -> Result<Option<Command<LawCommand>>, String> {
        let claimed = self.cell.claim_perform();
        self.after_write();
        match claimed.map_err(|error| error.to_string())? {
            ClaimOutcome::Fresh(command) => Ok(Some(command)),
            ClaimOutcome::Recorded { .. }
            | ClaimOutcome::OutcomeUnknown(_)
            | ClaimOutcome::HeadFenced { .. }
            | ClaimOutcome::Empty => Ok(None),
        }
    }

    fn sim_deliver(
        &mut self,
        command: &Command<LawCommand>,
        input: &LawInput,
    ) -> Result<bool, String> {
        let recorded = self.cell.complete_perform(command, WireInput::from(input));
        self.after_write();
        if recorded.map_err(|error| error.to_string())?.is_some() {
            return Ok(true);
        }
        if MUTANT == DOUBLE_EXECUTION {
            self.extra_executions = self.extra_executions.saturating_add(1);
        }
        if MUTANT == STALE_RESULT
            && let Some(head) = self.sim_outbox().into_iter().next()
            && head.id == command.id
            && head.generation != command.generation
        {
            return self
                .cell
                .complete_perform(&head, WireInput::from(input))
                .map(|recorded| recorded.is_some())
                .map_err(|error| error.to_string());
        }
        Ok(false)
    }

    fn sim_authorize_reissue(
        &mut self,
        command: &CommandId,
        from_generation: Generation,
        next_generation: Generation,
    ) -> Result<(), String> {
        let authorized = self.cell.reconcile_outbox(
            command,
            from_generation,
            norn_kernel::world::outbox_ledger::ReconciliationDecision::AuthorizeReissue {
                next_generation: next_generation.0,
            },
            None,
        );
        self.after_write();
        authorized.map(|_| ()).map_err(|error| error.to_string())
    }

    fn sim_advance_to(&mut self, now: LogicalTime) {
        self.cell.advance_to(now);
    }

    fn sim_inject(&mut self, observed: Observed<LawInput>) {
        self.cell
            .inject(&Observed {
                id: observed.id,
                provenance: observed.provenance,
                input: WireInput::from(&observed.input),
            })
            .expect("ingests");
        self.after_write();
    }

    fn sim_executions(&self) -> u64 {
        self.cell
            .executions()
            .expect("counts")
            .saturating_add(self.extra_executions)
    }

    fn sim_prior_outcomes(&self) -> Vec<(CommandId, Vec<u64>)> {
        self.cell
            .store()
            .read()
            .outbox_prior_outcomes()
            .expect("prior outcomes")
            .into_iter()
            .map(|(id, gens)| (CommandId(id), gens))
            .collect()
    }

    fn sim_outbox(&self) -> Vec<Command<LawCommand>> {
        self.cell.pending_commands().expect("outbox")
    }

    fn sim_timers(&self) -> Vec<DueTimer<LawInput>> {
        self.cell
            .pending_timers()
            .expect("timers")
            .into_iter()
            .map(law_due)
            .collect()
    }

    fn sim_ledger(&self) -> Vec<LedgerEntry<LawEvent>> {
        self.cell
            .commits()
            .expect("ledger")
            .into_iter()
            .map(|commit| LedgerEntry {
                seq: commit.seq,
                consumed: commit.consumed,
                written: commit.written,
                linked: commit.linked,
                events: commit.events,
            })
            .collect()
    }
}

fn assert_laws<H: SimulatedCell>(cases: u32, labels: &[&str], faults: &[&str]) {
    let coverage = check_cell_host::<H>(&Settings::new(file!()).cases(cases));
    coverage.assert_covered(labels);
    coverage.assert_covered(faults);
}

#[test]
fn sqlite_and_durable_object_hosts_refine_the_cell_model() {
    assert_laws::<LawSqlite<false>>(256, CELL_HOST_LABELS, &[]);
    assert_laws::<LawSqlite<true>>(256, CELL_HOST_LABELS, &[]);
    assert_laws::<LawSqlite<false, RestrictedEngine>>(256, CELL_HOST_LABELS, &[]);
    assert_laws::<LawSqlite<true, RestrictedEngine>>(256, CELL_HOST_LABELS, &[]);
    assert_laws::<LawSqlite<false, DoLawEngine>>(64, CELL_HOST_LABELS, &[]);
}

#[test]
fn faulted_hosts_refine_the_cell_model() {
    const CRASH: &[&str] = &["cell:fault.crash", "cell:fault.io_error"];
    const DO: &[&str] = &[
        "cell:fault.crash",
        "cell:fault.io_error",
        "cell:fault.commit_failed",
    ];
    assert_laws::<LawSqlite<true, FaultEngine<NativeEngine>>>(16, CELL_FAULT_LABELS, CRASH);
    assert_laws::<LawSqlite<true, FaultEngine<RestrictedEngine>>>(16, CELL_FAULT_LABELS, CRASH);
    assert_laws::<LawSqlite<true, FaultEngine<DoLawEngine>>>(16, CELL_FAULT_LABELS, DO);
    assert_laws::<LawSqlite<false, FaultEngine<NativeEngine>>>(
        norn_testkit::DEFAULT_CASES,
        CELL_FAULT_LABELS,
        &["cell:fault.io_error"],
    );
    assert_laws::<LawSqlite<true, FaultEngine<NativeEngine>, true>>(
        12,
        CELL_NETWORK_LABELS,
        &["cell:fault.crash"],
    );
    assert_laws::<LawSqlite<true, FaultEngine<DoLawEngine>, true>>(
        12,
        CELL_NETWORK_LABELS,
        &["cell:fault.crash", "cell:fault.commit_failed"],
    );
}

fn assert_mutant<H: SimulatedCell>(law: &str, evidence: impl Fn(&CellOp) -> bool) {
    let settings = Settings::new(file!())
        .without_persistence()
        .max_shrink_iters(1);
    let failure = run_cell_host::<H>(&settings).expect_err("mutant must violate the model");
    assert!(failure.reason.contains(law), "{failure}");
    assert!(failure.transitions.iter().any(evidence), "{failure}");
}

#[test]
fn rollback_and_result_mutants_violate_the_model() {
    const LOST: &str =
        "law violated: a perform whose claim or result is lost delivered or executed";
    let faulted = |op: &CellOp| matches!(op, CellOp::Faulted(_));
    assert_mutant::<LawSqlite<true, FaultEngine<CommitsAfterFault<NativeEngine>>>>(LOST, faulted);
    assert_mutant::<LawSqlite<true, FaultEngine<DoLawEngine<RollbackMutant<SWALLOW>>>>>(
        LOST, faulted,
    );
    assert_mutant::<LawSqlite<true, FaultEngine<DoLawEngine<RollbackMutant<HIDE>>>>>(
        LOST,
        |op| matches!(op, CellOp::Faulted(fault) if fault.plan.kind == FaultKind::CommitFails),
    );
    assert_mutant::<LawSqlite<false, DoLawEngine<RollbackMutant<MISREAD>>>>(
        "commit outcome differs",
        |_| true,
    );
    assert_mutant::<LawSqlite<false, NativeEngine, true, DOUBLE_EXECUTION>>(
        "host state does not refine the cell model",
        |op| matches!(op, CellOp::Deliver(_) | CellOp::Exchange(_)),
    );
}

const DOUBLE_EXECUTION: u8 = 1;
const STALE_RESULT: u8 = 2;

#[test]
fn cell_host_mutant_recording_a_stale_result_is_caught() {
    let enqueue = |generation, payload| CellCommit {
        effects: vec![Effect::Perform(law_command(0, generation, payload))],
        ..CellCommit::empty()
    };
    let stale = law_command(0, 0, 7);
    let transitions = vec![
        CellOp::Commit(enqueue(0, 7)),
        CellOp::Dispatch(Box::new(Dispatching {
            prepare: None,
            reissue: Some(enqueue(1, 8)),
        })),
        CellOp::Deliver(Box::new(Delivery {
            input: law_responder(&stale),
            command: stale,
            route: Route::InOrder,
        })),
    ];
    // The healthy driver refuses the stale result on the same sequence.
    let healthy =
        run_cell_host_sequence::<LawSqlite<false, NativeEngine, true>>(transitions.clone());
    assert_eq!(healthy, Ok(()));
    let violation =
        run_cell_host_sequence::<LawSqlite<false, NativeEngine, true, STALE_RESULT>>(transitions)
            .expect_err("a host that records a stale result must fail the laws");
    assert!(
        violation.contains("law violated: a result is recorded only"),
        "{violation}"
    );
}

fn hegel(test: impl Fn(TestCase) + Send + Sync + 'static) {
    Hegel::new(test)
        .settings(
            HegelSettings::new()
                .test_cases(64)
                .derandomize(true)
                .database(None),
        )
        .run();
}

#[derive(Debug, Clone, Copy)]
struct ForkPut {
    key: u8,
    value: u8,
    enqueue: bool,
}

#[derive(Debug, Clone, Copy)]
enum ForkOp {
    Main(ForkPut),
    MainPerform,
    MainClaim,
    MainComplete,
    MainSimulate,
    Create { slot: u8, from: Option<u8> },
    CreateStale { from: Option<u8> },
    CreateInvalid { from: Option<u8>, own: bool },
    Commit(u8, ForkPut),
    Perform(u8),
    Deliver(u8, u8),
    Evidence(u8),
    Simulate(u8, u8),
    Discard(u8),
}

fn fork_ops(tc: &TestCase) -> Vec<ForkOp> {
    let slot = || tc.draw(gs::integers::<u8>().max_value(2));
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(39));
    (0..steps)
        .map(|_| {
            let place = slot();
            let value = tc.draw(gs::integers::<u8>());
            let write = ForkPut {
                key: slot(),
                value,
                enqueue: tc.draw(gs::booleans()),
            };
            let from = tc.draw(gs::booleans()).then(slot);
            let options = [
                ForkOp::Main(write),
                ForkOp::MainPerform,
                ForkOp::MainClaim,
                ForkOp::MainComplete,
                ForkOp::MainSimulate,
                ForkOp::Create { slot: place, from },
                ForkOp::CreateStale { from },
                ForkOp::CreateInvalid {
                    from,
                    own: write.enqueue,
                },
                ForkOp::Commit(place, write),
                ForkOp::Perform(place),
                ForkOp::Deliver(place, value),
                ForkOp::Evidence(place),
                ForkOp::Simulate(place, value),
                ForkOp::Discard(place),
            ];
            tc.draw(gs::sampled_from(options.as_slice()))
        })
        .collect()
}

type LawNative = LawCell<NativeEngine>;

fn put(cell: &mut LawNative, write: ForkPut) -> String {
    let key = law_key(write.key);
    let expected = cell.load(&key).expect("loads").version;
    let generation = cell.store().verified_head().expect("head").commits;
    let effects = if write.enqueue {
        vec![Effect::Perform(law_command(
            write.key,
            generation,
            write.value,
        ))]
    } else {
        Vec::new()
    };
    let outcome = cell.commit(CellCommit {
        writes: vec![fw_put(key, expected, law_values(write.value))],
        events: vec![write.value],
        effects,
        ..CellCommit::empty()
    });
    format!("{outcome:?}")
}

fn consume(cell: &mut LawNative, performed: &Performed<WireInput>) {
    cell.commit(CellCommit::empty().consuming(Consumed::Result {
        command: performed.command.clone(),
        generation: performed.generation,
    }))
    .expect("consumes the delivered result");
}

fn perform_main(cell: &mut LawNative) -> String {
    // A claim whose outcome is unknown refuses here, identically in both
    // mains. Any other refusal on main is a bug, never an equal outcome.
    let performed = match cell.perform() {
        Ok(performed) => performed,
        Err(error @ CellError::PerformOutcomeUnknown { .. }) => return format!("{error}"),
        Err(error) => panic!("main's perform refused: {error:?}"),
    };
    if let Some(performed) = &performed {
        consume(cell, performed);
    }
    format!("{performed:?}")
}

fn claim_main(cell: &mut LawNative) -> String {
    match cell.claim_perform() {
        Ok(ClaimOutcome::Fresh(command)) => format!("claimed {}", command.id.0),
        Ok(other) => format!("{other:?}"),
        Err(error) => panic!("main's claim refused: {error:?}"),
    }
}

fn complete_main(cell: &mut LawNative) -> String {
    let Some(command) = cell.pending_commands().expect("outbox").into_iter().next() else {
        return "nothing pending".to_owned();
    };
    let input = law_cell_responder(&command);
    match cell.complete_perform(&command, input) {
        Ok(Some(performed)) => {
            consume(cell, &performed);
            format!("completed {}", command.id.0)
        }
        Ok(None) => "not the claimed head".to_owned(),
        Err(error) => panic!("main's completion refused: {error:?}"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Touched {
    Nothing,
    Main,
    Fork(u8),
}

impl Touched {
    fn reaches(self, instance: Option<u8>) -> bool {
        match (self, instance) {
            (Self::Main, None) => true,
            (Self::Fork(slot), Some(other)) => slot == other,
            (Self::Nothing | Self::Fork(_), None) | (Self::Nothing | Self::Main, Some(_)) => false,
        }
    }
}

struct ForkTrace {
    main: LawNative,
    alone: LawNative,
    forks: std::collections::BTreeMap<u8, LawNative>,
    horizons: std::collections::BTreeMap<u8, u64>,
    executed: std::sync::Arc<std::sync::atomic::AtomicU64>,
    alone_executed: std::sync::Arc<std::sync::atomic::AtomicU64>,
    escaped: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

fn counting_cell(
    store: CellStore<NativeEngine>,
    counter: &std::sync::Arc<std::sync::atomic::AtomicU64>,
) -> LawNative {
    let counter = std::sync::Arc::clone(counter);
    SqliteCell::new(store, "law", move |command| {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        law_cell_responder(command)
    })
    .expect("serves the cell")
}

impl ForkTrace {
    fn new() -> Self {
        let executed = std::sync::Arc::default();
        let alone_executed = std::sync::Arc::default();
        let identity = norn_cell::cell_identity::CellId::try_from(
            "00112233445566778899aabbccddeeff".to_owned(),
        )
        .expect("a cell id");
        let store = || {
            CellStore::from_engine_bound(
                NativeEngine::open_in_memory().expect("opens"),
                law_model(),
                &identity,
            )
            .expect("opens store")
        };
        Self {
            main: counting_cell(store(), &executed),
            alone: counting_cell(store(), &alone_executed),
            forks: std::collections::BTreeMap::new(),
            horizons: std::collections::BTreeMap::new(),
            executed,
            alone_executed,
            escaped: std::sync::Arc::default(),
        }
    }

    fn parent(&self, from: Option<u8>) -> &LawNative {
        from.and_then(|slot| self.forks.get(&slot))
            .unwrap_or(&self.main)
    }

    fn images(&self) -> std::collections::BTreeMap<Option<u8>, norn_cell::StoreImage> {
        let mut images = std::collections::BTreeMap::from([(
            None,
            self.main.store().image().expect("main image"),
        )]);
        for (slot, fork) in &self.forks {
            images.insert(Some(*slot), fork.store().image().expect("fork image"));
        }
        images
    }

    /// Apply `op`; return the instance it may change.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per generated operation, each with its expected refusal"
    )]
    fn apply(&mut self, op: ForkOp) -> Touched {
        match op {
            ForkOp::Main(write) => {
                assert_eq!(put(&mut self.main, write), put(&mut self.alone, write));
                Touched::Main
            }
            ForkOp::MainPerform => {
                assert_eq!(perform_main(&mut self.main), perform_main(&mut self.alone));
                Touched::Main
            }
            ForkOp::MainClaim => {
                assert_eq!(claim_main(&mut self.main), claim_main(&mut self.alone));
                Touched::Main
            }
            ForkOp::MainComplete => {
                assert_eq!(
                    complete_main(&mut self.main),
                    complete_main(&mut self.alone)
                );
                Touched::Main
            }
            ForkOp::MainSimulate => {
                assert!(matches!(
                    self.main.simulate_perform(|_| WireInput::Result(0)),
                    Err(CellError::WorldSimulationForbidden)
                ));
                Touched::Nothing
            }
            ForkOp::Create { slot, from } => {
                if self.forks.contains_key(&slot) {
                    return Touched::Nothing;
                }
                let parent = self.parent(from);
                let parent_world = parent
                    .store()
                    .fork_pin()
                    .map_or_else(|| "main".to_owned(), |pin| pin.world.clone());
                let base = parent.store().verified_head().expect("head");
                let horizon = from
                    .and_then(|from| self.horizons.get(&from).copied())
                    .unwrap_or(base.commits);
                let world = format!("fork-{slot}");
                let store = parent.store().fork(&world, &base).expect("forks");
                assert_eq!(
                    store.image().expect("image").without_fork_pin(),
                    parent.store().image().expect("image").without_fork_pin()
                );
                assert_eq!(
                    store
                        .fork_pin()
                        .map(|pin| (&pin.world, &pin.parent, &pin.base)),
                    Some((&world, &parent_world, &base))
                );
                let fork = counting_cell(store, &self.escaped);
                self.forks.insert(slot, fork);
                self.horizons.insert(slot, horizon);
                Touched::Fork(slot)
            }
            ForkOp::CreateStale { from } => {
                let parent = self.parent(from);
                let mut base = parent.store().verified_head().expect("head");
                base.commits = base.commits.saturating_add(1);
                assert!(matches!(
                    parent.store().fork("stale", &base),
                    Err(CellError::ForkStaleBase { .. })
                ));
                Touched::Nothing
            }
            ForkOp::CreateInvalid { from, own } => {
                let parent = self.parent(from);
                let world = match (own, parent.store().fork_pin()) {
                    (true, Some(pin)) => pin.world.clone(),
                    (false, _) => String::new(),
                    (true, None) => "main".to_owned(),
                };
                let base = parent.store().verified_head().expect("head");
                assert!(matches!(
                    parent.store().fork(&world, &base),
                    Err(CellError::ForkInvalidWorld)
                ));
                Touched::Nothing
            }
            ForkOp::Commit(slot, write) => {
                let Some(fork) = self.forks.get_mut(&slot) else {
                    return Touched::Nothing;
                };
                put(fork, write);
                Touched::Fork(slot)
            }
            ForkOp::Perform(slot) => {
                let Some(fork) = self.forks.get_mut(&slot) else {
                    return Touched::Nothing;
                };
                let pending = !fork.pending_commands().expect("outbox").is_empty();
                let before = fork.store().image().expect("image");
                match fork.perform() {
                    Err(CellError::WorldPerformForbidden) => {
                        assert!(pending, "refused with nothing to perform");
                        assert_eq!(fork.store().image().expect("image"), before);
                    }
                    // Only a simulated result is ever delivered in a fork.
                    Ok(Some(performed)) => consume(fork, &performed),
                    Ok(None) => assert!(
                        !pending,
                        "a pending command was neither refused nor delivered"
                    ),
                    Err(other) => panic!("fork perform failed: {other}"),
                }
                Touched::Fork(slot)
            }
            ForkOp::Deliver(slot, value) => {
                let Some(fork) = self.forks.get_mut(&slot) else {
                    return Touched::Nothing;
                };
                assert!(matches!(
                    fork.complete_perform(&law_command(0, 0, value), WireInput::Result(value)),
                    Err(CellError::WorldPerformForbidden)
                ));
                Touched::Nothing
            }
            ForkOp::Evidence(slot) => {
                let Some(fork) = self.forks.get(&slot) else {
                    return Touched::Nothing;
                };
                let store = fork.store();
                let horizon = self.horizons.get(&slot).copied();
                let head = store.export_commit_count().expect("head");
                assert_eq!(
                    store.world(),
                    norn_kernel::World::Fork {
                        id: norn_kernel::WorldId(format!("fork-{slot}")),
                    }
                );
                for seq in 1..=head {
                    let exported = store.export_record(seq);
                    if horizon.is_some_and(|horizon| seq > horizon) {
                        assert!(matches!(exported, Err(CellError::ForkEvidenceForbidden)));
                    } else {
                        assert!(matches!(exported, Ok(Some(_))), "inherited record {seq}");
                    }
                }
                assert!(matches!(
                    store.transparency_checkpoint(),
                    Err(CellError::ForkEvidenceForbidden)
                ));
                Touched::Nothing
            }
            ForkOp::Simulate(slot, value) => {
                let Some(fork) = self.forks.get_mut(&slot) else {
                    return Touched::Nothing;
                };
                if let Some(performed) = fork
                    .simulate_perform(|_| WireInput::Result(value))
                    .expect("a fork simulates")
                {
                    consume(fork, &performed);
                }
                Touched::Fork(slot)
            }
            ForkOp::Discard(slot) => {
                self.forks.remove(&slot);
                self.horizons.remove(&slot);
                Touched::Nothing
            }
        }
    }
}

#[test]
fn forks_never_interfere_with_main_or_each_other() {
    use std::sync::atomic::Ordering::SeqCst;

    hegel(|tc| {
        let mut trace = ForkTrace::new();
        let write = ForkPut {
            key: 0,
            value: 3,
            enqueue: true,
        };
        let prefix = [
            ForkOp::Main(write),
            ForkOp::Create {
                slot: 0,
                from: None,
            },
            ForkOp::Perform(0),
            ForkOp::Deliver(0, 7),
            ForkOp::Simulate(0, 7),
            ForkOp::Evidence(0),
            ForkOp::Create {
                slot: 1,
                from: Some(0),
            },
            ForkOp::MainPerform,
        ];
        let mut images = trace.images();
        for op in prefix.into_iter().chain(fork_ops(&tc)) {
            let target = trace.apply(op);
            let after = trace.images();
            for (instance, image) in &after {
                if !target.reaches(*instance)
                    && let Some(before) = images.get(instance)
                {
                    assert_eq!(image, before, "{op:?} changed {instance:?}");
                }
            }
            assert_eq!(
                after[&None],
                trace.alone.store().image().expect("image"),
                "{op:?}"
            );
            assert_eq!(
                trace.executed.load(SeqCst),
                trace.alone_executed.load(SeqCst)
            );
            assert_eq!(trace.escaped.load(SeqCst), 0);
            images = after;
        }
    });
}

type JsonHost<S = NativeEngine> = SqliteCell<norn_kernel::FactEvent, JsonObject, JsonObject, S>;
type JsonCommit = CellCommit<norn_kernel::FactEvent, JsonObject, JsonObject>;

fn decode<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> T {
    serde_json::from_value(value).expect("fixture decodes")
}

fn model(defs: serde_json::Value) -> Model {
    common::model_of(&decode::<Vec<_>>(defs))
}

fn json_cell<S: SqlEngine>(store: CellStore<S>) -> JsonHost<S> {
    SqliteCell::new(store, "org_demo/dev", |cmd: &Command<JsonObject>| {
        cmd.payload.clone()
    })
    .expect("cell")
}

fn memory(model: Model) -> JsonHost {
    json_cell(CellStore::open_in_memory(model).expect("store"))
}

fn fact<S: SqlEngine>(cell: &mut JsonHost<S>, ty: &str, id: &str, values: serde_json::Value) {
    let key = FactKey::new(ty, id);
    let version = cell.load(&key).expect("read before put").version;
    cell.commit(w_commit(vec![fw_put(key, version, decode(values))]))
        .expect("fixture put");
}

fn edge(source: (&str, &str), name: &str, target: (&str, &str)) -> LinkKey {
    LinkKey::new(
        FactKey::new(source.0, source.1),
        name,
        FactKey::new(target.0, target.1),
    )
}

fn link(key: LinkKey, expected: u64, add: bool, values: serde_json::Value) -> LinkWrite {
    LinkWrite {
        key,
        expected: FactVersion(expected),
        mutation: if add {
            LinkMutation::Add {
                values: decode(values),
            }
        } else {
            LinkMutation::Remove
        },
    }
}

fn atomic_refusal<S: SqlEngine>(
    cell: &mut JsonHost<S>,
    commit: JsonCommit,
) -> CommitError<CellError> {
    let before = cell.store().image().expect("before");
    let refusal = cell.commit(commit).expect_err("commit should refuse");
    assert_eq!(cell.store().image().expect("after"), before);
    refusal
}

#[test]
fn effective_values_used_by_invariants_match_persisted_numbers_and_nulls() {
    let amount = decode(json!({"name":"test.Amount","type":{"kind":"integer"}}));
    let integer = json!({"kind":"integer"});
    let reference = json!({"kind":"ref","name":"test.Amount"});
    let decimal = json!({"kind":"decimal","scale":2});
    let null_check = "(self.amount ?? 0) >= 0";
    let int_check = "self.amount != -1";
    let decimal_check = "self.amount != -1.25";
    let mut actual = Vec::new();
    for (name, ty, default, invariant, input) in [
        ("direct", &integer, "-1", "true", json!({})),
        ("ref-negative", &reference, "-1", int_check, json!({})),
        ("ref-positive", &reference, "1", int_check, json!({})),
        ("omitted", &integer, "-1", null_check, json!({})),
        ("null", &integer, "-1", null_check, json!({"amount":null})),
        (
            "integer-string",
            &integer,
            "0",
            int_check,
            json!({"amount":"-1"}),
        ),
        (
            "decimal-string",
            &decimal,
            "0",
            decimal_check,
            json!({"amount":"-1.25"}),
        ),
        (
            "decimal-admitted",
            &decimal,
            "0",
            decimal_check,
            json!({"amount":"12.50"}),
        ),
    ] {
        let def = decode(json!({
            "name":"test.Row","properties":[
                {"id":"amount","type":ty,"constraints":{"nullable":matches!(name, "direct" | "omitted" | "null")},"default":default},
                {"id":"label","type":{"kind":"text"},"default":"initial"}
            ],
            "invariants":[{"id":"amount_check","expression":invariant,"message":"invalid amount"}]
        }));
        let model = Model::from_definitions(&[def], std::slice::from_ref(&amount)).expect("model");
        let mut cell = memory(model);
        let key = FactKey::new("test.Row", "key");
        let before = cell.store().image().expect("before");
        let result = cell.commit(w_commit(vec![fw_put(
            key.clone(),
            FactVersion::ABSENT,
            decode(input),
        )]));
        let state = cell.load(&key).expect("effective values");
        let values = serde_json::to_value(state.values).expect("snapshot values");
        let outcome = match result {
            Ok(_) => "committed",
            Err(CommitError::InvariantViolation { id, outcome, .. }) => {
                assert_eq!(id.as_str(), "amount_check");
                assert!(
                    matches!(*outcome, norn_ir::DataQualityOutcome::NotSatisfied)
                        || !name.ends_with("-string"),
                    "{name}: {outcome:?}"
                );
                assert_eq!(cell.store().image().expect("after"), before);
                "commit.invariant_violation"
            }
            Err(other) => panic!("unexpected refusal: {other:?}"),
        };
        actual.push(format!("{name}: {outcome} {values}"));
        if name == "null" {
            fact(
                &mut cell,
                "test.Row",
                "key",
                json!({"amount":null,"label":"updated"}),
            );
            assert_eq!(
                cell.load(&key).expect("updated").values,
                Some(decode(json!({"amount":null,"label":"updated"})))
            );
        }
    }
    expect![[r#"
        direct: committed {"amount":-1,"label":"initial"}
        ref-negative: commit.invariant_violation null
        ref-positive: committed {"amount":1,"label":"initial"}
        omitted: commit.invariant_violation null
        null: committed {"amount":null,"label":"initial"}
        integer-string: commit.invariant_violation null
        decimal-string: commit.invariant_violation null
        decimal-admitted: committed {"amount":12.5,"label":"initial"}"#]]
    .assert_eq(&actual.join("\n"));
}

fn predicate(ty: &str, fields: serde_json::Value) -> PredicateQuery {
    let mut value = fields;
    value["objectType"] = json!(ty);
    decode(value)
}

fn members<S: SqlEngine>(
    cell: &JsonHost<S>,
    predicate: &PredicateQuery,
) -> Vec<PredicateReadMember> {
    cell.read_predicate(predicate, 16, u64::MAX)
        .expect("read")
        .expect("fits")
        .iter()
        .map(PredicateObject::member)
        .collect()
}

fn predicate_pin(
    predicate: &PredicateQuery,
    members: Vec<PredicateReadMember>,
) -> PredicateReadExpectation {
    PredicateReadExpectation {
        predicate: predicate.clone(),
        members,
    }
}

fn entry_model() -> Model {
    model(json!([{"name":"books.Entry","properties":[
        {"id":"account","type":{"kind":"text"}},
        {"id":"booked_on","type":{"kind":"date"}},
        {"id":"posted_at","type":{"kind":"timestamp","timezone":"offset"},"constraints":{"nullable":true}},
        {"id":"note","type":{"kind":"text"},"constraints":{"nullable":true}}
    ]}]))
}

#[test]
fn predicate_pins_refuse_entering_leaving_and_updated_members() {
    hegel(|tc| {
        let inclusive = tc.draw(gs::booleans());
        let dated =
            |account, booked_on, note| json!({"account":account,"booked_on":booked_on,"note":note});
        let query = predicate(
            "books.Entry",
            json!({
                "filter":{"account":"A"},
                "window":{"property":"booked_on","kind":"date","start":"2026-11-01","end":"2026-11-30","startInclusive":true,"endInclusive":inclusive}
            }),
        );
        let mut cell = memory(entry_model());
        for (id, account, date, matches) in [
            ("E1", "A", "2026-11-01", true),
            ("E2", "A", "2026-11-30", inclusive),
            ("E3", "B", "2026-11-05", false),
            ("E4", "A", "2026-12-01", false),
        ] {
            fact(&mut cell, "books.Entry", id, dated(account, date, "seed"));
            assert_eq!(
                members(&cell, &query).iter().any(|m| m.key.key == id),
                matches
            );
        }
        let note = tc.draw(gs::integers::<u8>()).to_string();
        for (id, account, date, stale) in [
            ("E4", "A", "2026-12-02", false),
            ("E3", "B", "2026-11-06", false),
            ("E5", "A", "2026-11-10", true),
            ("E3", "A", "2026-11-06", true),
            ("E1", "A", "2026-10-31", true),
            ("E5", "A", "2026-11-10", true),
        ] {
            let pin = predicate_pin(&query, members(&cell, &query));
            fact(&mut cell, "books.Entry", id, dated(account, date, &note));
            let commit = CellCommit {
                predicate_reads: vec![pin],
                ..CellCommit::empty()
            };
            if stale {
                assert_eq!(
                    atomic_refusal(&mut cell, commit).code(),
                    "commit.predicate_read_conflict"
                );
            } else {
                cell.commit(commit).expect("outside change is irrelevant");
            }
        }
        let pin = predicate_pin(&query, members(&cell, &query));
        let key = FactKey::new("books.Entry", "E3");
        let expected = cell.load(&key).expect("member").version;
        cell.commit(w_commit(vec![FactWrite {
            key,
            expected,
            mutation: FactMutation::Delete,
        }]))
        .expect("remove member");
        assert_eq!(
            atomic_refusal(
                &mut cell,
                CellCommit {
                    predicate_reads: vec![pin],
                    ..CellCommit::empty()
                }
            )
            .code(),
            "commit.predicate_read_conflict"
        );
    });
}

#[test]
fn predicate_instant_bounds_and_malformed_pins() {
    let mut cell = memory(entry_model());
    for (id, time) in [
        ("A", "2026-11-01T01:30:00+02:00"),
        ("B", "2026-11-01T00:00:00Z"),
        ("C", "2026-10-31T23:59:59Z"),
    ] {
        fact(
            &mut cell,
            "books.Entry",
            id,
            json!({"account":"A","booked_on":"2026-11-01","posted_at":time}),
        );
    }
    let query = predicate(
        "books.Entry",
        json!({"window": {
            "property":"posted_at","kind":"timestamp","start":"2026-10-31T23:00:00Z","end":"2026-11-01T00:00:00Z",
            "startInclusive":false,"endInclusive":false
        }}),
    );
    let rows = members(&cell, &query);
    assert_eq!(
        rows.iter()
            .map(|row| row.key.key.as_str())
            .collect::<Vec<_>>(),
        ["A", "C"]
    );
    assert_eq!(
        cell.read_predicate(&query, 1, u64::MAX)
            .expect("query")
            .expect("fits")
            .len(),
        2
    );
    assert!(
        cell.read_predicate(&query, 16, 16)
            .expect("query")
            .is_none()
    );
    let mut reversed = rows.clone();
    reversed.reverse();
    let mut foreign = rows.clone();
    foreign[0].key = FactKey::new("books.Other", "A");
    let mut backwards = query.clone();
    let window = backwards.window.as_mut().expect("window");
    std::mem::swap(&mut window.start, &mut window.end);
    for pins in [
        vec![predicate_pin(&query, reversed)],
        vec![predicate_pin(&query, foreign)],
        vec![predicate_pin(&backwards, Vec::new())],
        vec![predicate_pin(&query, rows); 2],
    ] {
        assert_eq!(
            atomic_refusal(
                &mut cell,
                CellCommit {
                    predicate_reads: pins,
                    ..CellCommit::empty()
                }
            )
            .code(),
            "commit.invalid_predicate_read"
        );
    }
}

fn link_def(id: &str, target: &str, incoming: &str) -> serde_json::Value {
    json!({"id":id,"target":target,"cardinality":{"to":"many","from":incoming}})
}

fn interface_links() -> Model {
    let types = decode::<Vec<_>>(json!([
        {"name":"iface.Node","links":[{
            "id":"rel","target":"iface.Party","cardinality":{"to":"many","from":"many"},
            "properties":[{"id":"note","type":{"kind":"text"}}]
        }]},
        {"name":"iface.A","implements":["iface.Party"]},
        {"name":"iface.Child","extends":"iface.A"},
        {"name":"iface.B","implements":["iface.Party"]}
    ]));
    Model::from_definitions_with_interfaces(&types, &[], &[decode(json!({"name":"iface.Party"}))])
        .expect("interface link model")
}

#[test]
fn interface_links_keep_alias_cas_and_refuse_cross_root_reuse() {
    hegel(|tc| {
        let model = interface_links();
        let dir = simulator_dir();
        let path = dir.path().join("cell.sqlite");
        let open = || {
            json_cell(
                CellStore::open(&path, model.clone(), StoreOptions::default()).expect("store"),
            )
        };
        let mut cell = open();
        for (ty, id) in [
            ("iface.Node", "s"),
            ("iface.Child", "k"),
            ("iface.B", "k"),
            ("iface.B", "other"),
        ] {
            fact(&mut cell, ty, id, json!({}));
        }
        let edge = |ty, id| edge(("iface.Node", "s"), "rel", (ty, id));
        let a = edge("iface.Child", "k");
        let alias = edge("iface.A", "k");
        let b = edge("iface.B", "k");
        let change = |key: &LinkKey, ver, add| {
            lw_commit(vec![link(
                key.clone(),
                ver,
                add,
                json!({"note":"private to this edge"}),
            )])
        };
        let cycles = tc.draw(gs::integers::<u64>().min_value(1).max_value(5));
        assert_eq!(
            cell.load_link(&b).expect("isolated before add").version,
            FactVersion::ABSENT
        );
        for ver in 0..cycles {
            let removed = ver.saturating_mul(2);
            let added = removed.saturating_add(1);
            let receipt = cell
                .commit(change(&a, removed, true))
                .expect("canonical add");
            assert_eq!(receipt.linked[0].version, FactVersion(added));
            if tc.draw(gs::booleans()) {
                cell = open();
            }
            assert_eq!(
                cell.load_link(&a).expect("concrete"),
                cell.load_link(&alias).expect("alias")
            );
            for add in [true, false] {
                assert!(matches!(
                    atomic_refusal(&mut cell, change(&b, 0, add)),
                    CommitError::EffectiveValues { .. }
                ));
            }
            assert_eq!(
                cell.load_link(&b).expect("unrelated root"),
                LinkState {
                    version: FactVersion::ABSENT,
                    values: None
                }
            );
            assert!(
                matches!(atomic_refusal(&mut cell,change(&alias,removed,false)), CommitError::LinkConflict { current, .. } if current == FactVersion(added))
            );
            let receipt = cell
                .commit(change(&alias, added, false))
                .expect("remove through alias");
            assert_eq!(
                receipt.linked[0].version,
                FactVersion(added.saturating_add(1))
            );
            for add in [true, false] {
                assert!(matches!(
                    atomic_refusal(&mut cell, change(&b, 0, add)),
                    CommitError::EffectiveValues { .. }
                ));
            }
            assert!(matches!(
                atomic_refusal(&mut cell, change(&a, added, true)),
                CommitError::LinkConflict { .. }
            ));
        }
        let other = edge("iface.B", "other");
        assert_eq!(
            cell.commit(change(&other, 0, true))
                .expect("distinct target")
                .linked[0]
                .version,
            FactVersion(1)
        );
    });
}

#[test]
fn link_pins_and_deletes_use_concrete_endpoint_identity() {
    let mut cell = memory(model(json!([
        {"name":"acme.Base","links":[link_def("rel","acme.Base","many")]},
        {"name":"acme.Child","extends":"acme.Base"},
        {"name":"acme.Other"}
    ])));
    for (ty, key) in [
        ("acme.Child", "s"),
        ("acme.Child", "a"),
        ("acme.Base", "z"),
        ("acme.Other", "o"),
    ] {
        fact(&mut cell, ty, key, json!({}));
    }
    let source = FactKey::new("acme.Child", "s");
    let a = edge(("acme.Child", "s"), "rel", ("acme.Child", "a"));
    let alias = edge(("acme.Base", "s"), "rel", ("acme.Base", "a"));
    let z = edge(("acme.Child", "s"), "rel", ("acme.Base", "z"));
    let foreign = edge(("acme.Child", "s"), "rel", ("acme.Other", "o"));
    let add = |key: &LinkKey, ver| link(key.clone(), ver, true, json!({}));
    let remove = |key: &LinkKey, ver| link(key.clone(), ver, false, json!({}));
    let delete = |ty, key| FactWrite {
        key: FactKey::new(ty, key),
        expected: FactVersion(1),
        mutation: FactMutation::Delete,
    };
    let snapshot = |cell: &JsonHost| {
        cell.read_link_targets(&source, "rel", 8, 1024)
            .expect("adjacency")
            .expect("fits")
    };
    let pins = |targets| CellCommit {
        link_reads: vec![LinkReadExpectation {
            source: source.clone(),
            link: "rel".into(),
            targets,
        }],
        ..CellCommit::empty()
    };
    let empty = snapshot(&cell);
    assert_eq!(empty, []);
    for (request, code) in [
        (
            lw_commit(vec![add(&a, 0), add(&alias, 0)]),
            "commit.duplicate_link",
        ),
        (
            w_commit(vec![delete("acme.Child", "s"), delete("acme.Base", "s")]),
            "commit.duplicate_key",
        ),
        (lw_commit(vec![add(&foreign, 0)]), "commit.link_target"),
        (
            CellCommit {
                links: vec![add(&a, 0)],
                writes: vec![delete("acme.Base", "a")],
                ..CellCommit::empty()
            },
            "commit.dangling_link",
        ),
    ] {
        assert_eq!(atomic_refusal(&mut cell, request).code(), code);
    }
    cell.commit(lw_commit(vec![add(&a, 0), add(&z, 0)]))
        .expect("add concrete endpoints");
    assert_eq!(
        atomic_refusal(&mut cell, pins(empty)).code(),
        "commit.link_read_conflict"
    );
    let read = snapshot(&cell);
    assert_eq!(read.iter().map(|t| &t.key).collect::<Vec<_>>(), [&a, &z]);
    cell.commit(pins(read.clone())).expect("fresh adjacency");
    for mutation in [remove(&alias, 1), add(&a, 2)] {
        cell.commit(lw_commit(vec![mutation]))
            .expect("replace link");
    }
    assert_eq!(
        atomic_refusal(&mut cell, pins(read)).code(),
        "commit.link_read_conflict"
    );
    assert_eq!(
        atomic_refusal(&mut cell, w_commit(vec![delete("acme.Base", "s")])).code(),
        "commit.dangling_link"
    );
    cell.commit(CellCommit {
        links: vec![remove(&a, 3), remove(&z, 1)],
        writes: vec![delete("acme.Base", "s")],
        ..CellCommit::empty()
    })
    .expect("remove links and source together");
    assert!(!cell.load_link(&alias).expect("removed alias").exists());
}

#[test]
fn temporal_link_values_use_the_concrete_narrowed_contract() {
    let target = "acme.TemporalBase";
    let child = "acme.TemporalChild";
    let mut base_link = link_def("rel", target, "many");
    base_link["properties"] = json!([
        {"id":"service_date","type":{"kind":"date"},"default":"2024-02-29"},
        {"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"},"default":"2024-02-29T12:30:00+02:30"},
        {"id":"shared_at","type":{"kind":"ref","name":"acme.Instant"},"default":"2024-02-29T12:30:00+02:30"}
    ]);
    let defs = decode::<Vec<_>>(json!([
        {"name":target,"links":[base_link]},
        {"name":child,"extends":target,"links":[{"id":"rel","target":child,"cardinality":{"to":"one","from":"one"}}]}
    ]));
    let instant =
        decode(json!({"name":"acme.Instant","type":{"kind":"timestamp","timezone":"offset"}}));
    let mut cell = memory(Model::from_definitions(&defs, &[instant]).expect("model"));
    for (ty, id) in [
        (child, "s1"),
        (child, "t1"),
        (child, "s2"),
        (child, "t2"),
        (target, "b"),
    ] {
        fact(&mut cell, ty, id, json!({}));
    }
    let add = |source, dest, values| {
        lw_commit(vec![link(
            edge((target, source), "rel", (target, dest)),
            0,
            true,
            values,
        )])
    };
    for values in [
        json!({"service_date":"2025-02-29"}),
        json!({"occurred_at":"2025-02-29T10:00:00+00:00"}),
    ] {
        assert!(matches!(
            atomic_refusal(&mut cell, add("s1", "t1", values)),
            CommitError::EffectiveValues { .. }
        ));
    }
    assert_eq!(
        atomic_refusal(&mut cell, add("s1", "b", json!({}))).code(),
        "commit.link_target"
    );
    for (source, dest, values) in [
        (
            "s1",
            "t1",
            json!({"service_date":"2024-02-29","occurred_at":"2024-02-29T12:30:00+02:30"}),
        ),
        ("s2", "t2", json!({})),
    ] {
        cell.commit(add(source, dest, values))
            .expect("valid temporal values");
        let stored = cell
            .load_link(&edge((target, source), "rel", (target, dest)))
            .expect("read link")
            .values
            .expect("live");
        let serialized = serde_json::to_string(&stored).expect("serialize");
        expect![[r#"{"occurred_at":"2024-02-29T10:00:00Z","service_date":"2024-02-29","shared_at":"2024-02-29T10:00:00Z"}"#]].assert_eq(&serialized);
    }
}

fn assert_marking_refusal(error: &CommitError<CellError>) {
    assert!(
        matches!(
            error,
            CommitError::Host(CellError::MarkingDeclassificationInvalid(_))
        ),
        "{error:?}"
    );
}

#[test]
fn empty_predicate_dependencies_classify_facts_and_refuse_links() {
    const RECORD: &str = "ifc.Record";
    const PUBLIC: &str = "ifc.Public";
    let mut cell = memory(model(json!([
        {"name":RECORD,"properties":[
            {"id":"status","type":{"kind":"text"}},{"id":"tag","type":{"kind":"text"}},
            {"id":"ssn","type":{"kind":"text"},"markings":["pii.ssn"]},
            {"id":"day","type":{"kind":"date"},"markings":["pii.date"]}
        ]},
        {"name":PUBLIC,"properties":[{"id":"note","type":{"kind":"text"}}],"links":[link_def("linked",PUBLIC,"many")]}
    ])));
    for id in ["s", "t"] {
        fact(&mut cell, PUBLIC, id, json!({"note": "initial"}));
    }
    let link = edge((PUBLIC, "s"), "linked", (PUBLIC, "t"));
    let ssn = json!({"filter":{"ssn":"absent"}});
    let window = json!({"window":{"property":"day","kind":"date","start":"2027-01-01","end":"2027-12-31","startInclusive":true,"endInclusive":true}});
    let record = |tag| json!({"status":"open","tag":tag,"ssn":"test","day":"2026-01-15"});
    for (id, fields, label) in [
        ("empty", ssn.clone(), "pii.ssn"),
        ("nonmatching", ssn, "pii.ssn"),
        ("window", window, "pii.date"),
        ("control", json!({"filter":{"status":"closed"}}), ""),
        ("dynamic", json!({"filter":{"tag":"absent"}}), "pii.ssn"),
    ] {
        if id == "nonmatching" {
            fact(&mut cell, RECORD, "r1", record("public"));
            fact(&mut cell, RECORD, "r2", record("public"));
            cell.commit(CellCommit {
                reads: vec![norn_kernel::FactExpectation {
                    key: FactKey::new(RECORD, "r1"),
                    expected: FactVersion(1),
                }],
                writes: vec![fw_put(
                    FactKey::new(RECORD, "r2"),
                    FactVersion(1),
                    decode(record("derived")),
                )],
                ..CellCommit::empty()
            })
            .expect("only tag inherits classified read");
            let read = cell.store().read();
            let labels = read
                .effective_markings("main", RECORD, "r2", None)
                .expect("labels")
                .expect("complete");
            assert_eq!(labels["status"], Vec::<String>::new());
            assert!(labels["tag"].contains(&"pii.ssn".to_owned()));
            assert!(
                read.fact_occurrence_markings("main", RECORD, "r2", None)
                    .expect("occurrence")
                    .expect("complete")
                    .is_empty()
            );
        }
        let query = predicate(RECORD, fields);
        assert_eq!(members(&cell, &query), []);
        let pin = predicate_pin(&query, Vec::new());
        let remove = id == "dynamic";
        let edge_change = self::link(link.clone(), u64::from(remove), !remove, json!({}));
        let mut output = CellCommit {
            predicate_reads: vec![pin.clone()],
            writes: vec![fw_put(
                FactKey::new(PUBLIC, id),
                FactVersion::ABSENT,
                decode(json!({"note":"derived"})),
            )],
            ..CellCommit::empty()
        };
        if label.is_empty() {
            output.links.push(edge_change);
        } else {
            assert_marking_refusal(&atomic_refusal(
                &mut cell,
                CellCommit {
                    predicate_reads: vec![pin],
                    links: vec![edge_change],
                    ..CellCommit::empty()
                },
            ));
        }
        cell.commit(output)
            .expect("facts always admit classification");
        let labels = cell
            .store()
            .read()
            .effective_markings("main", PUBLIC, id, None)
            .expect("labels")
            .expect("complete");
        assert_eq!(
            labels["note"].contains(&label.to_owned()),
            !label.is_empty()
        );
        if label.is_empty() {
            assert_eq!(labels["note"], Vec::<String>::new());
            assert!(cell.load_link(&link).expect("public edge").exists());
        }
    }
}

fn action_call_type() -> norn_ir::ObjectTypeDef {
    let properties: Vec<_> = "actionId actionArtifactId actionVersion effectKind object input \
        effectiveInput derivedValues preconditionOutcomes parameterPins ruleBinding trace \
        actor turn transition from to rowOperations"
        .split_ascii_whitespace()
        .map(|id| json!({"id":id,"type":{"kind":"json-ext"},"constraints":{"nullable":true}}))
        .collect();
    decode(json!({"name":norn_kernel::ACTION_CALL_TYPE,"properties":properties}))
}

struct ReadAll {
    projected: bool,
}

impl norn_kernel::ActionAuthorizer for ReadAll {
    fn supports_reference_lineage(&self) -> bool {
        self.projected
    }

    fn authorize(
        &self,
        _: &norn_kernel::ActionAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Ok(())
    }

    fn authorize_read(
        &self,
        _: &norn_kernel::ActionReadAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Ok(())
    }

    fn authorize_read_type(
        &self,
        _: &norn_kernel::ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Ok(())
    }
}

fn turn(id: &str) -> norn_kernel::DecisionTurn {
    norn_kernel::DecisionTurn {
        id: id.into(),
        now: LogicalTime::from_millis(1000),
        world: norn_kernel::World::Main,
        consumes: None,
    }
}

fn action_call<'a>(
    action: &'a norn_ir::ActionRoot,
    id: &str,
    input: serde_json::Value,
) -> norn_kernel::ActionCall<'a> {
    norn_kernel::ActionCall {
        action,
        action_artifact_id: "hr.submit_leave.action",
        action_version: "1.0.0",
        scope: std::collections::BTreeMap::from([
            ("orgId".into(), "org_demo".into()),
            ("environmentId".into(), "dev".into()),
        ]),
        actor: "employee-1".into(),
        approved_intent: None,
        input: decode(input),
        idempotency_key: id.into(),
        object_type: None,
        turn: turn(id),
        trace: None,
    }
}

fn leave_model(laws: &[norn_ir::ArtifactEnvelope]) -> Model {
    let mut defs = decode::<Vec<_>>(json!([
        {"name":"hr.Employee","identity":[{"name":"primary","properties":["id"]}],"properties":[
            {"id":"id","type":{"kind":"text"}},{"id":"status","type":{"kind":"text"}},
            {"id":"national_id","type":{"kind":"text"},"markings":["pii"]},
            {"id":"summary","type":{"kind":"text"},"computed":"self.national_id"}
        ]},
        {"name":"hr.LeaveRequest","identity":[{"name":"primary","properties":["id"]}],"properties":[
            {"id":"id","type":{"kind":"text"}},{"id":"employee_id","type":{"kind":"text"}},
            {"id":"days","type":{"kind":"integer"}},
            {"id":"created_by","type":{"kind":"text"},"constraints":{"nullable":true},"protected":true}
        ],"links":[{"id":"employee","target":"hr.Employee","cardinality":{"to":"one","from":"many"}}]}
    ]));
    defs.push(action_call_type());
    common::model_of(&defs)
        .with_governing_laws(laws)
        .expect("governing laws")
}

fn employee_slice() -> serde_json::Value {
    json!({"name":"emp","objectType":"hr.Employee","key":{"property":{"from":"input","property":"employee_id"}}})
}

fn leave_action(
    slices: &serde_json::Value,
    aggregates: &serde_json::Value,
    conditions: &[&str],
    link: bool,
    stamped: bool,
) -> norn_ir::ActionRoot {
    decode(json!({
        "actionId":"hr.submit_leave","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,
        "inputSchema":{"type":"object","additionalProperties":false,"properties":{
            "id":{"type":"string"},"employee_id":{"type":"string"},"days":{"type":"integer"},"created_by":{"type":"string"}
        },"required":if stamped { vec!["id","employee_id","days","created_by"] } else { vec!["id","employee_id","days"] }},
        "outputSchema":{"type":"object","additionalProperties":false,"properties":{}},
        "derive":if stamped { json!([{"field":"created_by","expression":"actor.subjectId","inputRequired":false}]) } else { json!([]) },
        "slice":slices,"aggregates":aggregates,"preconditions":conditions,
        "createLinks":if link { json!([{"link":"employee","targetType":"hr.Employee","targetIdField":"employee_id"}]) } else { json!([]) },
        "writes":[{"entityKind":"hr.LeaveRequest","change":"created"}],
        "effectProgram":{
            "kind":"upsert_input_object","objectIdField":"id","objectKind":"hr.LeaveRequest",
            "entityArtifactId":"hr.LeaveRequest.entity","entityArtifactVersion":"1.0.0","writeMode":{"kind":"create_only"}
        }
    }))
}

fn call_leave(
    cell: &mut JsonHost,
    catalog: &norn_kernel::TypeCatalog<'_>,
    id: &str,
    employee: &str,
    action: &norn_ir::ActionRoot,
    projected: bool,
) -> &'static str {
    let before = cell.store().image().expect("before");
    let request = action_call(action, id, json!({"id":id,"employee_id":employee,"days":2}));
    let outcome = norn_kernel::commit_action(cell, catalog, &request, &ReadAll { projected });
    if outcome.is_err() {
        assert_eq!(cell.store().image().expect("after"), before);
    }
    match outcome {
        Ok(norn_kernel::ActionOutcome::Committed { .. }) => "committed",
        Err(norn_kernel::ActionRefusal::TargetNotFound) => "concealed",
        Err(norn_kernel::ActionRefusal::Decision(norn_kernel::DecisionRefusal::Host(
            CellError::MarkingDeclassificationInvalid(_),
        ))) => "classified",
        other => panic!("unexpected action outcome: {other:?}"),
    }
}

#[test]
fn create_only_reference_lineage_enforces_link_ifc() {
    let model = leave_model(&[]);
    let mut cell = memory(model.clone());
    let catalog = model.type_catalog();
    fact(
        &mut cell,
        "hr.Employee",
        "E1",
        json!({"id":"E1","status":"active","national_id":"private"}),
    );
    fact(
        &mut cell,
        "hr.Employee",
        "large",
        json!({"id":"large","status":"active","national_id":"S".repeat(300_000)}),
    );
    let clean = "slice.emp.status == 'active'";
    let marked = "slice.emp.national_id != 'unknown'";
    let mut outcomes = Vec::new();
    for (id, employee, expression, link, projected) in [
        ("clean", "E1", clean, true, true),
        ("marked", "E1", marked, true, true),
        ("marked-fact", "E1", marked, false, true),
        ("computed", "E1", "slice.emp.summary != ''", true, true),
        ("whole", "E1", "slice.emp != null", true, true),
        ("conservative", "E1", clean, true, false),
        ("large-projected", "large", clean, true, true),
        ("large-full", "large", clean, true, false),
    ] {
        let action = leave_action(
            &json!([employee_slice()]),
            &json!([]),
            &[expression],
            link,
            false,
        );
        outcomes.push(format!(
            "{id}: {}",
            call_leave(&mut cell, &catalog, id, employee, &action, projected)
        ));
    }
    expect![["clean: committed\nmarked: classified\nmarked-fact: committed\ncomputed: classified\nwhole: classified\nconservative: classified\nlarge-projected: committed\nlarge-full: concealed"]]
        .assert_eq(&outcomes.join("\n"));
    for (id, employee) in [("clean", "E1"), ("large-projected", "large")] {
        assert!(
            cell.load_link(&edge(
                ("hr.LeaveRequest", id),
                "employee",
                ("hr.Employee", employee)
            ))
            .expect("edge")
            .exists()
        );
        assert!(
            cell.store()
                .read()
                .effective_markings("main", "hr.LeaveRequest", id, None)
                .expect("labels")
                .expect("complete")
                .values()
                .all(Vec::is_empty)
        );
    }
    assert!(
        cell.store()
            .read()
            .effective_markings("main", "hr.LeaveRequest", "marked-fact", None)
            .expect("labels")
            .expect("complete")["days"]
            .contains(&"pii".to_owned())
    );
}
fn create_ifc_law(id: &str, expression: &str) -> norn_ir::ArtifactEnvelope {
    decode(json!({
        "artifactId":format!("hr.{id}.law"),"version":"0.1.0","kind":"law","name":id,
        "namespace":"hr","irVersion":"0.1","lifecycle":"draft","dependencies":[],
        "scope":{"orgId":"org_demo","environmentId":"dev"},
        "provenance":{"source":"system","sourcePath":"test"},
        "payload":{
            "id":id,"lawVersion":"0.1","modality":{"kind":"always"},"owner":"hr",
            "provenance":{"source":"system","sourcePath":"test"},"rationale":id,
            "response":{"kind":"predicate","expression":expression},
            "scope":{"objectTypes":["hr.LeaveRequest"],"root":{"kind":"entity","id":"hr.LeaveRequest"}},
            "severity":"error","subject":"hr.LeaveRequest"
        }
    }))
}

#[test]
fn stamped_and_unstamped_link_ifc_follow_laws_and_predicate_lineage() {
    let classified = create_ifc_law("read_secret", "self.employee.national_id != 'unknown'");
    let public = create_ifc_law("read_status", "self.employee.status == 'active'");
    for (id, law, matching, stamped, expected) in [
        ("law-field", &classified, true, false, "classified"),
        ("law-stale", &classified, false, false, "classified"),
        ("law-stamped-stale", &classified, false, true, "classified"),
        ("law-public", &public, true, false, "committed"),
    ] {
        let model = leave_model(std::slice::from_ref(law));
        let mut cell = memory(model.clone());
        fact(
            &mut cell,
            "hr.Employee",
            "E1",
            json!({"id":"E1","status":"active","national_id":"secret"}),
        );
        let mut catalog = model.type_catalog();
        if matching {
            catalog = catalog.with_governing_laws(model.law_artifacts());
        }
        let action = leave_action(&json!([employee_slice()]), &json!([]), &[], true, stamped);
        assert_eq!(
            call_leave(&mut cell, &catalog, id, "E1", &action, true),
            expected
        );
    }
    let model = leave_model(&[]);
    let mut cell = memory(model.clone());
    fact(
        &mut cell,
        "hr.Employee",
        "E1",
        json!({"id":"E1","status":"active","national_id":"secret"}),
    );
    let catalog = model.type_catalog();
    let existing = json!({"name":"existing","objectType":"hr.LeaveRequest","key":{"predicate":{"filter":{"employee_id":"employee_id"},"maxItems":10}}});
    let count = json!([{"name":"used","objectType":"hr.LeaveRequest","filter":{"employee_id":"employee_id"},"aggregate":{"kind":"sum","property":"days"},"maxItems":10}]);
    for (id, conditions, expected) in [
        (
            "stamp",
            &[
                "slice.emp.status == 'active' and (aggregates.used + input.days) <= 21",
                "all(slice.existing as r, r.days <= 10)",
            ][..],
            "committed",
        ),
        (
            "stamp-classified",
            &["all(slice.existing as r, r.days <= 10 and slice.emp.national_id != 'unknown')"][..],
            "classified",
        ),
    ] {
        let action = leave_action(
            &json!([employee_slice(), existing]),
            &count,
            conditions,
            true,
            true,
        );
        assert_eq!(
            call_leave(&mut cell, &catalog, id, "E1", &action, true),
            expected
        );
    }
    assert_eq!(
        cell.load(&FactKey::new("hr.LeaveRequest", "stamp"))
            .expect("stamped")
            .values
            .expect("live")["created_by"]
            .as_str(),
        Some("employee-1")
    );
    let employees = json!({"name":"all_emps","objectType":"hr.Employee","key":{"predicate":{"filter":{"id":"employee_id"},"maxItems":10}}});
    for (id, slices) in [
        ("point-first", json!([employee_slice(), employees])),
        ("predicate-first", json!([employees, employee_slice()])),
    ] {
        let action = leave_action(
            &slices,
            &json!([]),
            &[
                "slice.emp.status == 'active'",
                "all(slice.all_emps as e, e.status == 'active')",
            ],
            true,
            true,
        );
        assert_eq!(
            call_leave(&mut cell, &catalog, id, "E1", &action, true),
            "classified"
        );
    }
}

fn decision_output(op: &str, from: &str, to: &str, create: bool) -> norn_ir::DecisionOutput {
    let facts = if create {
        [from, to]
            .into_iter()
            .map(|id| json!({"op":"create","objectType":"ifc.Public","key":id,"values":{"id":id}}))
            .collect()
    } else {
        Vec::new()
    };
    decode(json!({
        "facts":facts,"links":[{"op":op,"sourceType":"ifc.Public","sourceKey":from,"link":"linked","targetType":"ifc.Public","targetKey":to}],
        "commands":[],"timers":[]
    }))
}

#[test]
fn classified_decisions_cannot_materialize_or_remove_public_links() {
    let model = model(json!([
        {"name":"ifc.Secret","properties":[{"id":"ssn","type":{"kind":"text"},"markings":["pii"]}]},
        {"name":"ifc.Public","properties":[{"id":"id","type":{"kind":"text"}}],"links":[link_def("linked","ifc.Public","many")]}
    ]));
    let mut cell = memory(model.clone());
    let catalog = model.type_catalog();
    fact(
        &mut cell,
        "ifc.Secret",
        "secret",
        json!({"ssn":"classified"}),
    );
    for id in ["s", "t"] {
        fact(&mut cell, "ifc.Public", id, json!({"id":id}));
    }
    let public = ["s", "t"].map(|id| FactKey::new("ifc.Public", id));
    let secret = FactKey::new("ifc.Secret", "secret");
    let public_slice = norn_kernel::load_slice(&cell, public).expect("public facts");
    let spoof = norn_kernel::ObservationId("mapping-bundle:untrusted".into());
    cell.inject(&Observed {
        id: spoof.clone(),
        provenance: norn_kernel::Provenance {
            source: "external".into(),
            source_id: "input".into(),
            observed_at: LogicalTime::from_millis(500),
            mapping_version: "1".into(),
        },
        input: JsonObject::new(),
    })
    .expect("pending observation");
    for (id, op, source, target, create, spoofed) in [
        ("point-add", "add", "s", "t", false, false),
        ("spoofed-add", "add", "s", "t", false, true),
        ("new-endpoints", "add", "new-s", "new-t", true, false),
        ("point-remove", "remove", "s", "t", false, false),
    ] {
        if op == "remove" {
            norn_kernel::commit_decision(
                &mut cell,
                &catalog,
                &public_slice,
                &turn("public-add"),
                &decision_output("add", "s", "t", false),
            )
            .expect("public decision");
        }
        let slice = norn_kernel::load_slice(
            &cell,
            [
                secret.clone(),
                FactKey::new("ifc.Public", source),
                FactKey::new("ifc.Public", target),
            ],
        )
        .expect("classified facts");
        let turn = norn_kernel::DecisionTurn {
            consumes: spoofed.then(|| Consumed::Observation { id: spoof.clone() }),
            ..turn(id)
        };
        let before = cell.store().image().expect("before");
        let result = norn_kernel::commit_decision(
            &mut cell,
            &catalog,
            &slice,
            &turn,
            &decision_output(op, source, target, create),
        );
        assert!(
            matches!(
                result,
                Err(norn_kernel::DecisionRefusal::Host(
                    CellError::MarkingDeclassificationInvalid(_)
                ))
            ),
            "{id}: {result:?}"
        );
        assert_eq!(cell.store().image().expect("after"), before);
    }
    let query = predicate("ifc.Secret", json!({}));
    let pin = predicate_pin(&query, members(&cell, &query));
    assert_marking_refusal(&atomic_refusal(
        &mut cell,
        CellCommit {
            consumes: Some(Consumed::Observation { id: spoof }),
            predicate_reads: vec![pin],
            links: vec![link(
                edge(("ifc.Public", "s"), "linked", ("ifc.Public", "t")),
                1,
                false,
                json!({}),
            )],
            ..CellCommit::empty()
        },
    ));
}

#[test]
fn deterministic_replays_preserve_the_ledger_and_delivered_result_on_reopen() {
    let run = |payload| {
        let dir = simulator_dir();
        let path = dir.path().join("cell.sqlite");
        let identity = norn_cell::cell_identity::CellId::try_from(
            "00112233445566778899aabbccddeeff".to_owned(),
        )
        .expect("identity");
        let store = CellStore::open_bound(&path, law_model(), StoreOptions::default(), &identity)
            .expect("bound store");
        let open = || {
            law_cell(NativeEngine::open_unsynced(&path, StoreOptions::default()).expect("engine"))
                .expect("reopen")
        };
        let mut cell = SqliteCell::new(store, "law", law_cell_responder).expect("host");
        cell.commit(CellCommit {
            effects: vec![Effect::Perform(law_command(0, 0, payload))],
            events: vec![payload],
            writes: vec![fw_put(law_key(0), FactVersion::ABSENT, law_values(payload))],
            ..CellCommit::empty()
        })
        .expect("atomic enqueue");
        let ClaimOutcome::Fresh(command) = cell.claim_perform().expect("claim") else {
            panic!("fresh claim")
        };
        drop(cell);
        let mut cell = open();
        assert!(matches!(
            cell.perform(),
            Err(CellError::PerformOutcomeUnknown { generation: 0, .. })
        ));
        let delivered = cell
            .complete_perform(&command, WireInput::Result(payload))
            .expect("record")
            .expect("active");
        drop(cell);
        let mut cell = open();
        assert_eq!(cell.perform().expect("redelivery"), Some(delivered.clone()));
        consume(&mut cell, &delivered);
        let result = cell.store().image().expect("final image");
        drop(cell);
        let mut cell = open();
        assert!(cell.perform().expect("no pending result").is_none());
        assert_eq!(cell.store().image().expect("reopened image"), result);
        result
    };
    hegel(move |tc| {
        let payload = tc.draw(gs::integers::<u8>());
        assert_eq!(run(payload), run(payload));
    });
}
