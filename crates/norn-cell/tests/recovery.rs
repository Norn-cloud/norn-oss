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
                    enqueue_position: None,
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
#[rustfmt::skip]
fn the_ledger_verifies_incrementally_from_a_checkpoint() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("cell.sqlite");
    let mut store = CellStore::open(&path, model(), StoreOptions::default()).expect("opens");
    assert_eq!(
        store.verified_head().expect("verifies"),
        LedgerHead::genesis()
    );
    store.commit(&batch(1, 3)).expect("commits");
    let checkpoint = store.read().verify_ledger().expect("checkpoint");
    assert_eq!(store.verified_head().expect("head"), checkpoint);
    for (round, size) in [(2, 2), (3, 1)] {
        store.commit(&batch(round, size)).expect("commit");
    }
    let full = store.read().verify_ledger().expect("full ledger");
    assert_eq!((full.seq, full.commits), (6, 3));
    for valid in [&checkpoint, &full, &LedgerHead::genesis()] {
        assert_eq!(store.read().verify_ledger_from(valid).expect("suffix"), full);
    }
    assert_eq!(store.verified_head().expect("head"), full);
    for forged in [
        LedgerHead { hash: "0".repeat(64), ..checkpoint.clone() },
        LedgerHead { commits: 2, ..checkpoint.clone() },
        LedgerHead { seq: full.seq + 1, ..full },
        LedgerHead { seq: 0, commits: 1, ..LedgerHead::genesis() },
    ] {
        assert!(matches!(store.read().verify_ledger_from(&forged), Err(CellError::LedgerCorrupt { .. })));
    }

    let mut quiet = CellStore::open_in_memory(model()).expect("opens");
    quiet.commit(&batch(1, 0)).expect("commits");
    let empty = quiet.read().verify_ledger().expect("verifies");
    assert_eq!((empty.seq, empty.commits), (0, 1));
    quiet.commit(&batch(2, 2)).expect("commits");
    assert_eq!(quiet.read().verify_ledger_from(&empty).expect("suffix"), quiet.read().verify_ledger().expect("full"));

    let raw = rusqlite::Connection::open(&path).expect("raw open");
    raw.execute("UPDATE _norn_ledger SET event = '{\"type\":\"forged\"}' WHERE seq = 5", []).expect("tamper");
    assert!(matches!(store.read().verify_ledger_from(&checkpoint), Err(CellError::LedgerCorrupt { seq: 5, .. })));
    raw.execute("UPDATE _norn_ledger SET hash = 'forged' WHERE seq = 6", []).expect("tamper anchor");
    assert!(matches!(store.verified_head(), Err(CellError::LedgerCorrupt { .. })));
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
#[rustfmt::skip]
fn a_crash_at_any_commit_point_recovers_to_a_committed_state() {
    for journal_mode in [JournalMode::Delete, JournalMode::Wal] {
        let options = StoreOptions {
            journal_mode,
            cache_pages: Some(10),
            checkpoint_key: None,
        };
        let reference_dir = tempfile::tempdir().expect("tempdir");
        let mut reference = seeded(reference_dir.path(), options);
        let pre = reference.read().dump().expect("before");
        let crashing = batch(3, 200);
        let expected = reference.commit(&crashing).expect("reference commit");
        let post = reference.read().dump().expect("after");
        let post_head = reference.read().verify_ledger().expect("chain");
        assert_ne!(pre, post);

        for point in CommitPoint::ALL {
            let dir = tempfile::tempdir().expect("tempdir");
            let mut store = seeded(dir.path(), options);
            let path = dir.path().join("cell.sqlite");
            let crash_path = tempfile::tempdir().expect("crash image");
            let image = crash_path.path().join("cell.sqlite");
            let outcome = store.commit_probed(&crashing, &mut |at| {
                if at == point {
                    common::crash_image(&path, &image);
                    return Err(CellError::InjectedCrash(at));
                }
                Ok(())
            });
            assert!(matches!(outcome, Err(CellError::InjectedCrash(at)) if at == point));
            let committed = point == CommitPoint::Committed;
            let state = if committed { &post } else { &pre };
            assert_eq!(&store.read().dump().expect("live"), state, "{journal_mode:?} {point:?}");
            drop(store);

            let mut recovered = CellStore::open(&image, model(), options).expect("crash image reopens");
            assert_eq!(&recovered.read().dump().expect("recovered"), state, "{journal_mode:?} {point:?}");
            let head = recovered.read().verify_ledger().expect("recovered chain");
            assert_eq!(head == post_head, committed);
            let retry = recovered.commit(&crashing).expect("retry");
            assert_eq!(matches!(retry, CommitOutcome::Replayed(_)), committed);
            assert_eq!(retry.receipt(), expected.receipt());
            assert_eq!(recovered.read().dump().expect("after retry"), post);
            assert_eq!(recovered.read().verify_ledger().expect("after retry"), post_head);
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

#[cfg(unix)]
#[rustfmt::skip]
mod sigkill {
    use super::*;
    use std::io::{BufRead as _, Write as _};
    use std::process::{Command, Stdio};

    use norn_kernel::{ACTION_CALL_TYPE, action_commit::ActionCallRecord};

    const ACKS: u64 = 129;
    const CHILD: &str = "cell-crash-writer";

    fn open(path: &Path) -> CellStore {
        let mut snapshot = model().definitions_snapshot();
        snapshot.object_types.extend(norn_cell::kernel_record_types());
        let identity = norn_cell::cell_identity::CellId::try_from("00000000000000000000000000000002".to_owned()).expect("identity");
        let options = StoreOptions {
            journal_mode: JournalMode::Wal,
            cache_pages: Some(10),
            checkpoint_key: Some(norn_cell::CheckpointKey::from_bytes([9; 32])),
        };
        let mut store = CellStore::open_bound(path, Model::from_snapshot(&snapshot).expect("model"), options, &identity).expect("open");
        store.bind("scope", "org_demo/dev").expect("scope");
        store
    }

    fn turn(n: u64, size: u64) -> (CommitBatch, ActionCallRecord) {
        let mut input = batch(n, size);
        let record: ActionCallRecord = serde_json::from_value(json!({
            "actionId": "fixture.hire", "object": {"objectType": "hr.Employee", "key": format!("E{}", n * 1000)},
            "actor": "operator", "input": {}, "effectKind": "fire_transition", "turn": format!("turn-{n}"),
            "transition": "hire", "from": "offered", "to": "hired",
        })).expect("action call");
        input.writes.push(super::super::builders::put_row(ACTION_CALL_TYPE, &record.turn, record.to_values()));
        (input, record)
    }

    #[test]
    fn writer() {
        use norn_cell::engine::SqlEngine as _;

        if std::env::args_os().next().as_deref() != Some(std::ffi::OsStr::new(CHILD)) {
            return;
        }
        let line = std::io::stdin().lock().lines().next().expect("path").expect("read");
        let mut store = open(Path::new(&line));
        let pragma = |sql| store.conn.query_row(sql, &[], |row| row.get::<String>(0)).expect(sql);
        assert_eq!(pragma("PRAGMA journal_mode"), "wal");
        let synchronous = store.conn.query_row("PRAGMA synchronous", &[], |row| row.get::<i64>(0)).expect("synchronous");
        assert_eq!(synchronous, 2);
        for n in 1..=ACKS {
            let committed = store.commit(&turn(n, 2).0).expect("commit");
            let ack = serde_json::to_string(committed.receipt()).expect("encode");
            writeln!(std::io::stdout().lock(), "ack {ack}").expect("ack");
        }
        assert_eq!(store.scrub_to_end(), norn_cell::ScrubStatus::Idle);
        let checkpoint = store.conn.query_row("SELECT commits FROM _norn_open_checkpoint", &[], |row| row.get::<i64>(0)).expect("durable checkpoint");
        assert_eq!(checkpoint, 128);
        let _commit = store.commit_probed(&turn(ACKS + 1, 200).0, &mut |point| {
            if point == CommitPoint::ReceiptWritten {
                writeln!(std::io::stdout().lock(), "uncommitted").expect("barrier");
                loop { std::thread::park(); }
            }
            Ok(())
        });
    }

    #[test]
    fn sigkill_recovers_the_acknowledged_prefix() {
        use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};

        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("crash.sqlite");
        drop(open(&path));
        #[expect(clippy::disallowed_methods, reason = "the crash test must kill an isolated writer process")]
        let mut child = Command::new(std::env::current_exe().expect("test binary"))
            .arg0(CHILD)
            .args(["--exact", "suites::recovery::sigkill::writer", "--nocapture"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("child process");
        writeln!(child.stdin.take().expect("input"), "{}", path.display()).expect("path");
        let mut acks = Vec::new();
        for line in std::io::BufReader::new(child.stdout.take().expect("output")).lines() {
            let line = line.expect("child output");
            if line == "uncommitted" {
                child.kill().expect("SIGKILL");
                break;
            }
            if let Some(ack) = line.strip_prefix("ack ") {
                acks.push(ack.to_owned());
            }
        }
        assert_eq!(child.wait().expect("reap").signal(), Some(9));
        assert_eq!(u64::try_from(acks.len()).expect("acks"), ACKS);
        let mut recovered = open(&path);
        assert!(recovered.scrub_pending(), "authenticated checkpoint should leave a genesis scrub");
        assert_eq!(recovered.scrub_to_end(), norn_cell::ScrubStatus::Idle);
        let mut reference = open(&dir.path().join("reference.sqlite"));
        for (n, ack) in (1..=ACKS).zip(acks) {
            let (batch, record) = turn(n, 2);
            let ack: norn_cell::Receipt = serde_json::from_str(&ack).expect("receipt");
            assert_eq!(reference.commit(&batch).expect("reference commit").receipt(), &ack);
            assert!(matches!(recovered.commit(&batch).expect("replay"), CommitOutcome::Replayed(receipt) if receipt == ack));
            let row = recovered.read().object(MAIN_WORLD, ACTION_CALL_TYPE, &record.turn).expect("read").expect("record");
            assert_eq!(ActionCallRecord::from_values(&row.values), Some(record));
        }
        assert_eq!(recovered.read().verify_ledger().expect("chain"), reference.read().verify_ledger().expect("chain"));
        let conserved = |name: &str| !name.starts_with("_norn_open_checkpoint") && !name.starts_with("_norn_merkle_") && name != "_norn_link_claim_checkpoint";
        assert_eq!(recovered.read().dump_filtered(conserved).expect("recovered"), reference.read().dump_filtered(conserved).expect("reference"));
    }
}
