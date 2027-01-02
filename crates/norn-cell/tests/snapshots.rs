use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use norn_cell::engine::{NativeEngine, SqlEngine as _, SqlValue};
use norn_cell::store::snapshots::SnapshotSource;
use norn_cell::store::{JournalMode, StoreOptions};
use norn_cell::{CellError, CommitBatch, HostStore, MAIN_WORLD, Model};
use norn_ir::RuntimeValue;
use serde_json::json;

use crate::governed::GovernedCommit as _;
use crate::hegel_support::{TestCase, cases, draw};

const NOTE: &str = "desk.Note";
const READERS: usize = 3;
const LONG: Duration = Duration::from_secs(600);
const KEPT_LOG_BYTES: u64 = 8_388_608;

fn open(path: &Path) -> HostStore {
    let model: Model = crate::common::model_of(&[serde_json::from_value(
        json!({"name": NOTE, "properties": [{"id": "body", "type": {"kind": "text"}}]}),
    )
    .unwrap()]);
    let options = StoreOptions {
        journal_mode: JournalMode::Wal,
        ..StoreOptions::default()
    };
    HostStore::open(path, model, options).unwrap()
}

fn add(store: &mut HostStore, number: usize, body: &str) {
    store
        .commit(&CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: "s".to_owned(),
            writes: vec![crate::builders::put_row(
                NOTE,
                format!("n{number}"),
                BTreeMap::from([("body".to_owned(), RuntimeValue::from(body))]),
            )],
            ..CommitBatch::default()
        })
        .unwrap();
}

fn stored(store: &HostStore, most: usize) -> Result<usize, CellError> {
    let mut found = 0;
    for number in 0..most {
        if store
            .read()
            .object(MAIN_WORLD, NOTE, &format!("n{number}"))?
            .is_some()
        {
            assert_eq!(found, number, "a record is missing in the middle");
            found = number.saturating_add(1);
        }
    }
    Ok(found)
}

fn reader(source: &SnapshotSource) -> HostStore {
    source.connect::<NativeEngine>().unwrap()
}

#[hegel::test(cases(48))]
fn a_snapshot_keeps_its_state_and_its_version_names_it(tc: TestCase) {
    let alone = draw(&tc, 0_u8..2) == 0;
    let steps: Vec<(u8, usize)> = (0..draw(&tc, 4_usize..40))
        .map(|_| draw(&tc, (0_u8..5, 0_usize..READERS)))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cell.db");
    let mut ours = open(&path);
    let mut other = open(&path);
    let source = ours.snapshots().unwrap();
    let mut readers: Vec<_> = (0..READERS).map(|_| (reader(&source), None)).collect();
    let mut committed = 0;
    let mut named: std::collections::HashMap<(u64, u64), usize> = std::collections::HashMap::new();
    for (step, at) in steps {
        let (store, held) = &mut readers[at];
        match step {
            0 => {
                add(&mut ours, committed, "ours");
                committed = committed.saturating_add(1);
            }
            1 if !alone => {
                add(&mut other, committed, "other");
                committed = committed.saturating_add(1);
            }
            2 => {
                source.begin(store, LONG).unwrap();
                *held = Some(committed);
            }
            3 => {
                assert!(store.end_snapshot());
                *held = None;
            }
            _ => {}
        }
        for (store, held) in &readers {
            let Some(held) = held else { continue };
            assert_eq!(stored(store, committed).unwrap(), *held);
            if alone {
                let version = store.read().database_revision().unwrap().unwrap();
                let state = *named.entry(version).or_insert(*held);
                assert_eq!(state, *held, "one version names two states");
                for ((changes, opened), state) in &named {
                    assert_eq!(*opened, version.1, "nobody else wrote");
                    assert!(
                        *changes <= version.0 || *state >= *held,
                        "a newer version names an older state"
                    );
                }
            }
        }
    }
}

#[hegel::test(cases(32))]
fn a_read_past_its_time_is_refused_and_never_partial(tc: TestCase) {
    let (records, micros) = draw(&tc, (1_usize..60, 0_u64..4_000));
    let dir = tempfile::tempdir().unwrap();
    let mut ours = open(&dir.path().join("cell.db"));
    for number in 0..records {
        add(&mut ours, number, "ours");
    }
    let source = ours.snapshots().unwrap();
    let mut store = reader(&source);
    match source.begin(&mut store, Duration::from_micros(micros)) {
        Err(error) => assert!(
            matches!(error, CellError::ComputeRefused("object.read_expired")),
            "{error:?}"
        ),
        Ok(_) => match stored(&store, records) {
            Ok(found) => assert_eq!(found, records),
            Err(error) => assert!(store.snapshot_expired(), "{error:?}"),
        },
    }
    source.begin(&mut store, LONG).unwrap();
    assert_eq!(stored(&store, records).unwrap(), records);
}

#[hegel::test(cases(3))]
fn the_log_shrinks_after_a_long_read_ends(tc: TestCase) {
    let extra = draw(&tc, 1_usize..4);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cell.db");
    let mut ours = open(&path);
    let source = ours.snapshots().unwrap();
    let mut store = reader(&source);
    add(&mut ours, 0, "ours");
    source.begin(&mut store, LONG).unwrap();
    let body = "x".repeat(60_000);
    let log = || {
        std::fs::metadata(dir.path().join("cell.db-wal"))
            .unwrap()
            .len()
    };
    let mut committed = 1;
    while log() <= KEPT_LOG_BYTES.saturating_mul(2) {
        add(&mut ours, committed, &body);
        committed = committed.saturating_add(1);
    }
    assert_eq!(stored(&store, committed).unwrap(), 1);
    assert!(store.end_snapshot());
    for _ in 0..=extra {
        add(&mut ours, committed, &body);
        committed = committed.saturating_add(1);
    }
    assert!(log() <= KEPT_LOG_BYTES, "{} bytes stay in the log", log());
    source.begin(&mut store, LONG).unwrap();
    assert_eq!(stored(&store, committed).unwrap(), committed);
}

#[hegel::test(cases(24))]
fn every_statement_that_writes_gives_the_store_a_new_version(tc: TestCase) {
    let steps: Vec<u8> = (0..draw(&tc, 1_usize..12))
        .map(|_| draw(&tc, 0_u8..6))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let ours = open(&dir.path().join("cell.db"));
    ours.conn.execute_batch("CREATE TABLE mark (n)").unwrap();
    let source = ours.snapshots().unwrap();
    let mut store = reader(&source);
    let mut named = std::collections::HashMap::new();
    let mut written = 0_i64;
    for step in std::iter::once(5).chain(steps) {
        let insert = "INSERT INTO mark VALUES (1) RETURNING n";
        let counted = match step {
            0 => ours.conn.query(insert, &[]).unwrap().len(),
            1 => ours.conn.query_ref(insert, &[]).unwrap().len(),
            2 => {
                ours.conn
                    .execute("INSERT INTO mark VALUES (1)", &[])
                    .unwrap();
                1
            }
            3 => {
                let refused = ours.conn.query(
                    "INSERT INTO mark VALUES (1), (abs(-9223372036854775808)) RETURNING n",
                    &[],
                );
                assert!(refused.is_err());
                0
            }
            _ => 0,
        };
        written = written.saturating_add(i64::try_from(counted).unwrap());
        source.begin(&mut store, LONG).unwrap();
        let version = store.read().database_revision().unwrap().unwrap();
        let found = store.conn.query("SELECT count(*) FROM mark", &[]).unwrap();
        assert_eq!(found, [[SqlValue::Integer(written)]]);
        assert_eq!(*named.entry(version).or_insert(written), written);
        assert!(store.end_snapshot());
    }
}
