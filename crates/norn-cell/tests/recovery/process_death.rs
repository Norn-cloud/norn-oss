use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;

use norn_cell::cell_identity::CellId;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CommitBatch, CommitOutcome, CommitPoint, HostStore, JournalMode, LedgerEntry, LedgerHead,
    LinkChange, MAIN_WORLD, PendingCommand, PendingTimer, Receipt, StoreOptions,
};
use serde_json::json;

use super::{batch, model, rv};

#[derive(Debug, PartialEq)]
struct State {
    dump: BTreeMap<String, Vec<String>>,
    head: LedgerHead,
    receipts: Vec<Receipt>,
    events: Vec<LedgerEntry>,
    commands: Vec<PendingCommand>,
    timers: Vec<PendingTimer>,
}

fn read(store: &HostStore) -> State {
    let reader = store.read();
    let head = reader.verify_ledger().expect("verify ledger");
    assert_eq!(store.verified_head().expect("cached head"), head);
    let check: String = store
        .conn
        .conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("integrity");
    assert_eq!(check, "ok");
    State {
        dump: reader.dump().expect("dump"),
        head,
        receipts: reader.receipts().expect("receipts"),
        events: reader.ledger(1).expect("events"),
        commands: reader.pending_commands().expect("commands"),
        timers: reader.pending_timers().expect("timers"),
    }
}

fn check_mode(store: &HostStore, mode: &str) {
    let db = &store.conn.conn;
    let journal: String = db
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("mode");
    let sync: i64 = db
        .query_row("PRAGMA synchronous", [], |row| row.get(0))
        .expect("sync");
    assert_eq!(journal, mode);
    assert_eq!(sync, 2);
}

fn warm(path: &Path, opts: StoreOptions, id: &CellId) -> HostStore {
    assert!(!path.exists());
    let mut store = HostStore::open_bound(path, model(), opts, id).expect("open fixture");
    for i in 1..=3 {
        assert!(matches!(
            store.commit(&batch(i, 3)),
            Ok(CommitOutcome::Committed(_))
        ));
    }
    store
}

fn transaction() -> CommitBatch {
    let mut tx = batch(4, 24);
    tx.facts.push(
        serde_json::from_value(json!({
            "op":"create", "objectType":"projects.Project", "key":"P4",
            "values":{"code":"P4","title":"Launch"}
        }))
        .expect("project"),
    );
    tx.links.push(LinkChange::Add {
        object_type: "projects.Project".to_owned(),
        link: "members".to_owned(),
        source: "P4".to_owned(),
        target: "E4000".to_owned(),
        target_type: None,
        values: BTreeMap::from([
            ("role".to_owned(), rv(json!("lead"))),
            ("allocation".to_owned(), rv(json!("0.50"))),
        ]),
    });
    tx
}

fn verify(mut cell: HostStore, mut control: HostStore, tx: &CommitBatch, committed: bool) {
    let before = read(&control);
    let expected = control.commit(tx).expect("commit control");
    let after = read(&control);
    assert_eq!(before.head.commits, 3);
    assert_eq!(after.head.commits, 4);
    assert_eq!(after.commands.len(), 4);
    assert_eq!(after.timers.len(), 4);
    assert_eq!(&read(&cell), if committed { &after } else { &before });
    for replay in [committed, true] {
        let retry = cell.commit(tx).expect("retry");
        assert_eq!(matches!(retry, CommitOutcome::Replayed(_)), replay);
        assert_eq!(retry.receipt(), expected.receipt());
        let prior = cell
            .read()
            .receipt_by_idempotency_key(MAIN_WORLD, "turn-4")
            .expect("lookup");
        assert_eq!(prior.as_ref(), Some(expected.receipt()));
        assert_eq!(read(&cell), after);
    }
    let next = batch(5, 3);
    assert_eq!(
        cell.commit(&next).expect("follow-up"),
        control.commit(&next).expect("control")
    );
    assert_eq!(read(&cell), read(&control));
}

#[test]
fn retry_after_reopen_matches_both_commit_outcomes() {
    let tx = transaction();
    let id = CellId::try_from("00000000000000000000000000000001".to_owned()).expect("id");
    for (journal_mode, mode, committed) in [
        (JournalMode::Wal, "wal", false),
        (JournalMode::Delete, "delete", true),
    ] {
        let dir = tempfile::tempdir().expect("recovery fixture");
        let path = dir.path().join("cell.sqlite");
        let opts = StoreOptions {
            journal_mode,
            cache_pages: Some(8),
            ..StoreOptions::default()
        };
        let mut cell = warm(&path, opts, &id);
        check_mode(&cell, mode);
        if committed {
            cell.commit(&tx).expect("commit");
        }
        drop(cell);
        let reopened = HostStore::open(&path, model(), opts).expect("reopen");
        reopened.require_cell_id(&id).expect("cell identity");
        let control = warm(&dir.path().join("control.sqlite"), opts, &id);
        verify(reopened, control, &tx, committed);
    }
}

fn signal(message: &str) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "\nNORN_CRASH {message}").expect("handshake");
    out.flush().expect("flush handshake");
}

#[test]
#[ignore = "driven by scripts/ci/crash_recovery.py"]
fn sqlite_process_death_worker() {
    let mut request = String::new();
    std::io::stdin().read_line(&mut request).expect("request");
    let points = CommitPoint::ALL.map(|point| format!("{point:?}"));
    if request.trim() == "points" {
        signal(&points.join(" "));
        return;
    }
    let parts: Vec<_> = request.split_whitespace().collect();
    let &[phase, mode, point] = parts.as_slice() else {
        panic!("invalid request")
    };
    assert!(points.iter().any(|name| name == point));
    let journal_mode = match mode {
        "wal" => JournalMode::Wal,
        "delete" => JournalMode::Delete,
        _ => panic!("invalid journal mode"),
    };
    let opts = StoreOptions {
        journal_mode,
        cache_pages: Some(8),
        ..StoreOptions::default()
    };
    let id = CellId::try_from("00000000000000000000000000000001".to_owned()).expect("id");
    let path = Path::new("cell.sqlite");
    let tx = transaction();
    match phase {
        "stop" => {
            let mut store = warm(path, opts, &id);
            check_mode(&store, mode);
            let result = store.commit_probed(&tx, &mut |at| {
                if format!("{at:?}") == point {
                    signal(&format!("ready {} {mode} {point}", std::process::id()));
                    let mut unexpected = String::new();
                    std::io::stdin()
                        .read_line(&mut unexpected)
                        .expect("wait for kill");
                    panic!("driver disconnected at {at:?}");
                }
                Ok(())
            });
            panic!("commit passed {point} without a kill: {result:?}");
        }
        "verify" => {
            assert!(path.metadata().expect("killed store disappeared").len() > 0);
            let cell = HostStore::open(path, model(), opts).expect("reopen after kill");
            cell.require_cell_id(&id).expect("cell identity");
            check_mode(&cell, mode);
            let control = warm(Path::new("control.sqlite"), opts, &id);
            verify(cell, control, &tx, point == "Committed");
            signal(&format!("verified {mode} {point}"));
        }
        _ => panic!("invalid phase"),
    }
}
