//! Seeded schedules over native Cell operations and the two proposed protocols.
//! Every replay starts from a fresh fixture. The shrinker preserves the failed
//! invariant and removes operations until no single deletion reproduces it.
#![cfg(feature = "native")]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use norn_cell::engine::{EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine};
use norn_cell::{
    CellError, CellStore, InstalledDefinitionInput, MAIN_WORLD, Model, SqliteCell, StoreOptions,
};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::{
    CellCommit, CellHost as _, Command, CommandId, CommitError, Consumed, Effect, FactKey,
    FactMutation, FactVersion, FactWrite, FreshnessPolicy, Generation, IdempotencyKey,
};
use serde_json::json;

const SCOPE: &str = "protocol/test";
const ITEM: &str = "protocol.Item";
const BRANCH: &str = "simulation";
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

struct DstHarness(u64);

impl DstHarness {
    /// SplitMix64 supports seed zero.
    #[allow(
        clippy::expect_used,
        reason = "bounded test inputs and fixture diagnostics"
    )]
    fn choose(&mut self, bound: u32) -> u32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut word = self.0;
        word = (word ^ (word >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        word = (word ^ (word >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        u32::try_from((word ^ (word >> 31)) % u64::from(bound)).expect("bounded choice")
    }

    fn trace<T>(&mut self, steps: usize, generate: fn(&mut Self) -> T) -> Vec<T> {
        (0..steps).map(|_| generate(self)).collect()
    }
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "bounded test inputs and fixture diagnostics"
)]
fn shrink<T: Copy>(trace: &[T], mut fails: impl FnMut(&[T]) -> bool) -> Vec<T> {
    let mut minimal = trace.to_vec();
    let mut partitions = 2;
    while !minimal.is_empty() {
        let chunk = minimal.len().div_ceil(partitions);
        let reduction = (0..minimal.len()).step_by(chunk).find_map(|start| {
            let end = (start + chunk).min(minimal.len());
            let mut candidate = minimal.clone();
            candidate.drain(start..end);
            fails(&candidate).then_some(candidate)
        });
        if let Some(candidate) = reduction {
            minimal = candidate;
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
#[allow(clippy::panic, reason = "bounded test inputs and fixture diagnostics")]
fn assert_trace<T: Copy + std::fmt::Debug>(seed: u64, trace: &[T], run: impl Fn(&[T]) -> Check) {
    if let Err(Failure(name, _)) = run(trace) {
        let minimal = shrink(
            trace,
            |candidate| matches!(run(candidate), Err(Failure(tag, _)) if tag == name),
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
    let fails =
        |ops: &[u8]| ops.iter().filter(|&&op| op == 7).count() >= 2 && ops.last() == Some(&8);
    assert_eq!(shrink(&trace, fails), [7, 7, 8]);
}

#[derive(Clone, Copy, Debug)]
enum CellOp {
    Write {
        value: u32,
        stale: bool,
        crash_at: Option<u32>,
    },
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
    let value = rng.choose(100);
    match rng.choose(14) {
        0 | 1 => CellOp::Write {
            value,
            stale: false,
            crash_at: None,
        },
        2 => CellOp::Write {
            value,
            stale: true,
            crash_at: None,
        },
        3 => CellOp::Write {
            value,
            stale: false,
            crash_at: Some(rng.choose(24)),
        },
        4 => CellOp::Retry(rng.choose(3)),
        5 => CellOp::Fork,
        6 => CellOp::ForkWrite(value),
        7 => CellOp::ReplayFork,
        8 => CellOp::Discard,
        9 => CellOp::Install(rng.choose(2) == 0),
        10 => CellOp::Backup,
        11 => CellOp::Restore,
        12 => CellOp::Compact,
        _ => CellOp::Restart,
    }
}

#[allow(
    clippy::expect_used,
    reason = "bounded test inputs and fixture diagnostics"
)]
fn model() -> Model {
    let item: ObjectTypeDef = serde_json::from_value(item_definition()).expect("fixture object");
    Model::from_definitions(&[item], &[]).expect("fixture model")
}

fn item_definition() -> serde_json::Value {
    json!({
        "name": ITEM, "properties": [{"id": "value", "type": {"kind": "integer"}}]
    })
}

fn definition_set() -> Check<String> {
    let artifact = json!({
        "irVersion": "0.1", "artifactId": "protocol.Item.entity", "kind": "entity",
        "namespace": "protocol", "name": "Item", "version": "0.1.0", "lifecycle": "draft",
        "scope": {"orgId": "protocol", "environmentId": "test"},
        "dependencies": [], "provenance": {"source": "authoring_sdk"},
        "payload": {"entityVersion": "2.0", "objectType": item_definition()}
    });
    let runtime = checked(
        "definition artifact",
        RuntimeValue::from_json(json!([artifact])),
    )?;
    checked(
        "canonical definition bytes",
        String::from_utf8(checked(
            "canonical definition set",
            runtime.canonical_json(),
        )?),
    )
}

fn cell_at(path: &Path, switch: &FaultSwitch) -> Check<Cell<FaultEngine<NativeEngine>>> {
    let engine = checked(
        "open engine",
        NativeEngine::open_unsynced(path, StoreOptions::default()),
    )?;
    let store = checked(
        "reopen cell",
        CellStore::from_engine(FaultEngine::new(engine, switch.clone()), model()),
    )?;
    checked(
        "bind scope",
        SqliteCell::new(store, SCOPE, |command: &Command<String>| {
            command.payload.clone()
        }),
    )
}

fn put(expected: u64, value: u32) -> Turn {
    Turn {
        writes: vec![FactWrite {
            key: FactKey::new(ITEM, "item"),
            expected: FactVersion(expected),
            mutation: FactMutation::Put {
                values: BTreeMap::from([(
                    "value".to_owned(),
                    RuntimeValue::from(i64::from(value)),
                )]),
            },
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

    #[allow(
        clippy::expect_used,
        reason = "bounded test inputs and fixture diagnostics"
    )]
    fn cell(&mut self) -> &mut Cell<FaultEngine<NativeEngine>> {
        self.cell.as_mut().expect("opened cell")
    }

    fn reopen(&mut self) -> Check {
        drop(self.cell.take());
        self.cell = Some(cell_at(&self.path("live.sqlite"), &self.switch)?);
        Ok(())
    }

    #[allow(
        clippy::arithmetic_side_effects,
        reason = "bounded test inputs and fixture diagnostics"
    )]
    fn write(&mut self, number: u32, stale: bool, crash_at: Option<u32>) -> Check {
        let expected = if stale {
            self.version.saturating_add(1)
        } else {
            self.version
        };
        let before = checked("pre-write head", self.cell().store().verified_head())?;
        if let Some(statement) = crash_at {
            self.switch.arm(EngineFault {
                kind: EngineFaultKind::Crash,
                transaction: 0,
                at_statement: statement,
            });
        }
        let result = self.cell().commit(put(expected, number));
        let fired = self.switch.disarm();
        if crash_at.is_some() {
            require("scheduled commit crash fired", &fired, &true)?;
            require("crashed write refused", &result.is_err(), &true)?;
            self.reopen()?;
            require(
                "crashed commit left no ledger receipt",
                &checked("recovered head", self.cell().store().verified_head())?,
                &before,
            )?;
        } else if stale {
            require(
                "stale fact CAS refused",
                &matches!(result, Err(CommitError::Conflict { .. })),
                &true,
            )?;
            require(
                "stale write left no ledger receipt",
                &checked("post-CAS head", self.cell().store().verified_head())?,
                &before,
            )?;
        } else {
            checked("live write", result)?;
            self.latest = Some(RuntimeValue::from(i64::from(number)));
            self.version += 1;
        }
        Ok(())
    }

    #[allow(
        clippy::arithmetic_side_effects,
        reason = "bounded test inputs and fixture diagnostics"
    )]
    fn retry(&mut self, key: u32) -> Check {
        let fresh = self.keys.insert(key);
        let before = checked("before retry", self.cell().store().verified_head())?;
        checked(
            "idempotent event",
            self.cell().commit_host_events_idempotently(
                &format!("protocol-{key}"),
                vec![RuntimeValue::from("fixture.retry")],
            ),
        )?;
        let after = checked("after retry", self.cell().store().verified_head())?;
        require(
            "exactly one event receipt per key",
            &after.commits,
            &(before.commits + u64::from(fresh)),
        )?;
        Ok(())
    }

    fn fork(&mut self) -> Check {
        let live = checked(
            "open fork source",
            CellStore::open(&self.path("live.sqlite"), model(), StoreOptions::default()),
        )?;
        let head = checked("fork head", live.verified_head())?;
        let fork = checked("committed fork", live.fork(BRANCH, &head))?;
        let fork = checked(
            "fork host",
            SqliteCell::new(fork, SCOPE, |c: &Command<String>| c.payload.clone()),
        )?;
        self.fork = Some((fork, self.version, self.latest.clone(), false));
        Ok(())
    }

    #[allow(
        clippy::arithmetic_side_effects,
        reason = "bounded test inputs and fixture diagnostics"
    )]
    fn fork_write(&mut self, number: u32) -> Check {
        if let Some((fork, version, latest, closed)) = self.fork.as_mut() {
            let result = fork.commit(put(*version, number));
            if *closed {
                require(
                    "discarded fork write refused",
                    &matches!(result, Err(CommitError::Host(CellError::ForkClosed { .. }))),
                    &true,
                )?;
            } else {
                checked("fork-only commit", result)?;
                *version += 1;
                *latest = Some(RuntimeValue::from(i64::from(number)));
            }
        }
        Ok(())
    }

    #[allow(
        clippy::expect_used,
        reason = "bounded test inputs and fixture diagnostics"
    )]
    fn replay_fork(&mut self) -> Check {
        if let Some((fork, _, _, closed)) = &self.fork {
            let result = fork.store().verified_head();
            if *closed {
                require(
                    "closed fork cannot replay",
                    &matches!(result, Err(CellError::ForkClosed { .. })),
                    &true,
                )?;
            } else {
                let head = checked("fork tip", result)?;
                require(
                    "fork receipts replay to tip",
                    &checked("fork ledger replay", fork.store().read().verify_ledger())?,
                    &head,
                )?;
                let base = fork.store().fork_pin().expect("fork pin").base.commits;
                let suffix = checked(
                    "fork receipt suffix",
                    fork.store().read().receipts_after(base, 64),
                )?;
                require(
                    "diff contains only fork-local receipts",
                    &suffix
                        .iter()
                        .all(|r| r.fork_pin().is_some_and(|pin| pin.world == BRANCH)),
                    &true,
                )?;
            }
        }
        Ok(())
    }

    fn discard(&mut self) -> Check {
        if let Some((fork, _, _, closed)) = self.fork.as_mut() {
            if !*closed {
                checked("discard fork", fork.discard_fork())?;
                *closed = true;
            }
        }
        Ok(())
    }

    #[allow(
        clippy::arithmetic_side_effects,
        reason = "bounded test inputs and fixture diagnostics"
    )]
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
        let result = self
            .cell()
            .install_definitions(model(), input, Some(expected));
        if stale {
            require(
                "stale definitions CAS refused",
                &matches!(result, Err(CellError::DefinitionVersionConflict { .. })),
                &true,
            )?;
        } else {
            self.active += 1;
            require(
                "installed definition revision",
                &checked("apply definitions", result)?.version,
                &self.active,
            )?;
        }
        Ok(())
    }

    fn compact(&self) -> Check {
        let engine = checked(
            "open live engine for compaction",
            rusqlite::Connection::open(self.path("live.sqlite")),
        )?;
        checked(
            "compact live physical pages",
            engine.execute_batch("VACUUM"),
        )
    }

    fn backup(&mut self) -> Check {
        let live = checked(
            "open backup source",
            CellStore::open(&self.path("live.sqlite"), model(), StoreOptions::default()),
        )?;
        let head = checked("backup head", live.verified_head())?;
        checked(
            "backup published snapshot",
            live.backup_to_file(&self.path("backup.sqlite")),
        )?;
        self.backup = Some((head, self.latest.clone()));
        Ok(())
    }

    fn restore(&mut self) -> Check {
        if let Some((head, expected)) = &self.backup {
            let engine = checked(
                "restore backup",
                NativeEngine::open_in_memory_from_file(&self.path("backup.sqlite")),
            )?;
            let restored = checked(
                "admit restored model",
                CellStore::from_engine(engine, model()),
            )?;
            require(
                "restored watermark is exact backup cut",
                &checked("restored head", restored.verified_head())?,
                head,
            )?;
            require(
                "restore exposes only backed-up rows",
                &value(&restored, MAIN_WORLD)?,
                expected,
            )?;
        }
        Ok(())
    }

    fn step(&mut self, op: CellOp) -> Check {
        match op {
            CellOp::Write {
                value,
                stale,
                crash_at,
            } => self.write(value, stale, crash_at)?,
            CellOp::Retry(key) => self.retry(key)?,
            CellOp::Fork => self.fork()?,
            CellOp::ForkWrite(number) => self.fork_write(number)?,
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
        require(
            "live object version",
            &checked("live version", reader.version(MAIN_WORLD, ITEM, "item"))?,
            &version,
        )?;
        require(
            "definition cutover survived",
            &checked("active revision", reader.active_definitions_identity())?.map(|(v, _)| v),
            &active,
        )?;
        let row = value(self.cell().store(), MAIN_WORLD)?;
        require("live and fork writes are isolated", &row, &self.latest)?;
        if let Some((fork, _, expected, closed)) = &self.fork {
            if *closed {
                require(
                    "discarded fork denies rows",
                    &matches!(
                        fork.store().read().object(MAIN_WORLD, ITEM, "item"),
                        Err(CellError::ForkClosed { .. })
                    ),
                    &true,
                )?;
            } else {
                require(
                    "fork sees pinned prefix and its own writes",
                    &value(fork.store(), MAIN_WORLD)?,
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
        CellOp::Write {
            value: 1,
            stale: false,
            crash_at: None,
        },
        CellOp::Fork,
        CellOp::Backup,
        CellOp::Write {
            value: 2,
            stale: false,
            crash_at: Some(12),
        },
        CellOp::Write {
            value: 3,
            stale: false,
            crash_at: None,
        },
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
    for seed in 0..64 {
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
        checked(
            "enqueue worker",
            cell.commit(Turn {
                effects: vec![Effect::Perform(command.clone())],
                ..Turn::empty()
            }),
        )?;
    }
    checked("claim current worker", cell.claim_perform())?;
    let mut recorded = false;
    let mut consumed = false;
    for op in trace {
        match op {
            Callback::Complete(generation) => {
                let cmd = if *generation == 0 { &old } else { &current };
                let expected = *generation == 1 && !recorded;
                let completion = checked(
                    "deliver worker receipt",
                    cell.complete_perform(cmd, cmd.payload.clone()),
                )?;
                require(
                    "exactly one current worker completion",
                    &completion.is_some(),
                    &expected,
                )?;
                recorded |= expected;
            }
            Callback::Consume => {
                let result = cell.commit(put(0, 1).consuming(Consumed::Result {
                    command: current.id.clone(),
                    generation: current.generation,
                }));
                if recorded && !consumed {
                    checked("apply current receipt", result)?;
                    consumed = true;
                }
            }
            Callback::Restart => {
                drop(cell);
                cell = cell_at(&path, &switch)?;
            }
        }
        let expected = consumed.then(|| RuntimeValue::from(1_i64));
        require(
            "worker applied once across restarts",
            &value(cell.store(), MAIN_WORLD)?,
            &expected,
        )?;
        let version = checked(
            "worker output version",
            cell.store().read().version(MAIN_WORLD, ITEM, "item"),
        )?;
        require(
            "duplicate consumption never writes",
            &version,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Commitment {
    #[default]
    Missing,
    Reserved(u32),
    Accepted,
    Expired,
    Released,
}

impl Commitment {
    fn holds(self) -> bool {
        matches!(self, Self::Reserved(_) | Self::Accepted)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Transfer {
    #[default]
    Missing,
    InFlight(usize),
    Credited,
}

#[derive(Clone, Copy, Debug)]
enum EscrowOp {
    Reserve(usize),
    Accept(usize, bool),
    Expire(usize),
    Release(usize, bool),
    Send(usize, usize),
    Deliver(usize),
    Partition(bool),
    Online(usize, bool),
    Tick,
}

struct Escrow {
    /// The low bit identifies the issuing Cell, including during partitions.
    commitments: [Commitment; 6],
    transfers: [Transfer; 2],
    rights: [u32; 2],
    used: [u32; 2],
    online: [bool; 2],
    partitioned: bool,
    now: u32,
}

impl Escrow {
    fn reaches(&self, owner: usize, remote: bool) -> bool {
        self.online[owner] && (!remote || (!self.partitioned && self.online[1 - owner]))
    }

    #[allow(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        reason = "bounded test inputs and fixture diagnostics"
    )]
    fn set(&mut self, id: usize, phase: Commitment) {
        let owner = id % 2;
        match (self.commitments[id].holds(), phase.holds()) {
            (false, true) => {
                self.rights[owner] -= 1;
                self.used[owner] += 1;
            }
            (true, false) => {
                self.rights[owner] += 1;
                self.used[owner] -= 1;
            }
            _ => {}
        }
        self.commitments[id] = phase;
    }

    #[allow(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        reason = "two nodes and bounded commitments"
    )]
    fn step(&mut self, op: EscrowOp) {
        match op {
            EscrowOp::Online(node, up) => self.online[node] = up,
            EscrowOp::Partition(split) => self.partitioned = split,
            EscrowOp::Tick => self.now += 1,
            EscrowOp::Reserve(id)
                if self.reaches(id % 2, false)
                    && self.commitments[id] == Commitment::Missing
                    && self.rights[id % 2] > 0 =>
            {
                self.set(id, Commitment::Reserved(self.now + 2))
            }
            EscrowOp::Accept(id, remote)
                if self.reaches(id % 2, remote)
                    && matches!(self.commitments[id], Commitment::Reserved(deadline) if self.now < deadline) =>
            {
                self.set(id, Commitment::Accepted)
            }
            EscrowOp::Expire(id)
                if self.reaches(id % 2, false)
                    && matches!(self.commitments[id], Commitment::Reserved(deadline) if self.now >= deadline) =>
            {
                self.set(id, Commitment::Expired)
            }
            EscrowOp::Release(id, remote)
                if self.reaches(id % 2, remote) && self.commitments[id].holds() =>
            {
                self.set(id, Commitment::Released)
            }
            EscrowOp::Send(id, source)
                if self.online[source]
                    && self.rights[source] > 0
                    && self.transfers[id] == Transfer::Missing =>
            {
                self.rights[source] -= 1;
                self.transfers[id] = Transfer::InFlight(1 - source);
            }
            EscrowOp::Deliver(id) => {
                if let Transfer::InFlight(destination) = self.transfers[id]
                    && self.reaches(destination, true)
                {
                    self.rights[destination] += 1;
                    self.transfers[id] = Transfer::Credited;
                }
            }
            EscrowOp::Reserve(_)
            | EscrowOp::Accept(..)
            | EscrowOp::Expire(_)
            | EscrowOp::Release(..)
            | EscrowOp::Send(..) => {}
        }
    }
}

#[allow(
    clippy::expect_used,
    reason = "bounded test inputs and fixture diagnostics"
)]
fn escrow_op(rng: &mut DstHarness) -> EscrowOp {
    let id = usize::try_from(rng.choose(6)).expect("commitment ID");
    let node = id % 2;
    let transfer = usize::try_from(rng.choose(2)).expect("transfer ID");
    let flag = rng.choose(2) == 1;
    match rng.choose(10) {
        0 | 1 => EscrowOp::Reserve(id),
        2 => EscrowOp::Accept(id, flag),
        3 => EscrowOp::Expire(id),
        4 => EscrowOp::Release(id, flag),
        5 => EscrowOp::Send(transfer, node),
        6 => EscrowOp::Deliver(transfer),
        7 => EscrowOp::Partition(flag),
        8 => EscrowOp::Online(node, flag),
        _ => EscrowOp::Tick,
    }
}

#[allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "bounded test inputs and fixture diagnostics"
)]
fn escrow(trace: &[EscrowOp]) -> Check {
    let mut state = Escrow {
        commitments: [Commitment::Missing; 6],
        transfers: [Transfer::Missing; 2],
        rights: [2, 2],
        used: [0, 0],
        online: [true, true],
        partitioned: false,
        now: 0,
    };
    for &op in trace {
        let before = state.commitments;
        let transfers = state.transfers;
        state.step(op);
        let inflight = state
            .transfers
            .iter()
            .filter(|t| matches!(t, Transfer::InFlight(_)))
            .count();
        let rights = state.rights.iter().sum::<u32>();
        let used = state.used.iter().sum::<u32>();
        require(
            "global escrow cap",
            &(used <= 4 && rights + used + u32::try_from(inflight).expect("two transfers") == 4),
            &true,
        )?;
        for node in 0..2 {
            let held = state
                .commitments
                .iter()
                .skip(node)
                .step_by(2)
                .filter(|c| c.holds())
                .count();
            require(
                "every used right backs a durable commitment",
                &state.used[node],
                &u32::try_from(held).expect("six commitments"),
            )?;
        }
        for (old, new) in before.into_iter().zip(state.commitments) {
            let legal = match old {
                Commitment::Missing => matches!(new, Commitment::Missing | Commitment::Reserved(_)),
                Commitment::Reserved(_) => {
                    new == old
                        || matches!(
                            new,
                            Commitment::Accepted | Commitment::Expired | Commitment::Released
                        )
                }
                Commitment::Accepted => matches!(new, Commitment::Accepted | Commitment::Released),
                Commitment::Expired | Commitment::Released => new == old,
            };
            require("no forgotten or recreated commitment", &legal, &true)?;
        }
        for (old, new) in transfers.into_iter().zip(state.transfers) {
            require(
                "credit tombstone is durable",
                &(old != Transfer::Credited || new == old),
                &true,
            )?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Active,
    Fenced,
    SnapshotCopied,
    HandedOff,
}

#[derive(Clone, Copy, Debug)]
enum HandoffOp {
    Write {
        node: usize,
        generation: u32,
        key: u32,
        value: u32,
    },
    Online(usize, bool),
    Fence,
    Copy,
    Publish,
}

#[derive(Debug, PartialEq, Eq)]
enum WriteResult {
    Offline,
    Redirect,
    Replay,
    Conflict,
    Committed,
}

struct Handoff {
    phase: Phase,
    generation: u32,
    online: [bool; 2],
    logs: [BTreeMap<u32, u32>; 2],
}

impl Handoff {
    #[allow(clippy::indexing_slicing, reason = "two simulated Cells")]
    fn write(&mut self, node: usize, generation: u32, key: u32, value: u32) -> WriteResult {
        if !self.online[node] {
            return WriteResult::Offline;
        }
        if generation != self.generation
            || !matches!(
                (self.phase, node),
                (Phase::Active, 0) | (Phase::HandedOff, 1)
            )
        {
            return WriteResult::Redirect;
        }
        match self.logs[node].entry(key) {
            std::collections::btree_map::Entry::Occupied(prior) if *prior.get() == value => {
                WriteResult::Replay
            }
            std::collections::btree_map::Entry::Occupied(_) => WriteResult::Conflict,
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(value);
                WriteResult::Committed
            }
        }
    }
}

#[allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "bounded test inputs and fixture diagnostics"
)]
fn handoff(trace: &[HandoffOp]) -> Check {
    let mut state = Handoff {
        phase: Phase::Active,
        generation: 1,
        online: [true; 2],
        logs: std::array::from_fn(|_| BTreeMap::new()),
    };
    let mut oracle = BTreeMap::new();
    let mut frozen = None;
    for op in trace {
        match *op {
            HandoffOp::Write {
                node,
                generation,
                key,
                value,
            } => {
                let writer = match state.phase {
                    Phase::Active => Some((0, 1)),
                    Phase::HandedOff => Some((1, 2)),
                    Phase::Fenced | Phase::SnapshotCopied => None,
                };
                let expected = if !state.online[node] {
                    WriteResult::Offline
                } else if writer != Some((node, generation)) {
                    WriteResult::Redirect
                } else if let Some(first) = oracle.get(&key) {
                    if *first == value {
                        WriteResult::Replay
                    } else {
                        WriteResult::Conflict
                    }
                } else {
                    oracle.insert(key, value);
                    WriteResult::Committed
                };
                require(
                    "one generation owns the write and retry",
                    &state.write(node, generation, key, value),
                    &expected,
                )?;
            }
            HandoffOp::Online(node, up) => state.online[node] = up,
            HandoffOp::Fence if state.phase == Phase::Active && state.online[0] => {
                state.phase = Phase::Fenced;
                frozen = Some(state.logs[0].clone());
            }
            HandoffOp::Copy if state.phase == Phase::Fenced && state.online == [true; 2] => {
                state.logs[1] = state.logs[0].clone();
                state.phase = Phase::SnapshotCopied;
            }
            HandoffOp::Publish if state.phase == Phase::SnapshotCopied && state.online[1] => {
                state.generation += 1;
                state.phase = Phase::HandedOff;
            }
            HandoffOp::Fence | HandoffOp::Copy | HandoffOp::Publish => {}
        }
        let owner = usize::from(state.phase == Phase::HandedOff);
        require(
            "no lost committed writes or retry receipts",
            &state.logs[owner],
            &oracle,
        )?;
        if let Some(snapshot) = &frozen {
            require(
                "parent log stays fenced after restart",
                &state.logs[0],
                snapshot,
            )?;
        }
        if state.phase == Phase::SnapshotCopied {
            require(
                "snapshot includes every acknowledged write",
                &state.logs[1],
                &oracle,
            )?;
        }
    }
    Ok(())
}

#[allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    reason = "bounded test inputs and fixture diagnostics"
)]
fn handoff_op(rng: &mut DstHarness) -> HandoffOp {
    let node = usize::try_from(rng.choose(2)).expect("Cell index");
    match rng.choose(8) {
        0 => HandoffOp::Fence,
        1 => HandoffOp::Copy,
        2 => HandoffOp::Publish,
        3 => HandoffOp::Online(node, rng.choose(2) == 0),
        _ => HandoffOp::Write {
            node,
            generation: rng.choose(2) + 1,
            key: rng.choose(5),
            value: rng.choose(3),
        },
    }
}

#[test]
fn two_cell_protocols_survive_partition_and_handoff_interleavings() {
    assert_trace(
        0,
        &[
            EscrowOp::Partition(true),
            EscrowOp::Reserve(0),
            EscrowOp::Reserve(2),
            EscrowOp::Reserve(4),
            EscrowOp::Reserve(1),
            EscrowOp::Reserve(0),
            EscrowOp::Send(0, 1),
            EscrowOp::Deliver(0),
            EscrowOp::Online(1, false),
            EscrowOp::Partition(false),
            EscrowOp::Deliver(0),
            EscrowOp::Online(1, true),
            EscrowOp::Deliver(0),
            EscrowOp::Deliver(0),
            EscrowOp::Reserve(4),
            EscrowOp::Accept(4, true),
            EscrowOp::Tick,
            EscrowOp::Tick,
            EscrowOp::Expire(0),
            EscrowOp::Accept(0, false),
            EscrowOp::Release(4, true),
            EscrowOp::Release(4, true),
        ],
        escrow,
    );
    let initial = HandoffOp::Write {
        node: 0,
        generation: 1,
        key: 0,
        value: 7,
    };
    let new_owner = HandoffOp::Write {
        node: 1,
        generation: 2,
        key: 0,
        value: 7,
    };
    assert_trace(
        0,
        &[
            initial,
            HandoffOp::Online(0, false),
            HandoffOp::Fence,
            HandoffOp::Online(0, true),
            HandoffOp::Fence,
            HandoffOp::Online(0, false),
            HandoffOp::Copy,
            HandoffOp::Online(0, true),
            initial,
            HandoffOp::Copy,
            HandoffOp::Online(1, false),
            HandoffOp::Publish,
            HandoffOp::Online(1, true),
            HandoffOp::Publish,
            initial,
            new_owner,
            HandoffOp::Online(1, false),
            HandoffOp::Online(1, true),
            new_owner,
        ],
        handoff,
    );
    for seed in 0..1024 {
        assert_trace(seed, &DstHarness(seed).trace(64, escrow_op), escrow);
        assert_trace(seed, &DstHarness(seed).trace(64, handoff_op), handoff);
    }
}
