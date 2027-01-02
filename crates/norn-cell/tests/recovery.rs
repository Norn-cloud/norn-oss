#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects,
    missing_docs,
    reason = "integration-test crate"
)]

use super::common::{self, delegate_sql_engine};
use crate::commit_log::kept_entries::{self, Kept};
use crate::hegel_support::{TestCase, assert_hegel, cases, draw};

use norn_cell::test_door::TestCommit as _;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::transparency::Checkpoint;
use norn_cell::{
    CellError, CheckedHistories, CheckedHistory, CheckpointKey, CommitBatch, CommitOutcome,
    CommitPoint, EffectRow, HostStore, JournalMode, LedgerHead, MAIN_WORLD, Model, OutboxCommand,
    StoreOptions, TimerEntry,
};
use norn_ir::{FactChange, RuntimeValue as Value};
use norn_projections::{PropertyColumn, ValueEncoding};
use serde_json::json;

fn rv(v: serde_json::Value) -> Value {
    Value::from_json(v).expect("rv")
}
fn model() -> Model {
    common::corpus_model()
}
fn employee(cols: &[PropertyColumn], key: &str, n: u64) -> FactChange {
    let values: BTreeMap<String, Value> = cols
        .iter()
        .map(|c| {
            let v = match c.encoding {
                ValueEncoding::Integer => rv(json!(n)),
                ValueEncoding::Decimal => rv(json!("1.00")),
                ValueEncoding::Boolean => rv(json!(false)),
                ValueEncoding::Json => rv(json!({})),
                ValueEncoding::Text => rv(json!(format!("{}-{n}", c.property.as_str()))),
            };
            (c.property.as_str().to_owned(), v)
        })
        .collect();
    serde_json::from_value(
        json!({"op":"create","objectType":"hr.Employee","key":key,"values":values}),
    )
    .expect("fact")
}

fn batch(round: u64, size: u64) -> CommitBatch {
    let cols = model()
        .schema()
        .object_table("hr.Employee")
        .expect("tbl")
        .columns
        .clone();
    let start = round * 1_000;
    CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: "org_demo/dev".to_owned(),
        logical_time: 10_000 + round,
        idempotency_key: Some(format!("turn-{round}")),
        events: (start..start + size)
            .map(|n| rv(json!({"type":"employee.hired","n":n})))
            .collect(),
        facts: (start..start + size)
            .map(|n| employee(&cols, &format!("E{n}"), n))
            .collect(),
        effects: vec![
            EffectRow::Enqueue {
                command: OutboxCommand {
                    enqueue_position: None,
                    command_id: format!("notify-{round}"),
                    generation: 0,
                    idempotency_key: format!("notify-{round}"),
                    deadline: Some(20_000 + round),
                    command: rv(json!({"kind":"notify","round":round})),
                },
            },
            EffectRow::Schedule {
                timer: TimerEntry {
                    timer_id: format!("review-{round}"),
                    due: 50_000 + round,
                    timer: rv(json!({"kind":"review","round":round})),
                },
            },
        ],
        ..CommitBatch::default()
    }
}

fn edit_rows(engine: &NativeEngine, sql: &str) {
    assert_eq!(engine.conn.execute(sql, []).expect("edit"), 1, "{sql}");
}

#[expect(clippy::unwrap_in_result, reason = "fixture setup")]
fn reopen_after(
    edit: impl FnOnce(&NativeEngine),
    first: u64,
    second: u64,
    saved: StoreOptions,
) -> Result<HostStore, CellError> {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut store = HostStore::open(&path, model(), saved).expect("open");
    store.commit(&batch(1, first)).expect("c1");
    store.commit(&batch(2, second)).expect("c2");
    drop(store);
    let raw = NativeEngine::open(&path, StoreOptions::default()).expect("raw");
    let covers_history: bool = raw
        .conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM _norn_meta WHERE key = 'open:checkpoint' AND json_extract(value, '$.payload.headCommitSeq') = 2)",
            [],
            |row| row.get(0),
        )
        .expect("saved checkpoint");
    assert_eq!(covers_history, saved.checkpoint_key.is_some());
    edit(&raw);
    drop(raw);
    HostStore::open(&path, model(), StoreOptions::default())
}

#[hegel::test(cases(8))]
fn out_of_band_ledger_and_receipt_edits_are_refused_on_reopen(tc: TestCase) {
    let (first, second, forged, event) = draw(&tc, (1u64..10, 1u64..10, 3u32..100_000, 0u64..20));
    for checkpoint_key in [None, Some(CheckpointKey::from_bytes([7_u8; 32]))] {
        let saved = StoreOptions {
            checkpoint_key,
            ..StoreOptions::default()
        };
        check_history_edits(first, second, forged, event, saved);
    }
}

#[test]
fn either_commit_rejects_a_forged_event_at_both_validation_layers() {
    for event in [0, 1] {
        check_history_edits(1, 1, 3, event, StoreOptions::default());
    }
}

fn check_history_edits(first: u64, second: u64, forged: u32, event: u64, saved: StoreOptions) {
    let refused = |edit: &dyn Fn(&NativeEngine)| match reopen_after(edit, first, second, saved) {
        Err(CellError::LedgerCorrupt { seq, reason }) => (seq, reason),
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("an edited store opened"),
    };
    let tamper = |sql: &str| refused(&|engine| edit_rows(engine, sql));
    let told = |seq: u64, reason: &str| (seq, reason.to_owned());
    let delete = "DELETE FROM _norn_commit_log WHERE commit_seq = 2";
    assert_eq!(
        tamper(delete),
        told(first + 1, "ledger events without a receipt")
    );
    let without_rows = |engine: &NativeEngine| {
        edit_rows(engine, delete);
        let rows = "DELETE FROM _norn_ledger WHERE commit_seq = 2";
        let gone = engine.conn.execute(rows, []).expect("edit");
        assert_eq!(u64::try_from(gone).expect("rows"), second);
    };
    assert_eq!(
        refused(&without_rows),
        told(1, "the commit after this one is missing")
    );
    let target = 1 + event % (first + second);
    let commit = if target <= first { 1 } else { 2 };
    let wrong = 3 - commit;
    for (chained, reason) in [
        (false, "receipt head does not match the ledger"),
        (true, "export journal record does not verify"),
    ] {
        let replace = |engine: &NativeEngine| {
            let change = |kept: &mut Kept| {
                let found = kept.entries.iter_mut().find(|entry| entry.seq == target);
                found.expect("event").event = rv(json!({"type": "forged"}));
                if chained {
                    kept_entries::sealed(&mut kept.receipt, &mut kept.entries).expect("sealed");
                }
            };
            kept_entries::replace(engine, commit, change).expect("replace");
        };
        assert_eq!(refused(&replace), told(commit, reason));
    }
    for sql in [
        format!("UPDATE _norn_ledger SET commit_seq = {wrong} WHERE seq = {target}"),
        format!("UPDATE _norn_ledger SET fact_key = 'other' WHERE seq = {target}"),
        format!("UPDATE _norn_receipt_key SET idempotency_key = 'other' WHERE commit_seq = {wrong}"),
        format!("UPDATE _norn_receipt_key SET commit_seq = {commit} WHERE commit_seq = {wrong}"),
        format!("DELETE FROM _norn_receipt_key WHERE commit_seq = {wrong}"),
        "INSERT INTO _norn_receipt_key (world,idempotency_key,commit_seq) VALUES ('main','other',1)".to_owned(),
        "INSERT INTO _norn_receipt_quantity (commit_seq,first_event_seq) VALUES (1,1)".to_owned(),
        format!("UPDATE _norn_commit_log SET commit_seq = {forged} WHERE commit_seq = 2"),
        "INSERT INTO _norn_ledger (seq,commit_seq,world) VALUES (0,1,'main')".to_owned(),
        "UPDATE _norn_saved_row SET hash = x'ff' WHERE row = 1".to_owned(),
        "UPDATE _norn_saved_row SET hash = 'ff' WHERE row = 1".to_owned(),
    ] {
        let _told = tamper(&sql);
    }
}

#[test]
fn incremental_checkpoint_and_crash_point_recovery_hold() {
    assert_hegel(3, |tc| {
        let (p, m, l) = draw(&tc, (1u64..6, 1u64..6, 1u64..6));
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("cell.sqlite");
        let mut store = HostStore::open(&path, model(), StoreOptions::default()).expect("open");
        assert_eq!(store.verified_head().expect("h"), LedgerHead::genesis());
        store.commit(&batch(1, p)).expect("c1");
        let ck = store.read().verify_ledger().expect("ck");
        store.commit(&batch(2, m)).expect("c2");
        store.commit(&batch(3, l)).expect("c3");
        let full = store.read().verify_ledger().expect("full");
        assert_eq!(store.read().verify_ledger_from(&ck).expect("suf"), full);
        assert!(matches!(
            store.read().verify_ledger_from(&LedgerHead {
                hash: "0".repeat(64),
                ..ck
            }),
            Err(CellError::LedgerCorrupt { .. })
        ));
    });
    let id =
        norn_cell::cell_identity::CellId::try_from("00000000000000000000000000000001".to_owned())
            .expect("id");
    for journal_mode in [JournalMode::Delete, JournalMode::Wal] {
        let opts = StoreOptions {
            journal_mode,
            cache_pages: Some(10),
            ..StoreOptions::default()
        };
        let rdir = tempfile::tempdir().expect("rdir");
        let mut reference =
            HostStore::open_bound(&rdir.path().join("cell.sqlite"), model(), opts, &id)
                .expect("ref");
        reference.commit(&batch(1, 3)).expect("s1");
        let (pre, crashing) = (reference.read().dump().expect("pre"), batch(2, 20));
        let expected = reference.commit(&crashing).expect("ref c2");
        let (post, post_head) = (
            reference.read().dump().expect("post"),
            reference.read().verify_ledger().expect("head"),
        );
        for point in CommitPoint::ALL {
            let (d, cd) = (
                tempfile::tempdir().expect("d"),
                tempfile::tempdir().expect("cd"),
            );
            let (p, img) = (d.path().join("cell.sqlite"), cd.path().join("cell.sqlite"));
            let mut s = HostStore::open_bound(&p, model(), opts, &id).expect("open");
            s.commit(&batch(1, 3)).expect("s1");
            let out = s.commit_probed(&crashing, &mut |at| {
                if at == point {
                    common::crash_image(&p, &img);
                    return Err(CellError::InjectedCrash(at));
                }
                Ok(())
            });
            assert!(matches!(out, Err(CellError::InjectedCrash(at)) if at == point));
            let committed = point == CommitPoint::Committed;
            let state = if committed { &post } else { &pre };
            assert_eq!(&s.read().dump().expect("live"), state);
            drop(s);
            let mut rec = HostStore::open(&img, model(), opts).expect("reopen");
            assert_eq!(&rec.read().dump().expect("rec"), state);
            let retry = rec.commit(&crashing).expect("retry");
            assert_eq!(matches!(retry, CommitOutcome::Replayed(_)), committed);
            assert_eq!(retry.receipt(), expected.receipt());
            assert_eq!(rec.read().verify_ledger().expect("after"), post_head);
        }
    }
}

#[test]
fn checkpoint_resume_handles_empty_receipts_and_rejects_zero_first_event_seq() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let opts = StoreOptions {
        checkpoint_key: Some(CheckpointKey::from_bytes([7_u8; 32])),
        ..StoreOptions::default()
    };
    let read_checkpoint = || -> serde_json::Value {
        let raw = rusqlite::Connection::open(&path).expect("raw-cp");
        let text: String = raw
            .query_row(
                "SELECT value FROM _norn_meta WHERE key = 'open:checkpoint'",
                [],
                |row| row.get(0),
            )
            .expect("cp-row");
        serde_json::from_str(&text).expect("cp-json")
    };

    let mut store = HostStore::open(&path, model(), opts).expect("open");
    store.commit(&batch(1, 0)).expect("empty-genesis");
    let empty_genesis = store.read().verify_ledger().expect("full-1");
    assert_eq!(empty_genesis.commits, 1);
    assert_eq!(empty_genesis.seq, 0);
    drop(store);

    let cp1 = read_checkpoint();
    assert_eq!(cp1["payload"]["headCommitSeq"], json!(1));
    assert_eq!(cp1["payload"]["headLedgerSeq"], json!(0));

    let mut store = HostStore::open(&path, model(), opts).expect("reopen-empty-genesis");
    assert_eq!(store.verified_head().expect("resumed-1"), empty_genesis);
    assert_eq!(
        store
            .read()
            .verify_ledger_from(&empty_genesis)
            .expect("from-1"),
        empty_genesis
    );

    store.commit(&batch(2, 2)).expect("non-empty");
    store.commit(&batch(3, 0)).expect("empty-after");
    let after_empty = store.read().verify_ledger().expect("full-3");
    assert_eq!(after_empty.commits, 3);
    assert_eq!(after_empty.seq, 2);
    drop(store);

    let cp3 = read_checkpoint();
    assert_eq!(cp3["payload"]["headCommitSeq"], json!(3));
    assert_eq!(cp3["payload"]["headLedgerSeq"], json!(2));

    let store = HostStore::open(&path, model(), opts).expect("reopen-empty-after");
    assert_eq!(store.verified_head().expect("resumed-3"), after_empty);
    assert_eq!(
        store
            .read()
            .verify_ledger_from(&after_empty)
            .expect("from-3"),
        after_empty
    );

    let raw = NativeEngine::open(&path, StoreOptions::default()).expect("raw");
    let change = |kept: &mut Kept| {
        kept.receipt.body.first_event_seq = 0;
        kept.receipt.body.event_count = 1;
        kept_entries::sealed(&mut kept.receipt, &mut []).expect("sealed");
    };
    kept_entries::replace(&raw, 1, change).expect("tamper");
    drop(raw);

    assert!(matches!(
        store.read().verify_ledger_from(&empty_genesis),
        Err(CellError::LedgerCorrupt { seq: 0, reason })
            if reason == "the verified checkpoint no longer anchors the ledger"
    ));
}

type Answers = Vec<(String, Vec<([Option<i64>; 2], usize)>)>;

struct Waking {
    inner: NativeEngine,
    history: RefCell<Option<CheckedHistory>>,
    asked: Rc<Cell<usize>>,
    answers: Rc<RefCell<Answers>>,
    save_before: Rc<RefCell<Option<(usize, PathBuf)>>>,
}

fn measured(row: &[SqlValue]) -> ([Option<i64>; 2], usize) {
    let bytes = |value: &SqlValue| match value {
        SqlValue::Text(text) => text.len(),
        SqlValue::Blob(blob) => blob.len(),
        _ => 0,
    };
    let number = |at: usize| match row.get(at) {
        Some(SqlValue::Integer(number)) => Some(*number),
        _ => None,
    };
    ([number(0), number(1)], row.iter().map(bytes).sum())
}

impl SqlEngine for Waking {
    delegate_sql_engine!(inner => platform_table_globs, read_isolation, read_cache_revision, external_data_version, payload_limit, definition_writes, execute, execute_batch, transaction);
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.asked.set(self.asked.get() + 1);
        let due = self.save_before.borrow_mut().take_if(|(left, _path)| {
            let due = *left == 0;
            *left = left.saturating_sub(1);
            due
        });
        if let Some((_none_left, path)) = due {
            let _kept = saved(&path, 900..901, 2);
        }
        let rows = self.inner.query(sql, params)?;
        let sizes = rows.iter().map(|row| measured(row)).collect();
        self.answers.borrow_mut().push((sql.to_owned(), sizes));
        Ok(rows)
    }
    fn take_checked_history(&self) -> Option<CheckedHistory> {
        self.history.take()
    }
}

type Seen = (LedgerHead, BTreeMap<String, Vec<String>>, Checkpoint);

fn woken(path: &Path, history: Option<CheckedHistory>) -> Result<HostStore<Waking>, CellError> {
    woken_as(path, model(), history, &Rc::default())
}

pub(crate) fn opens_like_a_full_check(path: &Path, model: &Model, history: CheckedHistory) -> bool {
    let [woken, whole] = [Some(history), None].map(|history| {
        let store = woken_as(path, model.clone(), history, &Rc::default());
        store.map(drop).map_err(|error| error.to_string())
    });
    woken == whole
}

fn woken_as(
    path: &Path,
    model: Model,
    history: Option<CheckedHistory>,
    asked: &Rc<Cell<usize>>,
) -> Result<HostStore<Waking>, CellError> {
    let engine = Waking {
        inner: NativeEngine::open(path, StoreOptions::default())?,
        history: RefCell::new(history),
        asked: Rc::clone(asked),
        answers: Rc::default(),
        save_before: Rc::default(),
    };
    HostStore::from_engine(engine, model)
}

fn asked_at_opening(path: &Path, history: Option<CheckedHistory>) -> usize {
    let asked = Rc::default();
    drop(woken_as(path, model(), history, &asked).expect("open"));
    asked.get()
}

fn seen(path: &Path, history: Option<CheckedHistory>) -> Result<Seen, String> {
    let look = || -> Result<Seen, CellError> {
        let store = woken(path, history)?;
        Ok((
            store.verified_head()?,
            store.read().dump()?,
            store.transparency_checkpoint()?,
        ))
    };
    look().map_err(|error| error.to_string())
}

fn saved(path: &Path, rounds: std::ops::Range<u64>, size: u64) -> CheckedHistory {
    let mut store = HostStore::open(path, model(), StoreOptions::default()).expect("open");
    for round in rounds {
        store.commit(&batch(round, size)).expect("save");
    }
    store.checked_history().expect("history").expect("kept")
}

#[hegel::test(cases(24))]
fn a_kept_history_opens_like_a_full_check(tc: TestCase) {
    let (first, later, size) = draw(&tc, (1u64..5, 0u64..4, 0u64..4));
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let kept = saved(&path, 1..first + 1, size);
    let last = saved(&path, first + 1..first + later + 1, size);
    let full = seen(&path, None);
    assert!(full.is_ok(), "{full:?}");
    for history in [&kept, &last] {
        assert_eq!(seen(&path, Some(history.clone())), full);
        let store = woken(&path, Some(history.clone())).expect("woken");
        assert_eq!(
            store.checked_history().expect("history").as_ref(),
            Some(&last)
        );
    }
    let store = HostStore::open(&path, model(), StoreOptions::default()).expect("open");
    let head = store.verified_head().expect("head");
    let fork = store.fork("trial", &head).expect("fork");
    assert_eq!(fork.checked_history().expect("history"), None);
}

fn told(round: u64, size: u64) -> CommitBatch {
    let mut batch = batch(round, size);
    batch.events = batch
        .facts
        .iter()
        .map(|fact| {
            let fact = serde_json::to_value(fact).expect("fact");
            rv(json!({
                "op": "created",
                "key": {"objectType": fact["objectType"], "key": fact["key"]},
                "values": fact["values"],
            }))
        })
        .collect();
    batch
}

#[hegel::test(cases(24))]
fn a_kept_history_is_used_when_nothing_was_saved_since(tc: TestCase) {
    let (first, later, size) = draw(&tc, (1u64..5, 0u64..2, 2u64..4));
    let at = draw(&tc, 0u64..8);
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut store = HostStore::open(&path, model(), StoreOptions::default()).expect("open");
    for round in 1..=first {
        store.commit(&told(round, size)).expect("save");
    }
    let kept = store.checked_history().expect("history").expect("kept");
    for round in first + 1..=first + later {
        store.commit(&told(round, size)).expect("save");
    }
    drop(store);
    let at = 1 + at.min(first + later - 1);
    let last_event = at * size;
    let edits = [
        format!("UPDATE _norn_commit_log SET head = zeroblob(173) WHERE commit_seq = {at}"),
        format!("UPDATE _norn_commit_log SET hashes = x'00' WHERE commit_seq = {at}"),
        format!("UPDATE _norn_commit_log SET body = 'other' WHERE commit_seq = {at}"),
        format!("UPDATE _norn_ledger SET world = 'other' WHERE seq = {last_event}"),
        format!("DELETE FROM _norn_receipt_key WHERE commit_seq = {at}"),
        format!(
            "DELETE FROM _norn_saved_row WHERE commit_seq = {at} AND subject = (SELECT subject FROM _norn_version WHERE id = 'E{}')",
            at * 1_000
        ),
        format!(
            "DELETE FROM _norn_saved_row WHERE commit_seq = {at} AND subject = (SELECT subject FROM _norn_version WHERE id = 'E{}')",
            at * 1_000 + size - 1
        ),
        format!(
            "INSERT INTO _norn_commit_log (commit_seq, head, hashes, body) VALUES ({}, x'00', x'00', 'other')",
            first + later + 1
        ),
        format!(
            "DELETE FROM _norn_ledger WHERE seq = {}",
            last_event - size + 1
        ),
    ];
    assert_eq!(seen(&path, Some(kept.clone())), seen(&path, None));
    for (kind, edit) in edits.iter().enumerate() {
        let edited = dir.path().join(format!("edited-{kind}.sqlite"));
        std::fs::copy(&path, &edited).expect("copy");
        let raw = rusqlite::Connection::open(&edited).expect("raw");
        assert_eq!(raw.execute(edit, []).expect("edit"), 1);
        drop(raw);
        let full = seen(&edited, None);
        assert!(full.is_err(), "{at} {kind}");
        let resumed = woken(&edited, Some(kept.clone())).map(|_store| ());
        let read_with_the_last = kind == 7 || (kind == 0 && at + 1 == first);
        if later == 0 && at < first && !read_with_the_last {
            assert!(resumed.is_ok(), "{at} {kind} {resumed:?}");
        } else {
            let refused = resumed.map_err(|error| error.to_string());
            assert_eq!(refused, full.map(|_seen| ()), "{at} {kind}");
        }
    }
}

#[hegel::test(cases(4))]
fn a_history_with_later_saves_is_put_aside_at_once(tc: TestCase) {
    let (first, later) = draw(&tc, (1u64..5, 60u64..70));
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let kept = saved(&path, 1..first + 1, 1);
    let _later = saved(&path, first + 1..first + later + 1, 1);
    let whole = asked_at_opening(&path, None);
    let tried = asked_at_opening(&path, Some(kept));
    assert!(
        (whole..=whole + 4).contains(&tried),
        "{first} {later}: {whole} {tried}"
    );
}

#[hegel::test(cases(16))]
fn saves_of_another_writer_are_not_remembered_as_checked(tc: TestCase) {
    let (first, others, own) = draw(&tc, (1u64..4, 1u64..3, 0u64..4));
    let damaged = draw(&tc, 0u8..2) == 1;
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let signed = StoreOptions {
        checkpoint_key: Some(CheckpointKey::from_bytes([7_u8; 32])),
        ..StoreOptions::default()
    };
    let mut store = HostStore::open(&path, model(), signed).expect("open");
    for round in 1..=first {
        store.commit(&batch(round, 1)).expect("save");
    }
    assert!(store.checked_history().expect("history").is_some());
    let _others = saved(&path, 100..100 + others, 1);
    if damaged {
        let raw = rusqlite::Connection::open(&path).expect("raw");
        let edit = "UPDATE _norn_clock SET peaks = zeroblob(length(peaks))";
        assert_eq!(raw.execute(edit, []).expect("edit"), 1);
    }
    for round in 200..200 + own {
        store.commit(&batch(round, 1)).expect("own save");
        let size = store.transparency_checkpoint().expect("root").num_leaves();
        assert_eq!(size, first + others + round - 199);
    }
    assert_eq!(store.checked_history().expect("history"), None);
    let key = "open:checkpoint";
    let signed_before = crate::store::meta_get(&store.conn, key).expect("signed");
    let head = store.verified_head().expect("head");
    let mut fork = store.fork("trial", &head).expect("fork");
    fork.commit(&batch(300, 1)).expect("a save in the fork");
    let signed_after = crate::store::meta_get(&fork.conn, key).expect("signed");
    assert_eq!(signed_after, signed_before);
    drop((fork, store));
    let raw = rusqlite::Connection::open(&path).expect("raw");
    let sql = "SELECT json_extract(value, '$.payload.headCommitSeq') FROM _norn_meta WHERE key = 'open:checkpoint'";
    let covered: i64 = raw.query_row(sql, [], |row| row.get(0)).expect("signed");
    assert_eq!(
        u64::try_from(covered),
        Ok(first),
        "a history nobody checked was signed"
    );
    drop(raw);
    let store = HostStore::open(&path, model(), signed).expect("reopen");
    let told = store.transparency_checkpoint().expect("root");
    let proven = crate::transparency::from_receipts(&store.conn).expect("receipts");
    assert_eq!(told.as_bytes(), proven.root_digest());
}

#[hegel::test(cases(12))]
fn a_missing_commit_is_not_closed_up(tc: TestCase) {
    let (first, others) = draw(&tc, (1u64..4, 1u64..4));
    let gone = draw(&tc, 1..first + others);
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut store = HostStore::open(&path, model(), StoreOptions::default()).expect("open");
    for round in 1..=first {
        store.commit(&batch(round, 1)).expect("save");
    }
    let _others = saved(&path, 100..100 + others, 1);
    let raw = rusqlite::Connection::open(&path).expect("raw");
    let edit = format!("DELETE FROM _norn_commit_log WHERE commit_seq = {gone}");
    assert_eq!(raw.execute(&edit, []).expect("edit"), 1);
    let refused = |told: Option<CellError>| {
        assert!(
            matches!(told, Some(CellError::LedgerCorrupt { seq, .. }) if seq == gone + 1),
            "{told:?}"
        );
    };
    refused(store.transparency_checkpoint().err());
    refused(store.transparency_inclusion(0).err());
    refused(store.commit(&batch(200, 1)).err());
}

fn copied(from: &rusqlite::Connection, to: &mut rusqlite::Connection) {
    let copy = rusqlite::backup::Backup::new(from, to).expect("copy");
    let done = copy.step(-1).expect("step");
    assert_eq!(done, rusqlite::backup::StepResult::Done);
}

#[hegel::test(cases(24))]
fn a_store_put_back_while_open_is_not_remembered_as_checked(tc: TestCase) {
    let (first, more, others, own) = draw(&tc, (0u64..4, 1u64..4, 0u64..5, 0u64..9));
    let (looked, level, stale) = draw(&tc, (0u8..2, 0u8..2, 0u8..2));
    let (first, more, others, own, looked, level, stale) = if draw(&tc, 0u8..4) == 0 {
        (first.max(1), first.max(1), 0, 0, 0, 0, 1)
    } else {
        (first, more, others, own, looked, level, stale)
    };
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let signed = StoreOptions {
        checkpoint_key: Some(CheckpointKey::from_bytes([7_u8; 32])),
        ..StoreOptions::default()
    };
    let mut store = HostStore::open(&path, model(), signed).expect("open");
    let mut older = rusqlite::Connection::open_in_memory().expect("older");
    for round in 1..=first + more {
        if round == first + 1 {
            copied(&rusqlite::Connection::open(&path).expect("raw"), &mut older);
        }
        store.commit(&batch(round, 1)).expect("save");
    }
    assert!(store.checked_history().expect("history").is_some());
    let mut raw = rusqlite::Connection::open(&path).expect("raw");
    let peaks = "SELECT peaks FROM _norn_clock";
    let newest: Vec<u8> = raw.query_row(peaks, [], |row| row.get(0)).expect("peaks");
    copied(&older, &mut raw);
    if stale == 1 {
        let edit = "UPDATE _norn_clock SET peaks = ?1";
        assert_eq!(raw.execute(edit, [newest]).expect("edit"), 1);
    }
    drop(raw);
    let others = others.min(more);
    let own = if level == 1 { more - others } else { own };
    let _others = (others > 0).then(|| saved(&path, 100..100 + others, 1));
    if looked == 1 {
        drop(store.transparency_checkpoint());
    }
    for round in 200..200 + own {
        store.commit(&batch(round, 1)).expect("save");
    }
    assert_eq!(store.checked_history().expect("history"), None);
    let key = "open:checkpoint";
    let text = crate::store::meta_get(&store.conn, key).expect("meta");
    let checkpoint: serde_json::Value =
        serde_json::from_str(&text.expect("signed")).expect("checkpoint");
    assert_eq!(checkpoint["payload"]["headCommitSeq"], json!(first));
    let proof = store.transparency_inclusion(0);
    if own > 0 || others != more {
        let saves = first + others + own;
        assert!(matches!(proof, Ok(Some(_))) || (saves == 0 && matches!(proof, Ok(None))));
    }
    if let Ok(Some(proof)) = proof {
        let root = store.transparency_checkpoint().expect("root");
        let heads = crate::commit_log::heads_after(&store.conn, 0, 1).expect("heads");
        let (_, head) = heads.first().expect("a save");
        assert!(root.verify_inclusion(&head.receipt, 0, &proof).is_ok());
    }
}

#[hegel::test(cases(24))]
fn a_history_of_another_store_or_an_older_copy_is_not_used(tc: TestCase) {
    let (first, later, other, size) = draw(&tc, (1u64..4, 1u64..4, 0u64..4, 1u64..4));
    let dir = tempfile::tempdir().expect("tmp");
    let [path, copy, apart] = ["cell", "copy", "apart"].map(|name| dir.path().join(name));
    let _first = saved(&path, 1..first + 1, size);
    std::fs::copy(&path, &copy).expect("copy");
    let _copied = saved(&copy, 100..100 + other, size);
    let _apart = saved(&apart, 1..first + later + 1, size);
    let kept = saved(&path, first + 1..first + later + 1, size);
    for given in [&copy, &apart] {
        let raw = rusqlite::Connection::open(given).expect("raw");
        let edit = "UPDATE _norn_commit_log SET head = zeroblob(173) WHERE commit_seq = 1";
        let whole = seen(given, None);
        assert!(whole.is_ok(), "{whole:?}");
        assert_eq!(seen(given, Some(kept.clone())), whole);
        assert_eq!(raw.execute(edit, []).expect("edit"), 1);
        drop(raw);
        let refused = seen(given, None);
        assert!(refused.is_err());
        assert_eq!(seen(given, Some(kept.clone())), refused);
    }
}

#[hegel::test(cases(200))]
fn kept_histories_hand_out_the_newest_once(tc: TestCase) {
    let most = draw(&tc, 0usize..4);
    let steps = draw(&tc, 1usize..24);
    let mut store = HostStore::open_in_memory(model()).expect("open");
    let histories: Vec<CheckedHistory> = (1..4)
        .map(|round| {
            store.commit(&batch(round, 1)).expect("save");
            store.checked_history().expect("history").expect("kept")
        })
        .collect();
    let mut kept = CheckedHistories::at_most(most);
    let mut expected: Vec<(usize, CheckedHistory)> = Vec::new();
    for _ in 0..steps {
        let (name, given) = draw(&tc, (0usize..5, 0usize..6));
        let at = expected.iter().position(|(held, _)| *held == name);
        let before = at.map(|at| expected.remove(at).1);
        match histories.get(given) {
            Some(history) => {
                kept.keep(name.to_string(), history.clone());
                expected.push((name, history.clone()));
                expected.drain(..expected.len().saturating_sub(most));
            }
            None => assert_eq!(kept.take(&name.to_string()), before),
        }
    }
    for (name, history) in expected {
        assert_eq!(kept.take(&name.to_string()), Some(history));
        assert_eq!(kept.take(&name.to_string()), None);
    }
}

#[hegel::test(cases(6))]
fn a_full_check_reads_many_saves_at_a_time(tc: TestCase) {
    let (first, size) = draw(&tc, (1u64..40, 0u64..4));
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let _first = saved(&path, 1..first + 1, size);
    let before = asked_at_opening(&path, None);
    let _more = saved(&path, first + 1..first + 65, size);
    let after = asked_at_opening(&path, None);
    assert!(after <= before + 16, "{first} {size}: {before} {after}");
}

#[hegel::test(cases(4))]
fn damage_is_noticed_wherever_it_lies(tc: TestCase) {
    let near = draw(&tc, 31u64..36) + 32 * draw(&tc, 0u64..2);
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut store = HostStore::open(&path, model(), StoreOptions::default()).expect("open");
    for round in 1..=70 {
        store.commit(&batch(round, round % 4)).expect("save");
    }
    let checked = || seen(&path, None).map(|(head, _rows, receipts)| (head, receipts));
    let normal = checked();
    assert!(normal.is_ok(), "{normal:?}");
    drop(store);
    let at = near + u64::from(near.is_multiple_of(4));
    let event = format!("(SELECT MAX(seq) FROM _norn_ledger WHERE commit_seq = {at})");
    let edits = [
        format!("UPDATE _norn_commit_log SET head = zeroblob(173) WHERE commit_seq = {near}"),
        format!("UPDATE _norn_commit_log SET commit_seq = 900 WHERE commit_seq = {near}"),
        format!("DELETE FROM _norn_commit_log WHERE commit_seq = {near}"),
        format!("DELETE FROM _norn_receipt_key WHERE commit_seq = {near}"),
        format!("UPDATE _norn_ledger SET event_kind = 3 WHERE seq = {event}"),
        format!(
            "UPDATE _norn_ledger SET commit_seq = {} WHERE seq = {event}",
            at + 1
        ),
        format!("UPDATE _norn_ledger SET commit_seq = {at}.5 WHERE seq = {event}"),
        format!("DELETE FROM _norn_ledger WHERE seq = {event}"),
    ];
    for (kind, edit) in edits.iter().enumerate() {
        let edited = dir.path().join(format!("edited-{kind}.sqlite"));
        std::fs::copy(&path, &edited).expect("copy");
        let raw = rusqlite::Connection::open(&edited).expect("raw");
        assert_eq!(raw.execute(edit, []).expect("edit"), 1);
        drop(raw);
        assert!(woken(&edited, None).is_err(), "{near} {kind}");
    }
}

#[hegel::test(cases(8))]
fn one_changed_bit_of_a_commit_is_noticed_or_changes_nothing(tc: TestCase) {
    const SAVES: u64 = 3;
    let size = draw(&tc, 0u64..4);
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let _kept = saved(&path, 1..SAVES + 1, size);
    let engine = NativeEngine::open(&path, StoreOptions::default()).expect("engine");
    let told = |commit: u64| {
        let read = [
            format!(
                "{:?}",
                crate::export_journal::read_record(&engine, commit).ok()
            ),
            format!("{:?}", crate::commit_log::sight_at(&engine, commit).ok()),
            format!("{:?}", crate::commit_log::head_at(&engine, commit).ok()),
        ];
        read.map(|answer| (answer != "None").then_some(answer))
    };
    let before = [1, 2, 3].map(told);
    assert!(before.iter().flatten().all(Option::is_some), "{before:?}");
    for _ in 0..64 {
        let commit = draw(&tc, 1..SAVES + 1);
        let column = ["head", "hashes", "body"][draw(&tc, 0_usize..3)];
        let value = format!("SELECT {column} FROM _norn_commit_log WHERE commit_seq = {commit}");
        let value = engine
            .query(&value, &[])
            .expect("value")
            .remove(0)
            .remove(0);
        let (mut bytes, text) = match &value {
            SqlValue::Text(text) => (text.clone().into_bytes(), true),
            SqlValue::Blob(bytes) => (bytes.clone(), false),
            other => panic!("{other:?}"),
        };
        if bytes.is_empty() {
            continue;
        }
        let at = draw(&tc, 0..bytes.len());
        bytes[at] ^= 1 << draw(&tc, 0_u8..8);
        let kind = if text { "TEXT" } else { "BLOB" };
        let change = format!(
            "UPDATE _norn_commit_log SET {column} = CAST(?1 AS {kind}) WHERE commit_seq = {commit}"
        );
        engine
            .execute(&change, &[SqlValue::Blob(bytes)])
            .expect("change");
        for (after, before) in [1, 2, 3]
            .map(told)
            .iter()
            .flatten()
            .zip(before.iter().flatten())
        {
            assert!(after.is_none() || after == before, "{commit} {column} {at}");
        }
        engine
            .execute(
                &change
                    .replace("CAST(?1 AS TEXT)", "?1")
                    .replace("CAST(?1 AS BLOB)", "?1"),
                &[value],
            )
            .expect("back");
    }
}

#[hegel::test(cases(4))]
fn a_full_check_sees_one_state_while_others_save(tc: TestCase) {
    let (saves, size) = draw(&tc, (1u64..4, 0u64..3));
    let dir = tempfile::tempdir().expect("tmp");
    let base = dir.path().join("cell.sqlite");
    let _saved = saved(&base, 1..saves + 1, size);
    let mut round = 0_usize;
    loop {
        let path = dir.path().join(format!("round-{round}.sqlite"));
        std::fs::copy(&base, &path).expect("copy");
        let (asked, save_before) = (Rc::default(), Rc::default());
        let engine = Waking {
            inner: NativeEngine::open(&path, StoreOptions::default()).expect("engine"),
            history: RefCell::default(),
            asked: Rc::clone(&asked),
            answers: Rc::default(),
            save_before: Rc::clone(&save_before),
        };
        let store = HostStore::from_engine(engine, model()).expect("open");
        let before = store.read().verify_ledger().expect("before");
        *save_before.borrow_mut() = Some((round, path));
        let told = store.read().verify_ledger();
        let done = save_before.borrow_mut().take().is_some();
        let after = store.read().verify_ledger().expect("after");
        let told = told.expect("one state");
        assert!(told == before || told == after, "{round} {told:?}");
        assert_eq!(before == after, done, "{round}");
        if done {
            break;
        }
        round += 1;
    }
    assert!(round > 2, "{round}");
}

fn unlike_text(seed: u64, words: u64) -> String {
    (0..words)
        .map(|word| {
            let text = format!("{seed}/{word}");
            norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(text.as_bytes())
        })
        .collect()
}

fn holds_little_at_a_time(path: &Path) -> bool {
    const MOST: usize = 4 * 1_024 * 1_024;
    let answers: Rc<RefCell<Answers>> = Rc::default();
    let engine = Waking {
        inner: NativeEngine::open(path, StoreOptions::default()).expect("engine"),
        history: RefCell::default(),
        asked: Rc::default(),
        answers: Rc::clone(&answers),
        save_before: Rc::default(),
    };
    let opened = HostStore::from_engine(engine, model()).is_ok();
    let mut all = 0;
    for (sql, rows) in answers.borrow().iter() {
        if !sql.contains(r#"FROM "_norn_commit_log" WHERE "commit_seq" > ?1 AND "#) {
            continue;
        }
        let bytes: usize = rows.iter().map(|(_numbers, bytes)| bytes + 512).sum();
        assert!(rows.len() <= 1 || bytes <= MOST, "{bytes}");
        all += bytes;
    }
    assert!(all > MOST, "{all}");
    opened
}

#[hegel::test(cases(2))]
fn a_full_check_holds_few_large_events_at_a_time(tc: TestCase) {
    let (saves, size) = draw(&tc, (12u64..16, 1u64..3));
    let larger = draw(&tc, 1..saves + 1);
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut store = HostStore::open(&path, model(), StoreOptions::default()).expect("open");
    for round in 1..=saves {
        let mut save = batch(round, size);
        save.idempotency_key = Some(unlike_text(round, 12_000));
        save.events = (0..size)
            .map(|n| {
                let words = if round == larger { 160_000 } else { 16_000 };
                rv(json!({"type": "employee.hired", "n": unlike_text(round * 10 + n, words)}))
            })
            .collect();
        store.commit(&save).expect("save");
    }
    drop(store);
    assert!(holds_little_at_a_time(&path));
    let raw = rusqlite::Connection::open(&path).expect("raw");
    let edit = "UPDATE _norn_commit_log SET head = zeroblob(5000000) WHERE commit_seq <= 2";
    assert_eq!(raw.execute(edit, []).expect("edit"), 2);
    drop(raw);
    assert!(!holds_little_at_a_time(&path));
}

#[hegel::test(cases(8))]
fn a_commits_row_holds_only_for_its_own_number_and_sight(tc: TestCase) {
    let (size, here, by) = draw(&tc, (0u64..4, 0u64..3, 1u64..3));
    let (here, other) = (here + 1, (here + by) % 3 + 1);
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let _kept = saved(&path, 1..4, size);
    let engine = NativeEngine::open(&path, StoreOptions::default()).expect("engine");
    let run = |sql: &str| engine.conn.execute_batch(sql).expect("run");
    let head = || crate::commit_log::head_at(&engine, here);
    let sight = || crate::commit_log::sight_at(&engine, here);
    let _whole = (head().expect("head"), sight().expect("sight"));

    run("BEGIN; CREATE TEMP TABLE kept_head AS SELECT * FROM _norn_commit_log");
    kept_entries::replace(&engine, here, |kept| {
        kept.sight =
            crate::action_sight::Sight::kept("another".to_owned(), "{}".to_owned()).expect("sight");
    })
    .expect("replace");
    let _consistent = sight().expect("sight");
    run(&format!(
        "UPDATE _norn_commit_log SET head = (SELECT head FROM kept_head WHERE commit_seq = {here}) WHERE commit_seq = {here}"
    ));
    assert!(head().is_ok() && sight().is_err(), "{here}");
    run("ROLLBACK");

    run(&format!(
        "BEGIN; UPDATE _norn_commit_log SET (head, hashes, body) = (SELECT head, hashes, body FROM _norn_commit_log WHERE commit_seq = {other}) WHERE commit_seq = {here}"
    ));
    assert!(
        head().is_err() && sight().is_err(),
        "commit {here} reads as {other}"
    );
    run("ROLLBACK");

    let entry = || crate::commit_log::entry_at(&engine, here);
    let _whole = entry().expect("entry").expect("kept");
    run("BEGIN");
    kept_entries::replace(&engine, here, |kept| {
        kept.receipt.body.logical_time = kept.receipt.body.logical_time.saturating_add(1);
    })
    .expect("replace");
    assert!(head().is_ok() && entry().is_err(), "{here}");
    run("ROLLBACK");

    for (format, known) in [(1, true), (draw(&tc, 2u8..=255), false)] {
        run("BEGIN");
        kept_entries::with_format(&engine, here, format).expect("format");
        assert_eq!(head().is_ok(), known, "{here} {format}");
        run("ROLLBACK");
    }
}

#[hegel::test(cases(8))]
fn a_page_of_the_ledger_notices_a_missing_event(tc: TestCase) {
    let size = draw(&tc, 2u64..5);
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let _kept = saved(&path, 1..4, size);
    let engine = NativeEngine::open(&path, StoreOptions::default()).expect("engine");
    let model = model();
    let reader = || crate::read::HostReader::new(&engine, &model);
    let events = reader().ledger(1).expect("ledger").len();
    let missing = draw(&tc, 1..=events);
    let (after, limit) = (draw(&tc, 0..=events), draw(&tc, 1..=events + 1));
    let page = |(after, limit): (usize, usize)| {
        let after = u64::try_from(after).expect("seq");
        reader().ledger_page(after, limit)
    };
    let places = [(after, limit), (missing - 1, 1), (missing - 1, limit)];
    let before = places.map(|place| page(place).expect("page"));
    engine
        .execute(
            "DELETE FROM _norn_ledger WHERE seq = ?1",
            &[i64::try_from(missing).expect("seq").into()],
        )
        .expect("delete");
    for ((after, limit), before) in places.into_iter().zip(before) {
        let now = page((after, limit));
        if (after + 1..=after + limit).contains(&missing) {
            assert!(
                now.is_err(),
                "{after} {limit}: without event {missing} of {events}"
            );
        } else if let Ok(now) = now {
            assert_eq!(
                now, before,
                "{after} {limit}: without event {missing} of {events}"
            );
        }
    }
    assert!(
        reader().ledger(1).is_err(),
        "without event {missing} of {events}"
    );
}

#[hegel::test(cases(8))]
fn an_entry_is_compared_with_everything_written(tc: TestCase) {
    let (commits, size) = draw(&tc, (2u64..5, 1u64..4));
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let _kept = saved(&path, 1..commits + 1, size);
    let engine = NativeEngine::open(&path, StoreOptions::default()).expect("engine");
    let read = |commit| crate::export_journal::read_record(&engine, commit);
    let commit = draw(&tc, 2..=commits);
    let record = read(commit).expect("record").expect("kept");
    let entry = crate::commit_log::entry_at(&engine, commit)
        .expect("entry")
        .expect("kept");
    let hash = record.hash().expect("hash");
    let model = model();
    let compared = |record: &crate::export::ExportRecord, hash: &str| {
        let written = crate::export_journal::written(record);
        crate::export_journal::saved_as_written(&engine, &model, &entry, (&written, hash))
    };
    assert_eq!(model.ddl_sql(), record.ddl_sql);
    assert!(compared(&record, &hash).is_ok());
    assert!(
        compared(&record, &record.receipt.hash).is_err(),
        "another export hash was accepted"
    );
    let changes: [fn(&mut crate::export::ExportRecord); 10] = [
        |record| record.store_format.push('x'),
        |record| record.ddl_hash.push('x'),
        |record| record.model_hash.push('x'),
        |record| record.ddl_sql.push('x'),
        |record| record.bindings.clear(),
        |record| record.previous.push('x'),
        |record| record.receipt.hash.push('x'),
        |record| record.quantity_input = Some(rv(json!({"other": 1}))),
        |record| record.consumed_input = Some(rv(json!({"other": 1}))),
        |record| record.storage_version = crate::export::ExportStorageVersion::Version(u32::MAX),
    ];
    for (kind, change) in changes.into_iter().enumerate() {
        let mut other = record.clone();
        change(&mut other);
        assert!(compared(&other, &hash).is_err(), "{commit} {kind}");
    }
    let save = |text: SqlValue| {
        engine
            .execute("UPDATE _norn_export_context SET ddl_sql = ?1", &[text])
            .expect("context");
    };
    let encoded = |text: &str| {
        crate::compression::encode_payload_with_conn(&engine, text, None).expect("encoded")
    };
    let longer = encoded(&format!("{} ", record.ddl_sql));
    assert!(matches!(longer, SqlValue::Blob(_)));
    for other in [longer, SqlValue::Text("other".into())] {
        save(other);
        assert!(
            compared(&record, &hash).is_err(),
            "another saved schema was accepted"
        );
    }
    for same in [
        encoded(&record.ddl_sql),
        SqlValue::Text(record.ddl_sql.clone()),
    ] {
        save(same);
        assert!(compared(&record, &hash).is_ok());
    }
    assert!(read(commits + 1).expect("record").is_none());
    engine
        .execute(
            "DELETE FROM _norn_commit_log WHERE commit_seq = ?1",
            &[i64::try_from(commit).expect("seq").into()],
        )
        .expect("delete");
    assert!(read(commit).is_err(), "{commit} of {commits}");
}
