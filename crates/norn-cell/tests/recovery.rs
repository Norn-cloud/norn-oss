#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects,
    missing_docs,
    reason = "integration-test crate"
)]

//! The ledger, receipt, outbox, timer, and run tables; and
//! deterministic crash-mid-commit simulation over the tables: a crash at any
//! point of a commit leaves a file that reopens to exactly the state before
//! the commit (or, after `COMMIT`, exactly the state after it), with a ledger
//! hash chain that verifies.

use super::common;

use norn_cell::test_door::TestCommit as _;
use std::collections::BTreeMap;
use std::path::Path;

use norn_cell::{
    CellError, CellStore, CommitBatch, CommitOutcome, CommitPoint, EffectRow, JournalMode,
    LedgerHead, MAIN_WORLD, Model, OutboxCommand, StoreOptions, TimerEntry,
};
use norn_ir::{FactChange, RuntimeValue as Value};
use norn_projections::{PropertyColumn, ValueEncoding};
use serde_json::json;

fn employee(columns: &[PropertyColumn], key: &str, number: u64) -> FactChange {
    let values: BTreeMap<String, Value> = columns
        .iter()
        .map(|column| {
            let value = match column.encoding {
                ValueEncoding::Integer => rv(json!(number)),
                ValueEncoding::Decimal => rv(json!("1.00")),
                ValueEncoding::Boolean => rv(json!(false)),
                ValueEncoding::Json => rv(json!({})),
                ValueEncoding::Text => rv(json!(format!("{}-{number}", column.property.as_str()))),
            };
            (column.property.as_str().to_owned(), value)
        })
        .collect();
    serde_json::from_value(json!({
        "op": "create",
        "objectType": "hr.Employee",
        "key": key,
        "values": values,
    }))
    .expect("fact decodes")
}

/// A deterministic batch: `size` new employees, one event per employee, a
/// command, and a timer.
fn batch(round: u64, size: u64) -> CommitBatch {
    let columns = model()
        .schema()
        .object_table("hr.Employee")
        .expect("table")
        .columns
        .clone();
    let start = round * 1_000;
    CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: "org_demo/dev".to_owned(),
        logical_time: 10_000 + round,
        idempotency_key: Some(format!("turn-{round}")),
        events: (start..start + size)
            .map(|n| rv(json!({ "type": "employee.hired", "n": n })))
            .collect(),
        facts: (start..start + size)
            .map(|n| employee(&columns, &format!("E{n}"), n))
            .collect(),
        effects: vec![
            EffectRow::Enqueue {
                command: OutboxCommand {
                    command_id: format!("notify-{round}"),
                    generation: 0,
                    idempotency_key: format!("notify-{round}"),
                    deadline: Some(20_000 + round),
                    command: rv(json!({ "kind": "notify", "round": round })),
                },
            },
            EffectRow::Schedule {
                timer: TimerEntry {
                    timer_id: format!("review-{round}"),
                    due: 50_000 + round,
                    timer: rv(json!({ "kind": "review", "round": round })),
                },
            },
        ],
        ..CommitBatch::default()
    }
}

/// An in-memory `json!` value as an exact runtime value.
fn rv(value: serde_json::Value) -> Value {
    Value::from_json(value).expect("runtime value")
}

fn model() -> Model {
    common::corpus_model()
}

/// A file store with rounds 1 (3 events) and 2 (2 events), tampered with
/// `sql` behind the store's back; reopening must refuse it.
#[expect(
    clippy::unwrap_in_result,
    reason = "This test fixture must panic on failed prerequisites rather than simulate a recoverable domain refusal"
)]
fn reopen_after(sql: &str) -> Result<CellStore, CellError> {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("cell.sqlite");
    let mut store = CellStore::open(&path, model(), StoreOptions::default()).expect("opens");
    store.commit(&batch(1, 3)).expect("commits");
    store.commit(&batch(2, 2)).expect("commits");
    drop(store);
    let raw = rusqlite::Connection::open(&path).expect("raw open");
    raw.execute(sql, []).expect("tampers");
    drop(raw);
    CellStore::open(&path, model(), StoreOptions::default())
}

/// Every out-of-band edit of the ledger or receipt table is refused on reopen:
/// an orphan event at sequence zero and a forged event at their own sequence,
/// a cleared idempotency key (which would let the same turn commit twice) and
/// a renumbered receipt (which would skew every later commit number) as a
/// corrupt ledger, and a receipt numbered below zero or below the exact
/// integer range at all.
#[test]
fn out_of_band_ledger_and_receipt_edits_are_refused_on_reopen() {
    type Refused = fn(&Result<CellStore, CellError>) -> bool;
    let cases: [(&str, &str, Refused); 6] = [
        (
            "orphan event at sequence zero",
            "INSERT INTO \"_norn_ledger\" (\"seq\", \"commit_seq\", \"world\", \"event\", \"prev_hash\", \"hash\") VALUES (0, 1, 'main', '{\"type\":\"orphan\"}', 'unused', 'unused')",
            |reopened| matches!(reopened, Err(CellError::LedgerCorrupt { seq: 0, .. })),
        ),
        (
            "tampered ledger event",
            "UPDATE \"_norn_ledger\" SET \"event\" = '{\"type\":\"forged\"}' WHERE \"seq\" = 2",
            |reopened| matches!(reopened, Err(CellError::LedgerCorrupt { seq: 2, .. })),
        ),
        (
            "cleared idempotency key",
            "UPDATE \"_norn_receipt\" SET \"idempotency_key\" = NULL WHERE \"commit_seq\" = 1",
            |reopened| matches!(reopened, Err(CellError::LedgerCorrupt { .. })),
        ),
        (
            "renumbered receipt",
            "UPDATE \"_norn_receipt\" SET \"commit_seq\" = 99 WHERE \"commit_seq\" = 2",
            |reopened| matches!(reopened, Err(CellError::LedgerCorrupt { .. })),
        ),
        (
            "negatively numbered receipt",
            "INSERT INTO \"_norn_receipt\" SELECT -1, \"world\", NULL, \"request_hash\", \"receipt\", \"receipt_hash\" FROM \"_norn_receipt\" WHERE \"commit_seq\" = 1",
            Result::is_err,
        ),
        (
            "receipt below the exact integer range",
            "INSERT INTO \"_norn_receipt\" SELECT -9007199254740993, \"world\", NULL, \"request_hash\", \"receipt\", \"receipt_hash\" FROM \"_norn_receipt\" WHERE \"commit_seq\" = 1",
            Result::is_err,
        ),
    ];
    for (label, sql, refused) in cases {
        let reopened = reopen_after(sql);
        assert!(refused(&reopened), "{label}: {reopened:?}");
    }
}

#[test]
fn the_ledger_verifies_incrementally_from_a_checkpoint() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("cell.sqlite");
    let mut store = CellStore::open(&path, model(), StoreOptions::default()).expect("opens");
    assert_eq!(
        store.verified_head().expect("verifies"),
        LedgerHead::genesis()
    );
    store.commit(&batch(1, 3)).expect("commits");
    let checkpoint = store.read().verify_ledger().expect("verifies");
    assert_eq!(store.verified_head().expect("verifies"), checkpoint);
    store.commit(&batch(2, 2)).expect("commits");
    store.commit(&batch(3, 1)).expect("commits");
    let full = store.read().verify_ledger().expect("verifies");
    assert_eq!((full.seq, full.commits), (6, 3));
    assert_eq!(
        store
            .read()
            .verify_ledger_from(&checkpoint)
            .expect("suffix"),
        full
    );
    assert_eq!(
        store
            .read()
            .verify_ledger_from(&full)
            .expect("empty suffix"),
        full
    );
    assert_eq!(
        store
            .read()
            .verify_ledger_from(&LedgerHead::genesis())
            .expect("from genesis"),
        full
    );
    assert_eq!(store.verified_head().expect("verifies"), full);

    for forged in [
        LedgerHead {
            hash: "0".repeat(64),
            ..checkpoint.clone()
        },
        LedgerHead {
            commits: 2,
            ..checkpoint.clone()
        },
        LedgerHead {
            seq: full.seq + 1,
            ..full
        },
        LedgerHead {
            seq: 0,
            commits: 1,
            ..LedgerHead::genesis()
        },
    ] {
        let refused = store.read().verify_ledger_from(&forged);
        assert!(
            matches!(refused, Err(CellError::LedgerCorrupt { .. })),
            "{forged:?}: {refused:?}"
        );
    }

    let mut quiet = CellStore::open_in_memory(model()).expect("opens");
    quiet.commit(&batch(1, 0)).expect("commits");
    let empty = quiet.read().verify_ledger().expect("verifies");
    assert_eq!((empty.seq, empty.commits), (0, 1));
    quiet.commit(&batch(2, 2)).expect("commits");
    assert_eq!(
        quiet.read().verify_ledger_from(&empty).expect("suffix"),
        quiet.read().verify_ledger().expect("verifies")
    );

    let raw = rusqlite::Connection::open(&path).expect("raw open");
    raw.execute(
        "UPDATE \"_norn_ledger\" SET \"event\" = '{\"type\":\"forged\"}' WHERE \"seq\" = 5",
        [],
    )
    .expect("tampers");
    let refused = store.read().verify_ledger_from(&checkpoint);
    assert!(
        matches!(refused, Err(CellError::LedgerCorrupt { seq: 5, .. })),
        "{refused:?}"
    );
    raw.execute(
        "UPDATE \"_norn_ledger\" SET \"hash\" = 'forged' WHERE \"seq\" = 6",
        [],
    )
    .expect("tampers");
    drop(raw);
    let refused = store.verified_head();
    assert!(
        matches!(refused, Err(CellError::LedgerCorrupt { .. })),
        "{refused:?}"
    );
}

#[test]
fn orphan_ledger_events_are_refused_on_reopen() {
    let reopened = reopen_after("DELETE FROM \"_norn_receipt\" WHERE \"commit_seq\" = 2");
    assert!(
        matches!(
            &reopened,
            Err(CellError::LedgerCorrupt { seq: 2, reason }) if reason.contains("receipt row is missing")
        ),
        "{reopened:?}"
    );
    let reopened = reopen_after("UPDATE \"_norn_ledger\" SET \"commit_seq\" = 2 WHERE \"seq\" = 3");
    assert!(
        matches!(reopened, Err(CellError::LedgerCorrupt { .. })),
        "{reopened:?}"
    );
}

/// A store with two committed rounds, in `dir`.
fn seeded(dir: &Path, options: StoreOptions) -> CellStore {
    let identity =
        norn_cell::cell_identity::CellId::try_from("00000000000000000000000000000001".to_owned())
            .expect("fixture identity");
    let mut store = CellStore::open_bound(&dir.join("cell.sqlite"), model(), options, &identity)
        .expect("opens");
    store.commit(&batch(1, 5)).expect("commits");
    store.commit(&batch(2, 5)).expect("commits");
    store
}

/// DST crash-mid-commit on tables: for both journal modes, a page cache small
/// enough to spill mid-transaction, and every commit point, the on-disk image
/// a crash leaves reopens to the pre-commit state (before `COMMIT`) or the
/// post-commit state (after it), the hash chain verifies, and an idempotent
/// retry after an acknowledged-lost commit replays its receipt.
#[test]
fn a_crash_at_any_commit_point_recovers_to_a_committed_state() {
    for journal_mode in [JournalMode::Delete, JournalMode::Wal] {
        let options = StoreOptions {
            journal_mode,
            cache_pages: Some(10),
            checkpoint_key: None,
        };
        let reference_dir = tempfile::tempdir().expect("tempdir");
        let mut reference = seeded(reference_dir.path(), options);
        let pre = reference.read().dump().expect("dumps");
        let crashing = batch(3, 200);
        let expected_receipt = reference
            .commit(&crashing)
            .expect("commits")
            .receipt()
            .clone();
        let post = reference.read().dump().expect("dumps");
        let post_head = reference.read().verify_ledger().expect("verifies");
        assert_ne!(pre, post);

        for point in CommitPoint::ALL {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("cell.sqlite");
            let crash_dir = tempfile::tempdir().expect("tempdir");
            let crash_path = crash_dir.path().join("cell.sqlite");
            let mut store = seeded(dir.path(), options);
            let outcome = store.commit_probed(&crashing, &mut |at| {
                if at == point {
                    common::crash_image(&path, &crash_path);
                    return Err(CellError::InjectedCrash(at));
                }
                Ok(())
            });
            assert!(
                matches!(outcome, Err(CellError::InjectedCrash(at)) if at == point),
                "{journal_mode:?} {point:?}: {outcome:?}"
            );
            let expected = if point == CommitPoint::Committed {
                &post
            } else {
                &pre
            };
            assert_eq!(
                &store.read().dump().expect("dumps"),
                expected,
                "{journal_mode:?} {point:?} live"
            );
            drop(store);

            let mut recovered =
                CellStore::open(&crash_path, model(), options).expect("crash image reopens");
            let head = recovered
                .read()
                .verify_ledger()
                .expect("recovered ledger verifies");
            assert_eq!(
                &recovered.read().dump().expect("dumps"),
                expected,
                "{journal_mode:?} {point:?} recovered"
            );
            let retried = recovered.commit(&crashing).expect("retry commits");
            assert_eq!(
                retried.receipt(),
                &expected_receipt,
                "{journal_mode:?} {point:?}"
            );
            if point == CommitPoint::Committed {
                assert_eq!(head, post_head);
                assert!(matches!(retried, CommitOutcome::Replayed(_)));
            } else {
                assert!(matches!(retried, CommitOutcome::Committed(_)));
            }
            assert_eq!(recovered.read().dump().expect("dumps"), post);
            assert_eq!(
                recovered.read().verify_ledger().expect("verifies"),
                post_head
            );
        }
    }
}

/// The ledger's own guard: with commit 2's journal row a self-contained
/// record again (no residue to rebuild from the receipt), dropping receipt 2
/// leaves events 4 and 5 without a receipt and the ledger pass refuses them.
#[test]
fn orphan_ledger_events_without_a_journal_residue_are_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("cell.sqlite");
    let mut store = CellStore::open(&path, model(), StoreOptions::default()).expect("opens");
    store.commit(&batch(1, 3)).expect("commits");
    store.commit(&batch(2, 2)).expect("commits");
    let record = store
        .export_record(2)
        .expect("record reads")
        .expect("record exists");
    drop(store);
    let raw = rusqlite::Connection::open(&path).expect("raw open");
    raw.execute(
        "UPDATE \"_norn_export_journal\" SET \"record\" = ?1 WHERE \"commit_seq\" = 2",
        [serde_json::to_string(&record).expect("record text")],
    )
    .expect("inline record");
    raw.execute("DELETE FROM \"_norn_receipt\" WHERE \"commit_seq\" = 2", [])
        .expect("tampers");
    drop(raw);
    let reopened = CellStore::open(&path, model(), StoreOptions::default());
    assert!(
        matches!(
            &reopened,
            Err(CellError::LedgerCorrupt { seq: 4, reason }) if reason == "ledger events without a receipt"
        ),
        "{reopened:?}"
    );
}
