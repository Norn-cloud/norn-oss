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
    CellError, CommitBatch, CommitOutcome, CommitPoint, EffectRow, HostStore, JournalMode,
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

#[expect(
    clippy::unwrap_in_result,
    reason = "This test fixture must panic on failed prerequisites rather than simulate a recoverable domain refusal"
)]
fn reopen_after(sql: &str, first: u64, second: u64, inline: bool) -> Result<HostStore, CellError> {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("cell.sqlite");
    let mut store = HostStore::open(&path, model(), StoreOptions::default()).expect("opens");
    store.commit(&batch(1, first)).expect("first");
    store.commit(&batch(2, second)).expect("second");
    let record = serde_json::to_string(&store.export_record(2).expect("read").expect("record"))
        .expect("text");
    drop(store);
    let raw = rusqlite::Connection::open(&path).expect("raw open");
    if inline {
        raw.execute(
            "UPDATE _norn_export_journal SET record = ?1 WHERE commit_seq = 2",
            [record],
        )
        .expect("inline");
    }
    assert_eq!(raw.execute(sql, []).expect("tampers"), 1);
    drop(raw);
    HostStore::open(&path, model(), StoreOptions::default())
}

#[test]
fn out_of_band_ledger_and_receipt_edits_are_refused_on_reopen() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(8),
        &(1u64..10, 1u64..10, 3u32..100_000, 0u64..20),
        |(first, second, forged, event)| {
            let tamper = |sql: &str| reopen_after(sql, first, second, false);
            let delete = "DELETE FROM _norn_receipt WHERE commit_seq = 2";
            assert!(
                matches!(tamper(delete),Err(CellError::LedgerCorrupt{seq:2,reason}) if reason.contains("receipt row is missing"))
            );
            assert!(
                matches!(reopen_after(delete,first,second,true),Err(CellError::LedgerCorrupt{seq,reason}) if seq==first+1 && reason=="ledger events without a receipt")
            );
            let target = 1 + event % (first + second);
            let wrong = if target <= first { 2 } else { 1 };
            let replace = format!(
                r#"UPDATE _norn_ledger SET event = '{{"type":"forged"}}' WHERE seq = {target}"#
            );
            let inline = reopen_after(&replace, first, second, true);
            assert!(
                matches!(&inline, Err(CellError::LedgerCorrupt { seq, reason }) if *seq == target && reason == "entry hash does not verify"),
                "{inline:?}"
            );
            let stored = tamper(&replace);
            let expected = if target <= first {
                (target, "entry hash does not verify")
            } else {
                (2, "export journal record does not verify")
            };
            assert!(
                matches!(&stored, Err(CellError::LedgerCorrupt { seq, reason }) if (*seq, reason.as_str()) == expected),
                "{stored:?}"
            );
            for sql in [
                format!("UPDATE _norn_ledger SET commit_seq = {wrong} WHERE seq = {target}"),
                format!(
                    "UPDATE _norn_receipt SET idempotency_key = NULL WHERE commit_seq = {wrong}"
                ),
                format!("UPDATE _norn_receipt SET commit_seq = {forged} WHERE commit_seq = 2"),
            ] {
                assert!(
                    matches!(tamper(&sql), Err(CellError::LedgerCorrupt { .. })),
                    "{sql}"
                );
            }
            assert!(matches!(
                tamper(
                    r#"INSERT INTO _norn_ledger (seq,commit_seq,world,event,prev_hash,hash) VALUES (0,1,'main','{"type":"orphan"}','unused','unused')"#
                ),
                Err(CellError::LedgerCorrupt { seq: 0, .. })
            ));
            for number in [1, u64::from(forged), 9_007_199_254_740_993] {
                assert!(tamper(&format!("INSERT INTO _norn_receipt SELECT -{number},world,NULL,request_hash,receipt,receipt_hash FROM _norn_receipt WHERE commit_seq = 1")).is_err());
            }
            Ok(())
        },
    );
}

#[test]
#[rustfmt::skip]
fn the_ledger_verifies_incrementally_from_a_checkpoint() {
    norn_testkit::check_property(&norn_testkit::Settings::new(file!()).cases(6), &(1u64..10, 1u64..10, 1u64..10), |(prefix,middle,last)| {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cell.sqlite");
        let mut store = HostStore::open(&path, model(), StoreOptions::default()).expect("opens");
        assert_eq!(store.verified_head().expect("verifies"), LedgerHead::genesis());
        store.commit(&batch(1, prefix)).expect("commits");
        let checkpoint = store.read().verify_ledger().expect("checkpoint");
        assert_eq!(store.verified_head().expect("head"), checkpoint);
        for (round, size) in [(2, middle), (3, last)] { store.commit(&batch(round, size)).expect("commit"); }
        let full = store.read().verify_ledger().expect("full ledger");
        assert_eq!((full.seq, full.commits), (prefix + middle + last, 3));
        for valid in [&checkpoint, &full, &LedgerHead::genesis()] { assert_eq!(store.read().verify_ledger_from(valid).expect("suffix"), full); }
        assert_eq!(store.verified_head().expect("head"), full);
        for forged in [LedgerHead { hash: "0".repeat(64), ..checkpoint.clone() }, LedgerHead { commits: 2, ..checkpoint.clone() },
            LedgerHead { seq: full.seq + 1, ..full }, LedgerHead { seq: 0, commits: 1, ..LedgerHead::genesis() }] {
            assert!(matches!(store.read().verify_ledger_from(&forged), Err(CellError::LedgerCorrupt { .. })));
        }
        let mut quiet = HostStore::open_in_memory(model()).expect("opens");
        quiet.commit(&batch(1, 0)).expect("commits");
        let empty = quiet.read().verify_ledger().expect("verifies");
        assert_eq!((empty.seq, empty.commits), (0, 1));
        quiet.commit(&batch(2, 2)).expect("commits");
        assert_eq!(quiet.read().verify_ledger_from(&empty).expect("suffix"), quiet.read().verify_ledger().expect("full"));
        let raw = rusqlite::Connection::open(&path).expect("raw open");
        raw.execute("UPDATE _norn_ledger SET event = '{\"type\":\"forged\"}' WHERE seq = ?1", [i64::try_from(prefix + middle).expect("position")]).expect("tamper");
        assert!(matches!(store.read().verify_ledger_from(&checkpoint), Err(CellError::LedgerCorrupt { seq, .. }) if seq == prefix + middle));
        raw.execute("UPDATE _norn_ledger SET hash = 'forged' WHERE seq = ?1", [i64::try_from(full.seq).expect("tail")]).expect("tamper anchor");
        assert!(matches!(store.verified_head(), Err(CellError::LedgerCorrupt { .. })));
        Ok(())
    });
}

/// A store with two committed rounds, in `dir`.
fn seeded(dir: &Path, options: StoreOptions, widths: [u64; 2]) -> HostStore {
    let identity =
        norn_cell::cell_identity::CellId::try_from("00000000000000000000000000000001".to_owned())
            .expect("fixture identity");
    let mut store = HostStore::open_bound(&dir.join("cell.sqlite"), model(), options, &identity)
        .expect("opens");
    store.commit(&batch(1, widths[0])).expect("commits");
    store.commit(&batch(2, widths[1])).expect("commits");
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
    norn_testkit::check_property(&norn_testkit::Settings::new(file!()).cases(3), &(proptest::array::uniform2(0u64..9), 200u64..251), |(widths,size)| {
        for journal_mode in [JournalMode::Delete, JournalMode::Wal] {
            let options = StoreOptions { journal_mode, cache_pages: Some(10), checkpoint_key: None };
            let reference_dir = tempfile::tempdir().expect("tempdir");
            let mut reference = seeded(reference_dir.path(), options,widths);
            let (pre, crashing) = (reference.read().dump().expect("before"), batch(3, size));
            let expected = reference.commit(&crashing).expect("reference commit");
            let (post, post_head) = (reference.read().dump().expect("after"), reference.read().verify_ledger().expect("chain"));
            assert_ne!(pre, post);
            for point in CommitPoint::ALL {
                let (dir, crash_path) = (tempfile::tempdir().expect("tempdir"), tempfile::tempdir().expect("crash image"));
                let (mut store, path, image) = (seeded(dir.path(), options,widths), dir.path().join("cell.sqlite"), crash_path.path().join("cell.sqlite"));
                let outcome = store.commit_probed(&crashing, &mut |at| {
                    if at == point { common::crash_image(&path, &image); return Err(CellError::InjectedCrash(at)); }
                    Ok(())
                });
                assert!(matches!(outcome, Err(CellError::InjectedCrash(at)) if at == point));
                let committed = point == CommitPoint::Committed;
                let state = if committed { &post } else { &pre };
                assert_eq!(&store.read().dump().expect("live"), state, "{journal_mode:?} {point:?}");
                drop(store);
                let mut recovered = HostStore::open(&image, model(), options).expect("crash image reopens");
                assert_eq!(&recovered.read().dump().expect("recovered"), state, "{journal_mode:?} {point:?}");
                assert_eq!(recovered.read().verify_ledger().expect("recovered chain") == post_head, committed);
                let retry = recovered.commit(&crashing).expect("retry");
                assert_eq!(matches!(retry, CommitOutcome::Replayed(_)), committed);
                assert_eq!(retry.receipt(), expected.receipt());
                assert_eq!(recovered.read().dump().expect("after retry"), post);
                assert_eq!(recovered.read().verify_ledger().expect("after retry"), post_head);
            }
        }
        Ok(())
    });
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

    fn open(path: &Path) -> HostStore {
        let mut snapshot = model().definitions_snapshot();
        snapshot.object_types.extend(norn_cell::kernel_record_types());
        let identity = norn_cell::cell_identity::CellId::try_from("00000000000000000000000000000002".to_owned()).expect("identity");
        let options = StoreOptions { journal_mode: JournalMode::Wal, cache_pages: Some(10), checkpoint_key: Some(norn_cell::CheckpointKey::from_bytes([9; 32])) };
        let mut store = HostStore::open_bound(path, Model::from_snapshot(&snapshot).expect("model"), options, &identity).expect("open");
        store.bind("scope", "org_demo/dev").expect("scope");
        store
    }

    fn turn(n: u64, size: u64) -> (CommitBatch, ActionCallRecord) {
        let mut input = batch(n, size);
        let record: ActionCallRecord = serde_json::from_value(json!({
            "actionId": "fixture.hire", "object": {"objectType": "hr.Employee", "key": format!("E{}", n * 1000)},
            "actor": "operator", "input": {}, "effectKind": "fire_transition", "turn": format!("turn-{n}"), "transition": "hire", "from": "offered", "to": "hired",
        })).expect("action call");
        input.writes.push(super::super::builders::put_row(ACTION_CALL_TYPE, &record.turn, record.to_values()));
        (input, record)
    }

    fn writer() {
        use norn_cell::engine::SqlEngine as _;
        let line = std::io::stdin().lock().lines().next().expect("path").expect("read");
        let (count,path)=line.split_once(' ').expect("batch width"); let width=count.parse::<u64>().expect("width"); let mut store = open(Path::new(path));
        let journal = store.conn.query_row("PRAGMA journal_mode", &[], |row| row.get::<String>(0)).expect("journal mode");
        let synchronous = store.conn.query_row("PRAGMA synchronous", &[], |row| row.get::<i64>(0)).expect("synchronous");
        for (pragma, actual, expected) in [("journal_mode", journal, "wal"), ("synchronous", synchronous.to_string(), "2")] { assert_eq!(actual, expected, "{pragma}"); }
        for n in 1..=ACKS {
            let ack = serde_json::to_string(store.commit(&turn(n, width).0).expect("commit").receipt()).expect("encode");
            writeln!(std::io::stdout().lock(), "ack {ack}").expect("ack");
        }
        assert_eq!(store.scrub_to_end(), norn_cell::ScrubStatus::Idle);
        assert_eq!(store.conn.query_row("SELECT commits FROM _norn_open_checkpoint", &[], |row| row.get::<i64>(0)).expect("durable checkpoint"), 128);
        let _commit = store.commit_probed(&turn(ACKS + 1, 200).0, &mut |point| {
            if point == CommitPoint::ReceiptWritten { writeln!(std::io::stdout().lock(), "uncommitted").expect("barrier"); loop { std::thread::park(); } }
            Ok(())
        });
    }

    #[test]
    fn sigkill_recovers_the_acknowledged_prefix() {
        use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
        if std::env::args_os().next().as_deref() == Some(std::ffi::OsStr::new(CHILD)) {return writer();}
        norn_testkit::check_property(&norn_testkit::Settings::new(file!()).cases(3), &(1u64..6), |width| {
            let dir = tempfile::tempdir().expect("directory");
            let path = dir.path().join("crash.sqlite");
            drop(open(&path));
            #[expect(clippy::disallowed_methods, reason = "the crash test must kill an isolated writer process")]
            let mut child = Command::new(std::env::current_exe().expect("test binary")).arg0(CHILD)
                .args(["--exact", "suites::recovery::sigkill::sigkill_recovers_the_acknowledged_prefix", "--nocapture"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("child process");
            writeln!(child.stdin.take().expect("input"), "{width} {}", path.display()).expect("path");
            let ((send, lines), output) = (std::sync::mpsc::channel(), std::io::BufReader::new(child.stdout.take().expect("output")));
            std::thread::spawn(move || output.lines().try_for_each(|line| send.send(line)));
            let mut acks = Vec::new();
            loop {
                match lines.recv_timeout(std::time::Duration::from_secs(30)) {
                    Ok(Ok(line)) if line == "uncommitted" => break child.kill().expect("SIGKILL"),
                    Ok(Ok(line)) => acks.extend(line.strip_prefix("ack ").map(str::to_owned)),
                    failure => { let (killed, reaped) = (child.kill(), child.wait()); panic!("writer never reached the barrier: {failure:?} (kill={killed:?}, wait={reaped:?})") }
                }
            }
            assert_eq!((child.wait().expect("reap").signal(), u64::try_from(acks.len()).expect("acks")), (Some(9), ACKS));
            let mut recovered = open(&path);
            assert!(recovered.scrub_pending(), "authenticated checkpoint should leave a genesis scrub");
            assert_eq!(recovered.scrub_to_end(), norn_cell::ScrubStatus::Idle);
            let mut reference = open(&dir.path().join("reference.sqlite"));
            for (n, ack) in (1..=ACKS).zip(acks) {
                let (batch, record) = turn(n, width);
                let ack: norn_cell::Receipt = serde_json::from_str(&ack).expect("receipt");
                assert_eq!(reference.commit(&batch).expect("reference commit").receipt(), &ack);
                assert!(matches!(recovered.commit(&batch).expect("replay"), CommitOutcome::Replayed(receipt) if receipt == ack));
                let row = recovered.read().object(MAIN_WORLD, ACTION_CALL_TYPE, &record.turn).expect("read").expect("record");
                assert_eq!(ActionCallRecord::from_values(&row.values), Some(record));
            }
            let conserved = |name: &str| !name.starts_with("_norn_open_checkpoint") && !name.starts_with("_norn_merkle_") && name != "_norn_link_claim_checkpoint";
            let (head, state) = (|s: &HostStore| format!("{:?}", s.read().verify_ledger().expect("chain")), |s: &HostStore| format!("{:?}", s.read().dump_filtered(conserved).expect("conserved state")));
            for (view, after, expected) in [("ledger head", head(&recovered), head(&reference)), ("conserved state", state(&recovered), state(&reference))] { assert_eq!(after, expected, "{view}"); }
            Ok(())
        });
    }
}
