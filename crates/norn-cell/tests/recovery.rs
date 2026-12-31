#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects,
    missing_docs,
    reason = "integration-test crate"
)]

use super::common;
use crate::hegel_support::{TestCase, assert_hegel, cases, draw};

use norn_cell::test_door::TestCommit as _;
use std::collections::BTreeMap;

use norn_cell::{
    CellError, CheckpointKey, CommitBatch, CommitOutcome, CommitPoint, EffectRow, HostStore,
    JournalMode, LedgerHead, MAIN_WORLD, Model, OutboxCommand, StoreOptions, TimerEntry,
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
