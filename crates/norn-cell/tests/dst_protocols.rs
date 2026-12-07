//! Seeded schedules over native Cell operations and real RC1-2A federation actors.
//! Every replay starts from a fresh fixture; the delta-debugging shrinker preserves
//! the failed invariant and removes operations until 1-minimal.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use norn_cell::cell_identity::{CellId, CellOwnership, OwnershipGeneration};
use norn_cell::engine::{EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine};
use norn_cell::federation::{
    ActorReceipt, AuthorityBoundary, AuthorityKind, CellCommand, CellSplitHandoff, FederationError,
    NornCell, PartitionPlacement, PartitionTopology,
};
use norn_cell::{
    CellError, CellStore, InstalledDefinitionInput, MAIN_WORLD, Model, SqliteCell, StoreOptions,
};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::cell_commitment::{
    CommitmentEnvelope, CommitmentError, CommitmentId, CommitmentState,
};
use norn_kernel::escrow::{EscrowAllocation, EscrowBudget, EscrowError, EscrowId};
use norn_kernel::{
    CellCommit, CellHost as _, Command, CommandId, CommitError, Consumed, Effect, FactKey,
    FactMutation, FactVersion, FactWrite, FreshnessPolicy, Generation, IdempotencyKey,
};
use serde_json::json;

const SCOPE: &str = "protocol/test";
const ITEM: &str = "protocol.Item";
const BRANCH: &str = "simulation";
const ITEM_DEF: &str =
    r#"{"name":"protocol.Item","properties":[{"id":"value","type":{"kind":"integer"}}]}"#;
const DEF_SET: &str = r#"[{"irVersion":"0.1","artifactId":"protocol.Item.entity","kind":"entity","namespace":"protocol","name":"Item","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"protocol","environmentId":"test"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":"protocol.Item","properties":[{"id":"value","type":{"kind":"integer"}}]}}}]"#;

type Cell<E = NativeEngine> = SqliteCell<RuntimeValue, String, String, E>;
type Turn = CellCommit<RuntimeValue, String, String>;

#[derive(Debug, PartialEq, Eq)]
struct Failure(&'static str, String);
type Check<T = ()> = Result<T, Failure>;

fn checked<T>(at: &'static str, result: Result<T, impl std::fmt::Debug>) -> Check<T> {
    result.map_err(|error| Failure(at, format!("{error:?}")))
}
fn require<T: std::fmt::Debug + PartialEq>(name: &'static str, actual: &T, expected: &T) -> Check {
    if actual == expected {
        Ok(())
    } else {
        Err(Failure(
            name,
            format!("expected {expected:?}, found {actual:?}"),
        ))
    }
}
fn flag(name: &'static str, ok: bool) -> Check {
    require(name, &ok, &true)
}

struct DstHarness(u64);
impl DstHarness {
    /// `SplitMix64` supports seed zero.
    #[allow(clippy::expect_used, reason = "bounded test inputs")]
    fn choose(&mut self, bound: u32) -> u32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut word = self.0;
        word = (word ^ (word >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        word = (word ^ (word >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        let rem = (word ^ (word >> 31))
            .checked_rem(u64::from(bound))
            .expect("non-zero bound");
        u32::try_from(rem).expect("bounded choice")
    }
    fn trace<T>(&mut self, steps: usize, generate: fn(&mut Self) -> T) -> Vec<T> {
        (0..steps).map(|_| generate(self)).collect()
    }
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "delta-debugging partition math"
)]
fn shrink<T: Copy>(trace: &[T], mut fails: impl FnMut(&[T]) -> bool) -> Vec<T> {
    let mut minimal = trace.to_vec();
    let mut partitions = 2;
    while !minimal.is_empty() {
        let chunk = minimal.len().div_ceil(partitions);
        let reduction = (0..minimal.len()).step_by(chunk).find_map(|start| {
            let mut cand = minimal.clone();
            cand.drain(start..(start + chunk).min(minimal.len()));
            fails(&cand).then_some(cand)
        });
        if let Some(cand) = reduction {
            minimal = cand;
            partitions = partitions.saturating_sub(1).max(2);
        } else if partitions >= minimal.len() {
            break;
        } else {
            partitions = (partitions * 2).min(minimal.len());
        }
    }
    minimal
}

#[track_caller]
#[allow(clippy::panic, reason = "DST counterexample diagnostic")]
fn assert_trace<T: Copy + std::fmt::Debug>(seed: u64, trace: &[T], run: impl Fn(&[T]) -> Check) {
    if let Err(Failure(name, _)) = run(trace) {
        let minimal = shrink(
            trace,
            |cand| matches!(run(cand), Err(Failure(tag, _)) if tag == name),
        );
        panic!(
            "seed={seed:#x}; 1-minimal trace ({name}): {minimal:#?}\n{:?}",
            run(&minimal)
        );
    }
}

#[test]
fn shrinks_to_same_failure_with_order_and_duplicates_intact() {
    let trace = [0, 7, 0, 7, 5, 0, 8, 0];
    let fails = |ops: &[u8]| {
        let sevens = ops
            .iter()
            .fold(0_usize, |acc, &op| acc.saturating_add(usize::from(op == 7)));
        sevens >= 2 && ops.last() == Some(&8)
    };
    assert_eq!(shrink(&trace, fails), [7, 7, 8]);
}

#[derive(Clone, Copy, Debug)]
enum CellOp {
    Write(u32, bool, Option<u32>),
    Retry(u32),
    Fork,
    ForkWrite(u32),
    ReplayFork,
    Compact,
    Discard,
    Install(bool),
    Backup,
    Restore,
    Restart,
}

fn cell_op(rng: &mut DstHarness) -> CellOp {
    let val = rng.choose(100);
    match rng.choose(14) {
        0 | 1 => CellOp::Write(val, false, None),
        2 => CellOp::Write(val, true, None),
        3 => CellOp::Write(val, false, Some(rng.choose(24))),
        4 => CellOp::Retry(rng.choose(3)),
        5 => CellOp::Fork,
        6 => CellOp::ForkWrite(val),
        7 => CellOp::ReplayFork,
        8 => CellOp::Discard,
        9 => CellOp::Install(rng.choose(2) == 0),
        10 => CellOp::Backup,
        11 => CellOp::Restore,
        12 => CellOp::Compact,
        _ => CellOp::Restart,
    }
}

#[allow(clippy::expect_used, reason = "static fixture model")]
fn model() -> Model {
    let item: ObjectTypeDef = serde_json::from_str(ITEM_DEF).expect("fixture object");
    Model::from_definitions(&[item], &[]).expect("fixture model")
}
#[allow(clippy::expect_used, reason = "empty model for federation cells")]
fn empty_model() -> Model {
    Model::from_definitions(&[], &[]).expect("empty model")
}
fn definition_set() -> Check<String> {
    let val: serde_json::Value = checked("def json", serde_json::from_str(DEF_SET))?;
    let runtime = checked("definition artifact", RuntimeValue::from_json(val))?;
    let bytes = checked("canonical def", runtime.canonical_json())?;
    checked("canonical utf8", String::from_utf8(bytes))
}
fn cell_at(path: &Path, switch: &FaultSwitch) -> Check<Cell<FaultEngine<NativeEngine>>> {
    let engine = checked(
        "open engine",
        NativeEngine::open_unsynced(path, StoreOptions::default()),
    )?;
    let fault = FaultEngine::new(engine, switch.clone());
    let store = checked("reopen cell", CellStore::from_engine(fault, model()))?;
    checked(
        "bind scope",
        SqliteCell::new(store, SCOPE, |cmd: &Command<String>| cmd.payload.clone()),
    )
}
fn put(expected: u64, value: u32) -> Turn {
    let values = BTreeMap::from([("value".to_owned(), RuntimeValue::from(i64::from(value)))]);
    Turn {
        writes: vec![FactWrite {
            key: FactKey::new(ITEM, "item"),
            expected: FactVersion(expected),
            mutation: FactMutation::Put { values },
        }],
        events: vec![RuntimeValue::from("fixture.write")],
        ..Turn::empty()
    }
}
fn value<E: norn_cell::engine::SqlEngine>(
    store: &CellStore<E>,
    world: &str,
) -> Check<Option<RuntimeValue>> {
    Ok(
        checked("position read", store.read().object(world, ITEM, "item"))?
            .and_then(|mut row| row.values.remove("value")),
    )
}

struct CellHistory {
    dir: tempfile::TempDir,
    switch: FaultSwitch,
    cell: Option<Cell<FaultEngine<NativeEngine>>>,
    fork: Option<(Cell, u64, Option<RuntimeValue>, bool)>,
    backup: Option<(norn_cell::LedgerHead, Option<RuntimeValue>)>,
    version: u64,
    active: u64,
    latest: Option<RuntimeValue>,
    keys: BTreeSet<u32>,
}

impl CellHistory {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
    #[allow(clippy::expect_used, reason = "cell always opened")]
    fn cell(&mut self) -> &mut Cell<FaultEngine<NativeEngine>> {
        self.cell.as_mut().expect("opened cell")
    }
    fn reopen(&mut self) -> Check {
        drop(self.cell.take());
        self.cell = Some(cell_at(&self.path("live.sqlite"), &self.switch)?);
        Ok(())
    }
    #[allow(clippy::arithmetic_side_effects, reason = "bounded test counter")]
    fn write(&mut self, number: u32, stale: bool, crash_at: Option<u32>) -> Check {
        let expected = if stale {
            self.version.saturating_add(1)
        } else {
            self.version
        };
        let before = checked("pre-write head", self.cell().store().verified_head())?;
        if let Some(at_statement) = crash_at {
            self.switch.arm(EngineFault {
                kind: EngineFaultKind::Crash,
                transaction: 0,
                at_statement,
            });
        }
        let result = self.cell().commit(put(expected, number));
        let fired = self.switch.disarm();
        if crash_at.is_some() {
            flag("scheduled commit crash fired", fired)?;
            flag("crashed write refused", result.is_err())?;
            self.reopen()?;
            let head = checked("recovered head", self.cell().store().verified_head())?;
            require("crashed commit left no ledger receipt", &head, &before)?;
        } else if stale {
            flag(
                "stale fact CAS refused",
                matches!(result, Err(CommitError::Conflict { .. })),
            )?;
            let post = checked("post-CAS head", self.cell().store().verified_head())?;
            require("stale write left no ledger receipt", &post, &before)?;
        } else {
            checked("live write", result)?;
            self.latest = Some(RuntimeValue::from(i64::from(number)));
            self.version += 1;
        }
        Ok(())
    }
    #[allow(clippy::arithmetic_side_effects, reason = "bounded test counter")]
    fn retry(&mut self, key: u32) -> Check {
        let fresh = self.keys.insert(key);
        let before = checked("before retry", self.cell().store().verified_head())?;
        let events = vec![RuntimeValue::from("fixture.retry")];
        checked(
            "idempotent event",
            self.cell()
                .commit_host_events_idempotently(&format!("protocol-{key}"), events),
        )?;
        let after = checked("after retry", self.cell().store().verified_head())?;
        let expected = before.commits + u64::from(fresh);
        require(
            "exactly one event receipt per key",
            &after.commits,
            &expected,
        )
    }
    fn fork(&mut self) -> Check {
        let live = checked(
            "open fork source",
            CellStore::open(&self.path("live.sqlite"), model(), StoreOptions::default()),
        )?;
        let head = checked("fork head", live.verified_head())?;
        let fork = checked("committed fork", live.fork(BRANCH, &head))?;
        let host = checked(
            "fork host",
            SqliteCell::new(fork, SCOPE, |cmd: &Command<String>| cmd.payload.clone()),
        )?;
        self.fork = Some((host, self.version, self.latest.clone(), false));
        Ok(())
    }
    #[allow(clippy::arithmetic_side_effects, reason = "bounded test counter")]
    fn fork_write(&mut self, number: u32) -> Check {
        if let Some((fork, version, latest, closed)) = self.fork.as_mut() {
            let res = fork.commit(put(*version, number));
            if *closed {
                let err = matches!(res, Err(CommitError::Host(CellError::ForkClosed { .. })));
                flag("discarded fork write refused", err)?;
            } else {
                checked("fork-only commit", res)?;
                *version += 1;
                *latest = Some(RuntimeValue::from(i64::from(number)));
            }
        }
        Ok(())
    }
    #[allow(clippy::expect_used, reason = "open fork always has a pin")]
    fn replay_fork(&mut self) -> Check {
        if let Some((fork, _, _, closed)) = &self.fork {
            let res = fork.store().verified_head();
            if *closed {
                let closed_err = matches!(res, Err(CellError::ForkClosed { .. }));
                flag("closed fork cannot replay", closed_err)?;
            } else {
                let head = checked("fork tip", res)?;
                let replayed = checked("fork replay", fork.store().read().verify_ledger())?;
                require("fork receipts replay to tip", &replayed, &head)?;
                let base = fork.store().fork_pin().expect("fork pin").base.commits;
                let suffix = checked("fork suffix", fork.store().read().receipts_after(base, 64))?;
                let local = suffix
                    .iter()
                    .all(|rec| rec.fork_pin().is_some_and(|pin| pin.world == BRANCH));
                flag("diff contains only fork-local receipts", local)?;
            }
        }
        Ok(())
    }
    fn discard(&mut self) -> Check {
        if let Some((fork, _, _, closed)) = self.fork.as_mut()
            && !*closed
        {
            checked("discard fork", fork.discard_fork())?;
            *closed = true;
        }
        Ok(())
    }
    #[allow(clippy::arithmetic_side_effects, reason = "bounded test counter")]
    fn install(&mut self, stale: bool) -> Check {
        let expected = if stale { self.active + 1 } else { self.active };
        let input = InstalledDefinitionInput {
            canonical_set: definition_set()?,
            registry: vec![],
            receipt_sha256: format!("definition-{}", self.active + 1),
            admission_receipt: None,
            readmission: None,
            diff: json!({}),
            installed_at: self.active + 1,
            layout: None,
        };
        let res = self
            .cell()
            .install_definitions(model(), input, Some(expected));
        if stale {
            let conflict = matches!(res, Err(CellError::DefinitionVersionConflict { .. }));
            flag("stale definitions CAS refused", conflict)?;
        } else {
            self.active += 1;
            let applied = checked("apply definitions", res)?;
            require(
                "installed definition revision",
                &applied.version,
                &self.active,
            )?;
        }
        Ok(())
    }
    fn compact(&self) -> Check {
        let engine = checked(
            "open live",
            rusqlite::Connection::open(self.path("live.sqlite")),
        )?;
        checked("compact live pages", engine.execute_batch("VACUUM"))
    }
    fn backup(&mut self) -> Check {
        let live = checked(
            "open backup source",
            CellStore::open(&self.path("live.sqlite"), model(), StoreOptions::default()),
        )?;
        let head = checked("backup head", live.verified_head())?;
        checked(
            "backup snapshot",
            live.backup_to_file(&self.path("backup.sqlite")),
        )?;
        self.backup = Some((head, self.latest.clone()));
        Ok(())
    }
    fn restore(&mut self) -> Check {
        if let Some((head, expected)) = &self.backup {
            let src = self.path("backup.sqlite");
            let engine = checked(
                "restore backup",
                NativeEngine::open_in_memory_from_file(&src),
            )?;
            let restored = checked("admit restored", CellStore::from_engine(engine, model()))?;
            let restored_head = checked("restored head", restored.verified_head())?;
            require(
                "restored watermark is exact backup cut",
                &restored_head,
                head,
            )?;
            let row = value(&restored, MAIN_WORLD)?;
            require("restore exposes only backed-up rows", &row, expected)?;
        }
        Ok(())
    }
    fn step(&mut self, op: CellOp) -> Check {
        match op {
            CellOp::Write(val, stale, crash_at) => self.write(val, stale, crash_at)?,
            CellOp::Retry(key) => self.retry(key)?,
            CellOp::Fork => self.fork()?,
            CellOp::ForkWrite(num) => self.fork_write(num)?,
            CellOp::ReplayFork => self.replay_fork()?,
            CellOp::Compact => self.compact()?,
            CellOp::Discard => self.discard()?,
            CellOp::Install(stale) => self.install(stale)?,
            CellOp::Backup => self.backup()?,
            CellOp::Restore => self.restore()?,
            CellOp::Restart => self.reopen()?,
        }
        self.check_state()
    }
    fn check_state(&mut self) -> Check {
        let version = self.version;
        let active = (self.active != 0).then_some(self.active);
        let reader = self.cell().store().read();
        let live_ver = checked("live version", reader.version(MAIN_WORLD, ITEM, "item"))?;
        require("live object version", &live_ver, &version)?;
        let rev = checked("active rev", reader.active_definitions_identity())?.map(|(v, _)| v);
        require("definition cutover survived", &rev, &active)?;
        let row = value(self.cell().store(), MAIN_WORLD)?;
        require("live and fork writes are isolated", &row, &self.latest)?;
        if let Some((fork, _, expected, closed)) = &self.fork {
            if *closed {
                let res = fork.store().read().object(MAIN_WORLD, ITEM, "item");
                let closed_err = matches!(res, Err(CellError::ForkClosed { .. }));
                flag("discarded fork denies rows", closed_err)?;
            } else {
                let frow = value(fork.store(), MAIN_WORLD)?;
                require(
                    "fork sees pinned prefix and its own writes",
                    &frow,
                    expected,
                )?;
            }
        }
        Ok(())
    }
}

fn cell_history(trace: &[CellOp]) -> Check {
    let mut history = CellHistory {
        dir: checked("cell tempdir", tempfile::tempdir())?,
        switch: FaultSwitch::default(),
        cell: None,
        version: 0,
        active: 0,
        latest: None,
        fork: None,
        backup: None,
        keys: BTreeSet::new(),
    };
    history.reopen()?;
    for &op in trace {
        history.step(op)?;
    }
    Ok(())
}

#[test]
fn native_cells_replay_seeded_faults() {
    let directed = [
        CellOp::Write(1, false, None),
        CellOp::Fork,
        CellOp::Backup,
        CellOp::Write(2, false, Some(12)),
        CellOp::Write(3, false, None),
        CellOp::Compact,
        CellOp::ForkWrite(4),
        CellOp::ReplayFork,
        CellOp::Discard,
        CellOp::ReplayFork,
        CellOp::ForkWrite(5),
        CellOp::Restore,
        CellOp::Install(false),
        CellOp::Install(true),
        CellOp::Retry(0),
        CellOp::Restart,
        CellOp::Retry(0),
    ];
    assert_trace(0, &directed, cell_history);
    for seed in 0..48 {
        assert_trace(seed, &DstHarness(seed).trace(24, cell_op), cell_history);
    }
}

#[derive(Clone, Copy, Debug)]
enum Callback {
    Complete(u64),
    Consume,
    Restart,
}

fn callbacks(trace: &[Callback]) -> Check {
    let dir = checked("worker tempdir", tempfile::tempdir())?;
    let path = dir.path().join("cell.sqlite");
    let switch = FaultSwitch::default();
    let mut cell = cell_at(&path, &switch)?;
    let old = Command {
        id: CommandId("worker".into()),
        generation: Generation(0),
        idempotency_key: IdempotencyKey("worker/0".into()),
        freshness: FreshnessPolicy::AppendOnly,
        deadline: None,
        payload: "old".into(),
    };
    let current = Command {
        generation: Generation(1),
        idempotency_key: IdempotencyKey("worker/1".into()),
        payload: "current".into(),
        ..old.clone()
    };
    for command in [&old, &current] {
        let batch = Turn {
            effects: vec![Effect::Perform(command.clone())],
            ..Turn::empty()
        };
        checked("enqueue worker", cell.commit(batch))?;
    }
    checked("claim current worker", cell.claim_perform())?;
    let (mut recorded, mut consumed) = (false, false);
    for op in trace {
        match op {
            Callback::Complete(epoch) => {
                let cmd = if *epoch == 0 { &old } else { &current };
                let expected = *epoch == 1 && !recorded;
                let done = checked(
                    "deliver worker",
                    cell.complete_perform(cmd, cmd.payload.clone()),
                )?;
                require(
                    "exactly one current worker completion",
                    &done.is_some(),
                    &expected,
                )?;
                recorded |= expected;
            }
            Callback::Consume => {
                let res = cell.commit(put(0, 1).consuming(Consumed::Result {
                    command: current.id.clone(),
                    generation: current.generation,
                }));
                if recorded && !consumed {
                    checked("apply current receipt", res)?;
                    consumed = true;
                }
            }
            Callback::Restart => {
                drop(cell);
                cell = cell_at(&path, &switch)?;
            }
        }
        let exp = consumed.then(|| RuntimeValue::from(1_i64));
        require(
            "worker applied once across restarts",
            &value(cell.store(), MAIN_WORLD)?,
            &exp,
        )?;
        let ver = checked(
            "worker version",
            cell.store().read().version(MAIN_WORLD, ITEM, "item"),
        )?;
        require(
            "duplicate consumption never writes",
            &ver,
            &u64::from(consumed),
        )?;
    }
    Ok(())
}

#[test]
fn worker_callbacks_reorder_duplicate_and_survive_restart() {
    assert_trace(
        0,
        &[
            Callback::Complete(0),
            Callback::Consume,
            Callback::Restart,
            Callback::Complete(1),
            Callback::Complete(0),
            Callback::Complete(1),
            Callback::Restart,
            Callback::Consume,
            Callback::Restart,
            Callback::Consume,
        ],
        callbacks,
    );
    for seed in 0..32 {
        let ops = DstHarness(seed).trace(20, |rng| match rng.choose(5) {
            0 | 1 => Callback::Complete(u64::from(rng.choose(2))),
            2 | 3 => Callback::Consume,
            _ => Callback::Restart,
        });
        assert_trace(seed, &ops, callbacks);
    }
}

fn cell_owner(digit: char, generation: u64) -> Check<CellOwnership> {
    let raw: String = std::iter::repeat_n(digit, 32).collect();
    Ok(CellOwnership {
        cell: checked("cell id", CellId::try_from(raw))?,
        generation: OwnershipGeneration(generation),
    })
}
fn two_cell_topology(east: &CellId, north: &CellId) -> Check<PartitionTopology> {
    let place = |cell: CellId| PartitionPlacement {
        cell,
        offline_pinned: None,
        local_only: false,
    };
    let east_auth = AuthorityBoundary {
        kind: AuthorityKind::Store,
        scope: "dst/east".into(),
    };
    let north_auth = AuthorityBoundary {
        kind: AuthorityKind::Warehouse,
        scope: "dst/north".into(),
    };
    checked(
        "partition topology",
        PartitionTopology::new(BTreeMap::from([
            (east_auth, place(east.clone())),
            (north_auth, place(north.clone())),
        ])),
    )
}
fn open_fault_actor(
    path: &Path,
    owner: CellOwnership,
    topology: &PartitionTopology,
    switch: &FaultSwitch,
) -> Check<NornCell<FaultEngine<NativeEngine>>> {
    let engine = checked(
        "open actor",
        NativeEngine::open_unsynced(path, StoreOptions::default()),
    )?;
    let fault = FaultEngine::new(engine, switch.clone());
    let store = checked(
        "bound store",
        CellStore::from_engine_bound(fault, empty_model(), &owner.cell),
    )?;
    checked(
        "open actor",
        NornCell::open(store, SCOPE.into(), owner, topology.clone()),
    )
}
fn try_open_native_actor(
    path: &Path,
    owner: CellOwnership,
    topology: &PartitionTopology,
) -> Result<NornCell<NativeEngine>, FederationError> {
    let engine = NativeEngine::open_unsynced(path, StoreOptions::default())?;
    let store = CellStore::from_engine_bound(engine, empty_model(), &owner.cell)?;
    NornCell::open(store, SCOPE.into(), owner, topology.clone())
}

#[derive(Clone, Copy, Debug)]
enum EscrowOp {
    Spend(usize, Option<u32>),
    Reserve(usize, Option<u32>),
    Deliver(usize),
    Resolve(usize, CommitmentState),
    Ack(usize),
    Partition(bool),
    Restart(usize),
    Tick,
}

fn escrow_op(rng: &mut DstHarness) -> EscrowOp {
    let node = usize::from(rng.choose(2) == 1);
    let idx = usize::try_from(rng.choose(6)).unwrap_or(0);
    let crash = (rng.choose(5) == 0).then(|| rng.choose(12));
    match rng.choose(11) {
        0 | 1 => EscrowOp::Spend(node, crash),
        2 | 3 => EscrowOp::Reserve(node, crash),
        4 | 5 => EscrowOp::Deliver(idx),
        6 => EscrowOp::Resolve(
            idx,
            match rng.choose(3) {
                0 => CommitmentState::Accepted,
                1 => CommitmentState::Expired,
                _ => CommitmentState::Released,
            },
        ),
        7 => EscrowOp::Ack(node),
        8 => EscrowOp::Partition(rng.choose(2) == 1),
        9 => EscrowOp::Restart(node),
        _ => EscrowOp::Tick,
    }
}

struct EscrowCluster {
    dir: tempfile::TempDir,
    topology: PartitionTopology,
    owners: [CellOwnership; 2],
    switches: [FaultSwitch; 2],
    cells: [Option<NornCell<FaultEngine<NativeEngine>>>; 2],
    quota: EscrowId,
    network: Vec<CommitmentEnvelope>,
    tracked: Vec<CommitmentId>,
    settled: BTreeSet<CommitmentId>,
    prev_used: [u64; 2],
    prev_states: [BTreeMap<CommitmentId, CommitmentState>; 2],
    partitioned: bool,
    now: u64,
    next_key: u64,
}

impl EscrowCluster {
    fn new() -> Check<Self> {
        let dir = checked("escrow tempdir", tempfile::tempdir())?;
        let owners = [cell_owner('a', 0)?, cell_owner('b', 0)?];
        let topology = two_cell_topology(&owners[0].cell, &owners[1].cell)?;
        let allocs = BTreeMap::from([(owners[0].cell.clone(), 2), (owners[1].cell.clone(), 2)]);
        let budget = checked(
            "escrow budget",
            EscrowBudget::new("dst-cap".into(), 4, allocs),
        )?;
        let quota = checked("budget id", budget.id())?;
        let mut cluster = Self {
            dir,
            topology,
            owners,
            switches: [FaultSwitch::default(), FaultSwitch::default()],
            cells: [None, None],
            quota,
            network: Vec::new(),
            tracked: Vec::new(),
            settled: BTreeSet::new(),
            prev_used: [0, 0],
            prev_states: [BTreeMap::new(), BTreeMap::new()],
            partitioned: false,
            now: 1,
            next_key: 2,
        };
        for node in 0..2 {
            cluster.reopen(node)?;
            checked(
                "install",
                cluster
                    .actor(node)
                    .submit(1, 1, CellCommand::Install(&budget)),
            )?;
        }
        Ok(cluster)
    }
    fn path(&self, node: usize) -> PathBuf {
        self.dir.path().join(if node == 0 {
            "east.sqlite"
        } else {
            "north.sqlite"
        })
    }
    #[allow(
        clippy::expect_used,
        clippy::indexing_slicing,
        reason = "two cluster nodes"
    )]
    fn actor(&mut self, node: usize) -> &mut NornCell<FaultEngine<NativeEngine>> {
        self.cells[node].as_mut().expect("opened actor")
    }
    #[allow(clippy::indexing_slicing, reason = "two cluster nodes")]
    fn reopen(&mut self, node: usize) -> Check {
        drop(self.cells[node].take());
        let (path, owner) = (self.path(node), self.owners[node].clone());
        let actor = open_fault_actor(&path, owner, &self.topology, &self.switches[node])?;
        self.cells[node] = Some(actor);
        Ok(())
    }
    fn alloc(&mut self, node: usize) -> Check<EscrowAllocation> {
        let quota = self.quota.clone();
        Ok(checked("read allocation", self.actor(node).allocation(&quota))?.value)
    }
    #[allow(clippy::indexing_slicing, reason = "two cluster nodes")]
    fn node_of(&self, id: &CellId) -> usize {
        usize::from(id == &self.owners[1].cell)
    }
    fn take_key(&mut self) -> u64 {
        let key = self.next_key;
        self.next_key = self.next_key.saturating_add(1);
        key
    }
    #[allow(clippy::indexing_slicing, reason = "two cluster nodes")]
    fn spend_or_reserve(&mut self, node: usize, reserve: bool, crash_at: Option<u32>) -> Check {
        let before = self.alloc(node)?;
        let (key, now, quota, peer) = (
            self.take_key(),
            self.now,
            self.quota.clone(),
            self.owners[1_usize.saturating_sub(node)].cell.clone(),
        );
        if let Some(at_statement) = crash_at {
            self.switches[node].arm(EngineFault {
                kind: EngineFaultKind::Crash,
                transaction: 1,
                at_statement,
            });
        }
        let cmd = if reserve {
            CellCommand::Reserve {
                target: &peer,
                budget: &quota,
                amount: 1,
                expires_at: now.saturating_add(2),
            }
        } else {
            CellCommand::Spend {
                budget: &quota,
                amount: 1,
            }
        };
        let res = self.actor(node).submit(key, now, cmd);
        if self.switches[node].disarm() {
            flag("crashed actor op refused", res.is_err())?;
            self.reopen(node)?;
            return require("crashed actor op rolled back", &self.alloc(node)?, &before);
        }
        if before.local_slack() == 0 {
            let err = matches!(
                res,
                Err(FederationError::Escrow(EscrowError::InsufficientSlack))
            );
            return flag("zero slack refused", err);
        }
        flag("scheduled actor crash fired", crash_at.is_none())?;
        let receipt = checked("actor spend/reserve", res)?;
        if reserve {
            let msg = checked(
                "reserve envelope",
                receipt.outgoing.ok_or("missing outgoing"),
            )?;
            let wire = checked("canonical encode", msg.canonical_json())?;
            let dec = checked(
                "canonical decode",
                CommitmentEnvelope::from_canonical_json(&wire),
            )?;
            require("canonical roundtrip", &dec, &msg)?;
            self.tracked.push(msg.commitment.id.clone());
            self.network.push(msg);
        }
        Ok(())
    }
    #[allow(clippy::indexing_slicing, reason = "two cluster nodes")]
    fn deliver(&mut self, idx: usize) -> Check {
        if self.partitioned || self.network.is_empty() {
            return Ok(());
        }
        let pos = idx.checked_rem(self.network.len()).unwrap_or(0);
        let msg = self.network[pos].clone();
        let sender = self.owners[self.node_of(msg.sender())].clone();
        let recipient = self.node_of(msg.recipient());
        let now = self.now;
        let first = checked("deliver", self.actor(recipient).receive(now, &sender, &msg))?;
        let replay = checked("dedupe", self.actor(recipient).receive(now, &sender, &msg))?;
        require("inbox dedupe returns same receipt", &replay, &first)?;
        if msg.state.is_terminal() && msg.state != CommitmentState::Accepted {
            self.settled.insert(msg.commitment.id);
        }
        Ok(())
    }
    #[allow(clippy::indexing_slicing, reason = "two cluster nodes")]
    fn resolve(&mut self, idx: usize, state: CommitmentState) -> Check {
        if self.tracked.is_empty() {
            return Ok(());
        }
        let pos = idx.checked_rem(self.tracked.len()).unwrap_or(0);
        let id = self.tracked[pos].clone();
        let target = 1_usize.saturating_sub(self.node_of(&id.origin));
        let (key, now) = (self.take_key(), self.now);
        match self
            .actor(target)
            .submit(key, now, CellCommand::Resolve { id: &id, state })
        {
            Ok(receipt) => {
                let msg = checked("terminal msg", receipt.outgoing.ok_or("missing terminal"))?;
                if state == CommitmentState::Accepted {
                    self.settled.insert(id);
                }
                self.network.push(msg);
                Ok(())
            }
            Err(
                FederationError::UnknownCommitment
                | FederationError::Commitment(
                    CommitmentError::Deadline | CommitmentError::InvalidTransition,
                ),
            ) => Ok(()),
            Err(unexpected) => Err(Failure(
                "unexpected resolve error",
                format!("{unexpected:?}"),
            )),
        }
    }
    fn ack(&mut self, node: usize) -> Check {
        let pending = checked("outbox page", self.actor(node).outbox(0, 8))?.value;
        let Some(first) = pending.first() else {
            return Ok(());
        };
        let (key, now) = (self.take_key(), self.now);
        let cmd = CellCommand::Acknowledge {
            commit_seq: first.sender_commit_seq,
        };
        checked("ack outbox", self.actor(node).submit(key, now, cmd))?;
        Ok(())
    }
    #[allow(
        clippy::arithmetic_side_effects,
        clippy::expect_used,
        clippy::indexing_slicing,
        reason = "two cluster nodes"
    )]
    fn check_invariants(&mut self) -> Check {
        let r0 = checked(
            "read east",
            self.cells[0]
                .as_ref()
                .expect("east")
                .allocation(&self.quota),
        )?;
        let r1 = checked(
            "read north",
            self.cells[1]
                .as_ref()
                .expect("north")
                .allocation(&self.quota),
        )?;
        let merged = checked("merge frontiers", r0.frontier.merge(&r1.frontier))?;
        require("two-cell merged frontier", &merged.sequences().len(), &2)?;
        let (a0, a1) = (r0.value, r1.value);
        let unsettled = self.tracked.len().saturating_sub(self.settled.len());
        let in_flight = u64::try_from(unsettled).unwrap_or(0);
        let ok = a0.used() + a1.used() <= 4 && a0.allocated() + a1.allocated() + in_flight == 4;
        flag("global escrow cap and exact conservation", ok)?;
        for (node, alloc) in [(0, a0), (1, a1)] {
            flag(
                "usage bounded by allocation",
                alloc.used() <= alloc.allocated(),
            )?;
            flag("usage monotone", alloc.used() >= self.prev_used[node])?;
            self.prev_used[node] = alloc.used();
            let actor = self.cells[node].as_ref().expect("opened actor");
            for id in &self.tracked {
                let current = checked("read commitment", actor.commitment(id))?.value;
                if let Some(old) = self.prev_states[node].get(id).copied() {
                    let legal = match old {
                        CommitmentState::Reserved => current.is_some(),
                        CommitmentState::Accepted
                        | CommitmentState::Expired
                        | CommitmentState::Released => current == Some(old),
                    };
                    flag("commitment state monotone", legal)?;
                }
                if let Some(state) = current {
                    self.prev_states[node].insert(id.clone(), state);
                }
            }
        }
        Ok(())
    }
    fn step(&mut self, op: EscrowOp) -> Check {
        match op {
            EscrowOp::Spend(node, crash) => self.spend_or_reserve(node, false, crash)?,
            EscrowOp::Reserve(node, crash) => self.spend_or_reserve(node, true, crash)?,
            EscrowOp::Deliver(idx) => self.deliver(idx)?,
            EscrowOp::Resolve(idx, state) => self.resolve(idx, state)?,
            EscrowOp::Ack(node) => self.ack(node)?,
            EscrowOp::Partition(split) => self.partitioned = split,
            EscrowOp::Restart(node) => self.reopen(node)?,
            EscrowOp::Tick => self.now = self.now.saturating_add(1),
        }
        self.check_invariants()
    }
}

fn escrow(trace: &[EscrowOp]) -> Check {
    let mut cluster = EscrowCluster::new()?;
    for &op in trace {
        cluster.step(op)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandoffPhase {
    Active,
    Fenced,
    SnapshotCopied,
    HandedOff,
}

#[derive(Clone, Copy, Debug)]
enum HandoffOp {
    Spend(bool, bool, u64),
    Rotate,
    Fence,
    Copy,
    Publish,
    Restart,
}

fn handoff_op(rng: &mut DstHarness) -> HandoffOp {
    match rng.choose(9) {
        0 => HandoffOp::Rotate,
        1 => HandoffOp::Fence,
        2 => HandoffOp::Copy,
        3 => HandoffOp::Publish,
        4 => HandoffOp::Restart,
        _ => HandoffOp::Spend(
            rng.choose(3) == 0,
            rng.choose(3) == 1,
            u64::from(rng.choose(5)).saturating_add(10),
        ),
    }
}

struct HandoffSim {
    _dir: tempfile::TempDir,
    src_path: PathBuf,
    snap_path: PathBuf,
    src_owner0: CellOwnership,
    dst_cell: CellId,
    topology: PartitionTopology,
    quota: EscrowId,
    src: NornCell<NativeEngine>,
    stale: NornCell<NativeEngine>,
    dst: NornCell<NativeEngine>,
    phase: HandoffPhase,
    src_gen: u64,
    now: u64,
    admin_key: u64,
    src_receipts: BTreeMap<u64, ActorReceipt>,
    dst_receipts: BTreeMap<u64, ActorReceipt>,
    frozen_used: Option<u64>,
}

impl HandoffSim {
    fn new() -> Check<Self> {
        let dir = checked("handoff tempdir", tempfile::tempdir())?;
        let src_path = dir.path().join("source.sqlite");
        let dst_path = dir.path().join("dest.sqlite");
        let snap_path = dir.path().join("snapshot.sqlite");
        let (src_owner0, dst_owner) = (cell_owner('a', 0)?, cell_owner('b', 0)?);
        let topology = two_cell_topology(&src_owner0.cell, &dst_owner.cell)?;
        let allocs = BTreeMap::from([(src_owner0.cell.clone(), 32), (dst_owner.cell.clone(), 32)]);
        let budget = checked(
            "handoff budget",
            EscrowBudget::new("handoff-cap".into(), 64, allocs),
        )?;
        let quota = checked("handoff budget id", budget.id())?;
        let mut src = checked(
            "open src",
            try_open_native_actor(&src_path, src_owner0.clone(), &topology),
        )?;
        let stale = checked(
            "open stale",
            try_open_native_actor(&src_path, src_owner0.clone(), &topology),
        )?;
        let dst_cell = dst_owner.cell.clone();
        let mut dst = checked(
            "open dst",
            try_open_native_actor(&dst_path, dst_owner, &topology),
        )?;
        checked(
            "install src",
            src.submit(1, 1, CellCommand::Install(&budget)),
        )?;
        checked(
            "install dst",
            dst.submit(1, 1, CellCommand::Install(&budget)),
        )?;
        Ok(Self {
            _dir: dir,
            src_path,
            snap_path,
            src_owner0,
            dst_cell,
            topology,
            quota,
            src,
            stale,
            dst,
            phase: HandoffPhase::Active,
            src_gen: 0,
            now: 2,
            admin_key: 100,
            src_receipts: BTreeMap::new(),
            dst_receipts: BTreeMap::new(),
            frozen_used: None,
        })
    }
    fn is_redirect<T>(&self, res: &Result<T, FederationError>) -> bool {
        matches!(res, Err(FederationError::Redirect(target)) if target == &self.dst_cell)
    }
    fn next_admin(&mut self) -> u64 {
        self.admin_key = self.admin_key.saturating_add(1);
        self.admin_key
    }
    fn spend(&mut self, on_dest: bool, stale: bool, key: u64) -> Check {
        let cmd = CellCommand::Spend {
            budget: &self.quota,
            amount: 1,
        };
        if stale && self.src_gen > 0 {
            let res = self.stale.submit(key, self.now, cmd);
            let ok = match self.phase {
                HandoffPhase::HandedOff => self.is_redirect(&res),
                HandoffPhase::Active | HandoffPhase::Fenced | HandoffPhase::SnapshotCopied => {
                    matches!(res, Err(FederationError::StaleOwnership))
                }
            };
            return flag("stale handle fenced or redirected", ok);
        }
        if on_dest {
            if self.phase == HandoffPhase::HandedOff {
                let rec = checked("dest spend", self.dst.submit(key, self.now, cmd))?;
                if let Some(prev) = self.dst_receipts.get(&key) {
                    require("dest replay receipt", &rec, prev)?;
                } else {
                    self.dst_receipts.insert(key, rec);
                }
            }
            return Ok(());
        }
        let res = self.src.submit(key, self.now, cmd);
        match self.phase {
            HandoffPhase::Active => {
                let rec = checked("active source spend", res)?;
                if let Some(prev) = self.src_receipts.get(&key) {
                    require("source replay receipt", &rec, prev)?;
                } else {
                    self.src_receipts.insert(key, rec);
                }
            }
            HandoffPhase::Fenced | HandoffPhase::SnapshotCopied => {
                flag(
                    "fenced source refuses spend",
                    matches!(res, Err(FederationError::Fenced)),
                )?;
            }
            HandoffPhase::HandedOff => {
                flag("retired source redirects spend", self.is_redirect(&res))?;
            }
        }
        Ok(())
    }
    fn open_at(&self, path: &Path, generation: u64) -> Check<NornCell<NativeEngine>> {
        let owner = cell_owner('a', generation)?;
        checked(
            "open actor",
            try_open_native_actor(path, owner, &self.topology),
        )
    }
    fn rotate(&mut self) -> Check {
        let key = self.next_admin();
        let res = self.src.submit(key, self.now, CellCommand::Rotate);
        match self.phase {
            HandoffPhase::Active => {
                checked("rotate active source", res)?;
                self.src_gen = self.src_gen.saturating_add(1);
                self.src = self.open_at(&self.src_path, self.src_gen)?;
            }
            HandoffPhase::Fenced | HandoffPhase::SnapshotCopied => {
                flag(
                    "rotate refused while fenced",
                    matches!(res, Err(FederationError::Fenced)),
                )?;
            }
            HandoffPhase::HandedOff => {
                flag("rotate redirected after handoff", self.is_redirect(&res))?;
            }
        }
        Ok(())
    }
    fn fence(&mut self) -> Check {
        let key = self.next_admin();
        let used_before = (self.phase == HandoffPhase::Active)
            .then(|| checked("pre-fence", self.src.allocation(&self.quota)).map(|r| r.value.used()))
            .transpose()?;
        let cmd = CellCommand::Fence {
            destination: &self.dst_cell,
        };
        let res = self.src.submit(key, self.now, cmd);
        match self.phase {
            HandoffPhase::Active => {
                checked("fence active source", res)?;
                self.src_gen = self.src_gen.saturating_add(1);
                self.phase = HandoffPhase::Fenced;
                self.frozen_used = used_before;
                self.src = self.open_at(&self.src_path, self.src_gen)?;
                let state = checked("read handoff", self.src.handoff())?;
                require(
                    "fenced state",
                    &state,
                    &CellSplitHandoff::Fenced(self.dst_cell.clone()),
                )?;
            }
            HandoffPhase::Fenced | HandoffPhase::SnapshotCopied => {
                flag(
                    "double fence refused",
                    matches!(res, Err(FederationError::Fenced)),
                )?;
            }
            HandoffPhase::HandedOff => {
                flag("fence redirected after handoff", self.is_redirect(&res))?;
            }
        }
        Ok(())
    }
    fn copy(&mut self) -> Check {
        let key = self.next_admin();
        if self.phase == HandoffPhase::Fenced {
            checked(
                "backup fenced source",
                self.src.backup_to_file(&self.snap_path),
            )?;
            checked(
                "mark copied",
                self.src.submit(key, self.now, CellCommand::SnapshotCopied),
            )?;
            self.phase = HandoffPhase::SnapshotCopied;
            let snap = self.open_at(&self.snap_path, self.src_gen)?;
            let state = checked("snap handoff", snap.handoff())?;
            let exp = CellSplitHandoff::Fenced(self.dst_cell.clone());
            return require("snapshot retains fenced state", &state, &exp);
        }
        let res = self.src.submit(key, self.now, CellCommand::SnapshotCopied);
        let ok = match self.phase {
            HandoffPhase::HandedOff => self.is_redirect(&res),
            HandoffPhase::Active | HandoffPhase::SnapshotCopied | HandoffPhase::Fenced => {
                matches!(res, Err(FederationError::InvalidHandoff))
            }
        };
        flag("out-of-order copy refused", ok)
    }
    fn publish(&mut self) -> Check {
        let key = self.next_admin();
        let res = self.src.submit(key, self.now, CellCommand::HandOff);
        match self.phase {
            HandoffPhase::SnapshotCopied => {
                checked("publish handoff", res)?;
                self.phase = HandoffPhase::HandedOff;
                let backup = self.src.backup_to_file(&self.snap_path);
                flag("retired backup redirected", self.is_redirect(&backup))?;
            }
            HandoffPhase::Active | HandoffPhase::Fenced => {
                let invalid = matches!(res, Err(FederationError::InvalidHandoff));
                flag("publish before copy refused", invalid)?;
            }
            HandoffPhase::HandedOff => {
                flag("duplicate publish redirects", self.is_redirect(&res))?;
            }
        }
        Ok(())
    }
    fn restart(&mut self) -> Check {
        let owner = cell_owner('a', self.src_gen)?;
        let reopened = try_open_native_actor(&self.src_path, owner, &self.topology);
        if self.phase == HandoffPhase::HandedOff {
            return flag(
                "reopen retired source redirects",
                self.is_redirect(&reopened),
            );
        }
        self.src = checked("reopen active/fenced src", reopened)?;
        let expected = match self.phase {
            HandoffPhase::Active => CellSplitHandoff::Active,
            HandoffPhase::Fenced => CellSplitHandoff::Fenced(self.dst_cell.clone()),
            HandoffPhase::SnapshotCopied => CellSplitHandoff::SnapshotCopied(self.dst_cell.clone()),
            HandoffPhase::HandedOff => CellSplitHandoff::HandedOff(self.dst_cell.clone()),
        };
        let actual = checked("reopened handoff", self.src.handoff())?;
        require("handoff phase survives restart", &actual, &expected)?;
        if self.src_gen > 0 {
            let stale =
                try_open_native_actor(&self.src_path, self.src_owner0.clone(), &self.topology);
            let refused = matches!(stale, Err(FederationError::StaleOwnership));
            flag("stale gen refused on reopen", refused)?;
        }
        Ok(())
    }
    fn step(&mut self, op: HandoffOp) -> Check {
        self.now = self.now.saturating_add(1);
        match op {
            HandoffOp::Spend(on_dest, stale, key) => self.spend(on_dest, stale, key)?,
            HandoffOp::Rotate => self.rotate()?,
            HandoffOp::Fence => self.fence()?,
            HandoffOp::Copy => self.copy()?,
            HandoffOp::Publish => self.publish()?,
            HandoffOp::Restart => self.restart()?,
        }
        if self.phase == HandoffPhase::Active {
            let used = checked("src used", self.src.allocation(&self.quota))?
                .value
                .used();
            let count = u64::try_from(self.src_receipts.len()).unwrap_or(0);
            require("source spends match receipts", &used, &count)?;
        } else if let Some(frozen) = self.frozen_used {
            let count = u64::try_from(self.src_receipts.len()).unwrap_or(0);
            require("frozen source never gained spends", &count, &frozen)?;
        }
        if self.phase == HandoffPhase::HandedOff {
            let used = checked("dst used", self.dst.allocation(&self.quota))?
                .value
                .used();
            let count = u64::try_from(self.dst_receipts.len()).unwrap_or(0);
            require("dest spends match receipts", &used, &count)?;
        }
        Ok(())
    }
}

fn handoff(trace: &[HandoffOp]) -> Check {
    let mut sim = HandoffSim::new()?;
    for &op in trace {
        sim.step(op)?;
    }
    Ok(())
}

#[test]
fn two_cell_protocols_survive_partition_and_handoff_interleavings() {
    assert_trace(
        0,
        &[
            EscrowOp::Partition(true),
            EscrowOp::Reserve(0, Some(4)),
            EscrowOp::Reserve(0, None),
            EscrowOp::Spend(0, None),
            EscrowOp::Spend(0, None),
            EscrowOp::Reserve(1, None),
            EscrowOp::Deliver(0),
            EscrowOp::Restart(0),
            EscrowOp::Partition(false),
            EscrowOp::Deliver(0),
            EscrowOp::Deliver(0),
            EscrowOp::Resolve(0, CommitmentState::Accepted),
            EscrowOp::Deliver(1),
            EscrowOp::Tick,
            EscrowOp::Tick,
            EscrowOp::Resolve(1, CommitmentState::Expired),
            EscrowOp::Deliver(3),
            EscrowOp::Ack(0),
            EscrowOp::Ack(1),
            EscrowOp::Restart(1),
        ],
        escrow,
    );
    assert_trace(
        0,
        &[
            HandoffOp::Spend(false, false, 10),
            HandoffOp::Spend(false, false, 10),
            HandoffOp::Rotate,
            HandoffOp::Spend(false, true, 11),
            HandoffOp::Publish,
            HandoffOp::Fence,
            HandoffOp::Restart,
            HandoffOp::Spend(false, false, 11),
            HandoffOp::Publish,
            HandoffOp::Copy,
            HandoffOp::Restart,
            HandoffOp::Publish,
            HandoffOp::Restart,
            HandoffOp::Spend(false, false, 12),
            HandoffOp::Spend(true, false, 12),
            HandoffOp::Spend(true, false, 12),
        ],
        handoff,
    );
    for seed in 0..32 {
        assert_trace(seed, &DstHarness(seed).trace(32, escrow_op), escrow);
        assert_trace(seed, &DstHarness(seed).trace(24, handoff_op), handoff);
    }
}
