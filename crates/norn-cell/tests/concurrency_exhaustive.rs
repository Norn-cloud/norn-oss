//! Exhaustive orderings of two read-version/commit actors and placements of a
//! pinned SQLite read around a concurrent commit. The scheduler gates only
//! operation boundaries. SQLite still executes the real transactions.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Barrier, Mutex, mpsc};
use std::time::Duration;

use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::{CellError, CellStore, JournalMode, MAIN_WORLD, Model, SqliteCell, StoreOptions};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::{
    CellCommit, CellHost as _, Command, CommitError, FactKey, FactMutation, FactVersion, FactWrite,
};
use serde_json::json;

const ITEM: &str = "schedule.Item";
const WAIT: Duration = Duration::from_secs(5);
type Cell = SqliteCell<RuntimeValue, String, String>;

#[allow(clippy::expect_used, reason = "bounded schedule fixtures")]
fn model() -> Model {
    let definition: ObjectTypeDef = serde_json::from_value(json!({
        "name": ITEM, "properties": [{"id": "value", "type": {"kind": "integer"}}]
    }))
    .expect("fixture definition");
    Model::from_definitions(&[definition], &[]).expect("fixture model")
}

#[allow(clippy::expect_used, reason = "bounded schedule fixtures")]
fn file_cell(path: &Path) -> Cell {
    let options = StoreOptions {
        journal_mode: JournalMode::Wal,
        ..StoreOptions::default()
    };
    let engine = NativeEngine::open_unsynced(path, options).expect("open WAL");
    host(CellStore::from_engine(engine, model()).expect("store"))
}

#[allow(clippy::expect_used, reason = "bounded schedule fixtures")]
fn host(store: CellStore) -> Cell {
    SqliteCell::new(store, "schedule/test", |command: &Command<String>| {
        command.payload.clone()
    })
    .expect("cell host")
}

fn turn(expected: u64, number: i64) -> CellCommit<RuntimeValue, String, String> {
    CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(ITEM, "shared"),
            expected: FactVersion(expected),
            mutation: FactMutation::Put {
                values: BTreeMap::from([("value".to_owned(), RuntimeValue::from(number))]),
            },
        }],
        events: vec![RuntimeValue::from("fixture.write")],
        ..CellCommit::empty()
    }
}

#[allow(clippy::expect_used, reason = "bounded schedule fixtures")]
fn version(cell: &Cell) -> u64 {
    cell.store()
        .read()
        .version(MAIN_WORLD, ITEM, "shared")
        .expect("read version")
}

/// All six schedules preserving each actor's read-before-CAS.
#[test]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "bounded schedule fixtures"
)]
fn every_two_actor_cas_schedule_matches_serial_oracle() {
    for left in 0..4 {
        for right in (left + 1)..4 {
            let order = std::array::from_fn::<_, 4, _>(|i| usize::from(i != left && i != right));
            let cell = Arc::new(Mutex::new(host(
                CellStore::open_in_memory(model()).expect("store"),
            )));
            let ready = Barrier::new(3);
            std::thread::scope(|scope| {
                let (done, completed) = mpsc::channel();
                let gates: Vec<_> = (0..2)
                    .map(|who| {
                        let (send, receive) = mpsc::channel();
                        let cell = Arc::clone(&cell);
                        let done = done.clone();
                        let ready = &ready;
                        scope.spawn(move || {
                            ready.wait();
                            receive.recv_timeout(WAIT).expect("schedule read");
                            let expected = version(&cell.lock().expect("reader"));
                            done.send((who, None)).expect("read completed");
                            receive.recv_timeout(WAIT).expect("schedule commit");
                            let mut cell = cell.lock().expect("writer");
                            let result =
                                cell.commit(turn(expected, i64::try_from(who).expect("actor")));
                            let accepted = match result {
                                Ok(_) => true,
                                Err(CommitError::Conflict { .. }) => false,
                                unexpected => panic!("unexpected CAS outcome: {unexpected:?}"),
                            };
                            done.send((who, Some(accepted))).expect("commit completed");
                        });
                        send
                    })
                    .collect();
                ready.wait();
                let mut expected = [None; 2];
                let mut tip = 0_u64;
                for who in order {
                    gates[who].send(()).expect("advance actor");
                    let (actual_actor, result) =
                        completed.recv_timeout(WAIT).expect("actor made progress");
                    assert_eq!(actual_actor, who);
                    if let Some(read_at) = expected[who] {
                        let accepted = read_at == tip;
                        assert_eq!(result, Some(accepted), "schedule {order:?}");
                        tip += u64::from(accepted);
                    } else {
                        assert_eq!(result, None);
                        expected[who] = Some(tip);
                    }
                    assert_eq!(version(&cell.lock().expect("after step")), tip);
                }
            });
        }
    }
}

type CountRows = (Vec<Vec<SqlValue>>, Vec<Vec<SqlValue>>);

fn counts(engine: &NativeEngine) -> Result<CountRows, CellError> {
    Ok((
        engine.query("SELECT COUNT(*) FROM _norn_receipt", &[])?,
        engine.query("SELECT COUNT(*) FROM _norn_ledger", &[])?,
    ))
}

/// Place the writer before, during, and after the pinned read.
#[test]
#[allow(clippy::expect_used, reason = "bounded schedule fixtures")]
fn wal_read_snapshot_covers_all_commit_placements() {
    for placement in 0..3 {
        let dir = tempfile::tempdir().expect("fixture directory");
        let path = dir.path().join("cell.sqlite");
        let mut cell = file_cell(&path);
        cell.commit(turn(0, 1)).expect("seed commit");
        let engine = NativeEngine::open_read_only(&path).expect("independent reader");
        let old = counts(&engine).expect("initial committed snapshot");
        let (start, go) = mpsc::channel();
        let (done, committed) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                go.recv_timeout(WAIT).expect("schedule WAL writer");
                cell.commit(turn(1, 2))
                    .expect("commit across read transaction");
                done.send(()).expect("acknowledge writer");
            });
            let advance_writer = || {
                start.send(()).expect("release WAL writer");
                committed
                    .recv_timeout(WAIT)
                    .expect("WAL writer did not deadlock");
            };
            if placement == 0 {
                advance_writer();
            }
            engine
                .read_snapshot(|| {
                    let first = counts(&engine)?;
                    if placement == 1 {
                        advance_writer();
                    }
                    assert_eq!(counts(&engine)?, first, "torn receipt and ledger read");
                    assert_eq!(first == old, placement != 0);
                    Ok(())
                })
                .expect("read snapshot");
            if placement == 2 {
                advance_writer();
            }
        });
        let new = counts(&engine).expect("new autocommit snapshot");
        assert_ne!(new.0, old.0, "receipt arrived");
        assert_ne!(new.1, old.1, "ledger event arrived");
    }
}
