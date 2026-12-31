#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects,
    missing_docs,
    reason = "integration-test crate"
)]

use super::common::{self, delegate_sql_engine};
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

#[expect(clippy::unwrap_in_result, reason = "fixture setup")]
fn reopen_after(
    sql: &str,
    first: u64,
    second: u64,
    inline: bool,
    saved: StoreOptions,
) -> Result<HostStore, CellError> {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut store = HostStore::open(&path, model(), saved).expect("open");
    store.commit(&batch(1, first)).expect("c1");
    store.commit(&batch(2, second)).expect("c2");
    let records = inline.then(|| {
        [1_u32, 2].map(|seq| {
            let record = store
                .export_record(u64::from(seq))
                .expect("export")
                .expect("record");
            (seq, serde_json::to_string(&record).expect("serialize"))
        })
    });
    drop(store);
    let raw = rusqlite::Connection::open(&path).expect("raw");
    for (seq, record) in records.into_iter().flatten() {
        assert_eq!(
            raw.execute(
                "UPDATE _norn_export_journal SET record = ?1 WHERE commit_seq = ?2",
                rusqlite::params![record, seq],
            )
            .expect("inline export"),
            1
        );
    }
    let covers_history: bool = raw
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM _norn_meta WHERE key = 'open:checkpoint' AND json_extract(value, '$.payload.headCommitSeq') = 2)",
            [],
            |row| row.get(0),
        )
        .expect("saved checkpoint");
    assert_eq!(covers_history, saved.checkpoint_key.is_some());
    assert_eq!(raw.execute(sql, []).expect("tamper"), 1);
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
    let tamper = |sql: &str| reopen_after(sql, first, second, false, saved);
    let delete = "DELETE FROM _norn_receipt WHERE commit_seq = 2";
    assert!(
        matches!(tamper(delete), Err(CellError::LedgerCorrupt { seq: 2, reason }) if reason.contains("receipt row is missing"))
    );
    assert!(
        matches!(reopen_after(delete, first, second, true, saved), Err(CellError::LedgerCorrupt { seq, reason }) if seq == first + 1 && reason == "ledger events without a receipt")
    );
    let target = 1 + event % (first + second);
    let commit = if target <= first { 1 } else { 2 };
    let wrong = 3 - commit;
    let replace =
        format!(r#"UPDATE _norn_ledger SET event = '{{"type":"forged"}}' WHERE seq = {target}"#);
    assert!(
        matches!(reopen_after(&replace, first, second, true, saved), Err(CellError::LedgerCorrupt { seq, reason }) if seq == target && reason == "entry hash does not verify")
    );
    assert!(
        matches!(tamper(&replace), Err(CellError::LedgerCorrupt { seq, reason })
            if seq == commit && reason == "export journal record does not verify")
    );
    for sql in [
        format!("UPDATE _norn_ledger SET commit_seq = {wrong} WHERE seq = {target}"),
        format!("UPDATE _norn_receipt SET idempotency_key = NULL WHERE commit_seq = {wrong}"),
        format!("UPDATE _norn_receipt SET commit_seq = {forged} WHERE commit_seq = 2"),
        r#"INSERT INTO _norn_ledger (seq,commit_seq,world,event,prev_hash,hash) VALUES (0,1,'main','{"type":"orphan"}','unused','unused')"#.to_owned(),
    ] {
        assert!(matches!(tamper(&sql), Err(CellError::LedgerCorrupt { .. })), "{sql}");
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

    let mut forged = store
        .read()
        .receipt_at(1)
        .expect("receipt-1")
        .expect("some-1")
        .body;
    forged.first_event_seq = 0;
    forged.event_count = 1;
    let raw_bytes = norn_ir::canonical::canonical_json_of(&forged).expect("canon");
    let forged_hash = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&raw_bytes);
    let forged_json = String::from_utf8(raw_bytes).expect("utf8");
    let raw = rusqlite::Connection::open(&path).expect("raw");
    assert_eq!(
        raw.execute(
            "UPDATE _norn_receipt SET receipt = ?1, receipt_hash = ?2, first_event_seq = 0 WHERE commit_seq = 1",
            [forged_json, forged_hash],
        )
        .expect("tamper"),
        1
    );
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

fn write_whole_records(path: &Path, store: &HostStore, saves: std::ops::RangeInclusive<u64>) {
    let raw = rusqlite::Connection::open(path).expect("raw");
    for seq in saves {
        let record = store.export_record(seq).expect("export").expect("record");
        let record = serde_json::to_string(&record).expect("text");
        let edit = "UPDATE _norn_export_journal SET record = ?1 WHERE commit_seq = ?2";
        let seq = i64::try_from(seq).expect("seq");
        assert_eq!(raw.execute(edit, (record, seq)).expect("edit"), 1);
    }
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
    let (at, whole) = draw(&tc, (0u64..8, 0u8..2));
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
    if whole == 1 {
        write_whole_records(&path, &store, 1..=first + later);
    }
    drop(store);
    let at = 1 + at.min(first + later - 1);
    let last_event = at * size;
    let edits = [
        format!("UPDATE _norn_receipt SET receipt_hash = 'other' WHERE commit_seq = {at}"),
        format!("UPDATE _norn_export_journal SET hash = 'other' WHERE commit_seq = {at}"),
        format!("UPDATE _norn_export_journal SET record = 'other' WHERE commit_seq = {at}"),
        format!("UPDATE _norn_ledger SET hash = 'other' WHERE seq = {last_event}"),
        format!(r#"UPDATE _norn_ledger SET event = '{{"type":"other"}}' WHERE seq = {last_event}"#),
        format!(
            "DELETE FROM _norn_saved_row WHERE commit_seq = {at} AND subject = (SELECT subject FROM _norn_version WHERE id = 'E{}')",
            at * 1_000
        ),
        format!(
            "DELETE FROM _norn_saved_row WHERE commit_seq = {at} AND subject = (SELECT subject FROM _norn_version WHERE id = 'E{}')",
            at * 1_000 + size - 1
        ),
        format!(
            "INSERT INTO _norn_export_journal (commit_seq, hash, record) VALUES ({}, 'other', 'other')",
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
        if later == 0 && at < first && kind != 7 {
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
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut store = HostStore::open(&path, model(), StoreOptions::default()).expect("open");
    for round in 1..=first {
        store.commit(&batch(round, 1)).expect("save");
    }
    assert!(store.checked_history().expect("history").is_some());
    let _others = saved(&path, 100..100 + others, 1);
    for round in 200..200 + own {
        drop(store.commit(&batch(round, 1)));
        drop(store.transparency_checkpoint());
    }
    assert_eq!(store.checked_history().expect("history"), None);
}

fn copied(from: &rusqlite::Connection, to: &mut rusqlite::Connection) {
    let copy = rusqlite::backup::Backup::new(from, to).expect("copy");
    let done = copy.step(-1).expect("step");
    assert_eq!(done, rusqlite::backup::StepResult::Done);
}

#[hegel::test(cases(24))]
fn a_store_put_back_while_open_is_not_remembered_as_checked(tc: TestCase) {
    let (first, more, others, own) = draw(&tc, (0u64..4, 1u64..4, 0u64..5, 0u64..9));
    let looked = draw(&tc, 0u8..2) == 1;
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut store = HostStore::open(&path, model(), StoreOptions::default()).expect("open");
    let mut older = rusqlite::Connection::open_in_memory().expect("older");
    for round in 1..=first + more {
        if round == first + 1 {
            copied(&rusqlite::Connection::open(&path).expect("raw"), &mut older);
        }
        store.commit(&batch(round, 1)).expect("save");
    }
    assert!(store.checked_history().expect("history").is_some());
    copied(&older, &mut rusqlite::Connection::open(&path).expect("raw"));
    let others = others.min(more);
    let _others = (others > 0).then(|| saved(&path, 100..100 + others, 1));
    if looked {
        drop(store.transparency_checkpoint());
    }
    for round in 200..200 + own {
        store.commit(&batch(round, 1)).expect("save");
    }
    assert_eq!(store.checked_history().expect("history"), None);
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
        let edit = "UPDATE _norn_receipt SET receipt_hash = 'other' WHERE commit_seq = 1";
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
    let (whole_from, whole_for) = draw(&tc, (1u64..70, 0u64..50));
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut store = HostStore::open(&path, model(), StoreOptions::default()).expect("open");
    for round in 1..=70 {
        store.commit(&batch(round, round % 4)).expect("save");
    }
    let checked = || seen(&path, None).map(|(head, _rows, receipts)| (head, receipts));
    let normal = checked();
    assert!(normal.is_ok(), "{normal:?}");
    let whole_to = 70.min(whole_from + whole_for);
    write_whole_records(&path, &store, whole_from..=whole_to);
    drop(store);
    assert_eq!(checked(), normal, "{whole_from} {whole_to}");
    let at = near + u64::from(near.is_multiple_of(4));
    let event = format!("(SELECT MAX(seq) FROM _norn_ledger WHERE commit_seq = {at})");
    let edits = [
        format!("UPDATE _norn_receipt SET receipt_hash = 'other' WHERE commit_seq = {near}"),
        format!("UPDATE _norn_receipt SET commit_seq = 900 WHERE commit_seq = {near}"),
        format!("DELETE FROM _norn_receipt WHERE commit_seq = {near}"),
        format!(r#"UPDATE _norn_ledger SET event = '{{"type":"other"}}' WHERE seq = {event}"#),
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

fn holds_little_at_a_time(path: &Path, reads: &[(&str, usize)]) -> bool {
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
    for (from, by) in reads {
        let mut all = 0;
        for (sql, rows) in answers.borrow().iter() {
            let read = sql.split_once(" FROM ").map(|(_columns, rest)| rest);
            if !read.is_some_and(|read| read.starts_with(from)) {
                continue;
            }
            let bytes: usize = rows.iter().map(|(_numbers, bytes)| bytes + 512).sum();
            let first = rows.first().map(|(numbers, _bytes)| numbers[*by]);
            let one = rows.iter().all(|(numbers, _)| Some(numbers[*by]) == first);
            assert!(one || bytes <= MOST, "{from}: {bytes}");
            all += bytes;
        }
        assert!(all > MOST, "{from}: {all}");
    }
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
    let ledger = [
        (r#""_norn_ledger" WHERE "seq" > ?1"#, 0),
        (r#""_norn_ledger" WHERE "commit_seq" >= ?1"#, 1),
        (r#""_norn_receipt" WHERE "commit_seq" >= ?1"#, 0),
        (r#""_norn_receipt" WHERE "commit_seq" > ?1"#, 0),
    ];
    assert!(holds_little_at_a_time(&path, &ledger));
    write_whole_records(&path, &store, 1..=saves);
    drop(store);
    let journal = (r#""_norn_export_journal" WHERE "commit_seq" > ?1"#, 0);
    assert!(holds_little_at_a_time(&path, &[journal]));
    let raw = rusqlite::Connection::open(&path).expect("raw");
    let edit = "UPDATE _norn_ledger SET commit_seq = zeroblob(5000000) WHERE seq <= 2";
    assert_eq!(raw.execute(edit, []).expect("edit"), 2);
    drop(raw);
    assert!(!holds_little_at_a_time(&path, &ledger[..1]));
}
