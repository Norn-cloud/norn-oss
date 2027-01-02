#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration-test assertions"
)]

use std::collections::BTreeMap;
use std::error::Error;

use crate::commit_log::kept_entries;
use norn_cell::engine::{NativeEngine, SqlEngine as _};
use norn_cell::{
    CellError, ForkPin, HostStore, LedgerHead, MAIN_WORLD, Model, SqliteCell, StoreOptions,
    adopt_fork, adopt_hosted_fork,
};
use norn_ir::RuntimeValue;
use norn_kernel::cell_host::{FactKey, FactMutation, FactVersion, FactWrite};
use norn_kernel::{CellCommit, CellHost as _, Command};
use serde_json::json;

use crate::hegel_support::{TestCase, VecOf, assert_hegel, draw};

const ITEM: &str = "fork.Item";

type Run<T> = Result<T, Box<dyn Error>>;
type Cell = SqliteCell<RuntimeValue, String, String>;
type Rows = BTreeMap<u8, u16>;

fn model() -> Run<Model> {
    let item = serde_json::from_value(json!({
        "name": ITEM, "properties": [{"id": "amount", "type": {"kind": "text"}}]
    }))?;
    Ok(Model::from_definitions(&[item], &[])?)
}

fn cell(store: HostStore) -> Run<Cell> {
    Ok(SqliteCell::new(
        store,
        "protocol/test",
        |command: &Command<String>| command.payload.clone(),
    )?)
}

fn write(cell: &mut Cell, rows: &mut Rows, changes: Vec<(u8, u16)>) -> Run<()> {
    for (key, amount) in changes {
        let id = key.to_string();
        let expected = FactVersion(cell.owner().read().version(MAIN_WORLD, ITEM, &id)?);
        cell.commit(CellCommit {
            writes: vec![FactWrite {
                key: FactKey::new(ITEM, id),
                expected,
                mutation: FactMutation::Put {
                    values: [(
                        "amount".to_owned(),
                        RuntimeValue::from_json(json!(amount.to_string()))?,
                    )]
                    .into_iter()
                    .collect(),
                },
            }],
            events: vec![RuntimeValue::from_json(json!({"type": "written"}))?],
            ..CellCommit::empty()
        })?;
        rows.insert(key, amount);
    }
    Ok(())
}

fn holds(store: &HostStore, rows: &Rows) -> Run<LedgerHead> {
    for key in 0..4_u8 {
        let stored = store.read().object(MAIN_WORLD, ITEM, &key.to_string())?;
        let amount = stored
            .and_then(|record| record.values.get("amount").cloned())
            .map(serde_json::to_value)
            .transpose()?;
        assert_eq!(
            amount,
            rows.get(&key).map(|amount| json!(amount.to_string()))
        );
    }
    let head = store.verified_head()?;
    assert_eq!(store.read().verify_ledger()?, head);
    Ok(head)
}

fn forge(store: &HostStore, commit: u64, part: &str) -> Run<CellError> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("forged.sqlite");
    store.backup_to_file(&path)?;
    let copy = HostStore::open(&path, model()?, StoreOptions::default())?;
    let file = NativeEngine::open(&path, StoreOptions::default())?;
    let kept = |commit| crate::export_journal::read_record(&file, commit);
    let mut record = kept(commit)?.ok_or("the fork record is missing")?;
    let later = (commit.saturating_add(1)..=store.read().head_commit_seq()?)
        .map(|commit| kept(commit)?.ok_or_else(|| "a later record is missing".into()))
        .collect::<Run<Vec<_>>>()?;
    let body = &mut record.receipt.body;
    match (part, body.fork_pin.as_mut()) {
        ("world", _) => "simulation".clone_into(&mut body.world),
        ("pin", Some(pin)) => "elsewhere".clone_into(&mut pin.world),
        ("horizon", Some(pin)) => {
            pin.main_horizon = pin.main_horizon.checked_sub(1).ok_or("no main commit")?;
        }
        ("row", _) => body.written[0].fork_world = Some("elsewhere".to_owned()),
        ("unpinned", Some(_)) => body.fork_pin = None,
        ("base", Some(pin)) => pin.base.hash = "0".repeat(64),
        ("renamed", Some(pin)) => {
            "elsewhere".clone_into(&mut pin.world);
            for row in &mut body.written {
                row.fork_world = Some("elsewhere".to_owned());
            }
        }
        _ => return Err(format!("nothing to forge in {part}").into()),
    }
    record.batch.world.clone_from(&body.world);
    kept_entries::sealed(&mut record.receipt, &mut record.entries)?;
    kept_entries::replace_record(&file, &record)?;
    for mut next in later {
        next.previous = record.hash()?;
        let first = next.entries.first_mut().ok_or("a later event")?;
        first.prev_hash.clone_from(&record.receipt.body.ledger_head);
        kept_entries::sealed(&mut next.receipt, &mut next.entries)?;
        kept_entries::replace_record(&file, &next)?;
        record = next;
    }
    drop(file);
    let refusal = copy
        .read()
        .verify_ledger()
        .err()
        .ok_or_else(|| format!("the ledger check accepted a forged {part}"))?;
    drop(copy);
    let reopening = HostStore::open(&path, model()?, StoreOptions::default())
        .err()
        .ok_or_else(|| format!("a file with a forged {part} opened"))?;
    assert_eq!(reopening.to_string(), refusal.to_string());
    Ok(refusal)
}

fn reopens(store: &HostStore, rows: &Rows) -> Run<LedgerHead> {
    let head = holds(store, rows)?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("fork.sqlite");
    store.backup_to_file(&path)?;
    let reopened = HostStore::open(&path, model()?, StoreOptions::default())?;
    assert_eq!(reopened.fork_pin(), store.fork_pin());
    assert_eq!(holds(&reopened, rows)?, head);
    Ok(head)
}

fn adopts_only_its_own_starting_point(store: &HostStore) -> Run<()> {
    let head = store.verified_head()?;
    let right = store.fork_pin_for("adopted", &head)?;
    let wrong = right
        .main_horizon
        .checked_sub(1)
        .ok_or("no main commit to fork from")?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("adopted.sqlite");
    store.backup_to_file(&path)?;
    let engine = NativeEngine::open(&path, StoreOptions::default())?;
    let mut pin = right.clone();
    pin.main_horizon = wrong;
    assert!(matches!(
        adopt_fork(&engine, &pin),
        Err(CellError::ForkStaleBase { expected, head }) if expected == wrong && head == right.main_horizon
    ));
    let mut pin = right.clone();
    "re\u{301}vision".clone_into(&mut pin.world);
    for refused in [
        store.fork_pin_for(&pin.world, &head).map(drop),
        adopt_fork(&engine, &pin),
    ] {
        assert!(matches!(refused, Err(CellError::ForkInvalidWorld)));
    }
    adopt_fork(&engine, &right)?;
    drop(engine);
    let adopted = HostStore::open(&path, model()?, StoreOptions::default())?;
    assert_eq!(adopted.fork_pin(), Some(&right));
    Ok(())
}

fn adopted_copy(
    store: &HostStore,
    damage: impl FnOnce(&NativeEngine) -> Result<(), CellError>,
) -> Run<Result<ForkPin, CellError>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("copy.sqlite");
    store.backup_to_file(&path)?;
    let engine = NativeEngine::open(&path, StoreOptions::default())?;
    damage(&engine)?;
    Ok(adopt_hosted_fork(&engine, "hosted"))
}

fn refuses_another_end(part: &str, adopted: &Result<ForkPin, CellError>) {
    assert!(
        matches!(adopted, Err(CellError::LedgerCorrupt { reason, .. }) if reason == "the fork copy's ledger does not end at its newest receipt"),
        "{part}: {adopted:?}"
    );
}

fn adopts_the_copied_head(store: &HostStore, head: &LedgerHead) -> Run<()> {
    for (part, damage) in [
        (
            "added",
            r#"INSERT INTO "_norn_ledger" ("seq","commit_seq","world") SELECT "seq"+1,"commit_seq"+1,"world" FROM "_norn_ledger" ORDER BY "seq" DESC LIMIT 1"#,
        ),
        (
            "missing",
            r#"DELETE FROM "_norn_ledger" WHERE "seq"=(SELECT MAX("seq") FROM "_norn_ledger")"#,
        ),
    ] {
        refuses_another_end(
            part,
            &adopted_copy(store, |engine| engine.execute_batch(damage))?,
        );
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("quiet.sqlite");
    store.backup_to_file(&path)?;
    let mut quiet = cell(HostStore::open(&path, model()?, StoreOptions::default())?)?;
    quiet.commit(CellCommit::empty())?;
    let quiet_head = quiet.owner().verified_head()?;
    assert_eq!(quiet_head.commits, head.commits.saturating_add(1));
    assert_eq!((quiet_head.seq, &quiet_head.hash), (head.seq, &head.hash));
    assert_eq!(adopted_copy(quiet.owner(), |_| Ok(()))??.base, quiet_head);
    let transplanted = adopted_copy(quiet.owner(), |engine| {
        kept_entries::replace(engine, quiet_head.commits, |kept| {
            kept.receipt.body.ledger_head = "a".repeat(64);
            kept_entries::sealed(&mut kept.receipt, &mut kept.entries).expect("sealed");
        })
    })?;
    refuses_another_end("transplanted", &transplanted);
    let path = dir.path().join("hosted.sqlite");
    store.backup_to_file(&path)?;
    let engine = NativeEngine::open(&path, StoreOptions::default())?;
    let pin = adopt_hosted_fork(&engine, "hosted")?;
    assert_eq!((&pin.base, pin.main_horizon), (head, head.commits));
    assert!(adopt_hosted_fork(&engine, "hosted").is_err());
    drop(engine);
    let adopted = HostStore::open(&path, model()?, StoreOptions::default())?;
    assert_eq!(&adopted.verified_head()?, head);
    Ok(())
}

fn forks_answer_and_reopen(tc: &TestCase) -> Run<()> {
    let changes = || VecOf((0..4_u8, 0..1000_u16), 1..4_usize);
    let mut rows = Rows::new();
    let mut live = cell(HostStore::open_in_memory(model()?)?)?;
    write(&mut live, &mut rows, draw(tc, changes()))?;
    let before = holds(live.owner(), &rows)?;

    let mut fork_rows = rows.clone();
    let mut fork = cell(live.owner().fork("simulation", &before)?)?;
    write(
        &mut fork,
        &mut fork_rows,
        draw(tc, VecOf((0..4_u8, 0..1000_u16), 2..4_usize)),
    )?;
    let fork_head = holds(fork.owner(), &fork_rows)?;

    let mut nested_rows = fork_rows.clone();
    let mut nested = cell(fork.owner().fork("nested", &fork_head)?)?;
    write(&mut nested, &mut nested_rows, draw(tc, changes()))?;

    for (store, rows) in [
        (live.owner(), &rows),
        (fork.owner(), &fork_rows),
        (nested.owner(), &nested_rows),
    ] {
        let head = store.verified_head()?;
        assert_eq!(reopens(&store.fork("untouched", &head)?, rows)?, head);
        adopts_only_its_own_starting_point(store)?;
    }
    adopts_the_copied_head(live.owner(), &live.owner().verified_head()?)?;
    for (store, rows) in [(fork.owner(), &fork_rows), (nested.owner(), &nested_rows)] {
        let head = reopens(store, rows)?;
        let refused = |commit: u64, part: &str, reason: &str| -> Run<()> {
            let expected = CellError::LedgerCorrupt {
                seq: commit,
                reason: reason.to_owned(),
            };
            assert_eq!(
                forge(store, commit, part)?.to_string(),
                expected.to_string()
            );
            Ok(())
        };
        let pin = store.fork_pin().ok_or("the fork pin is missing")?;
        refused(pin.main_horizon, "row", "receipt row names another fork")?;
        for commit in [pin.main_horizon.saturating_add(1), head.commits] {
            let (other_pin, other_base) = if commit > pin.base.commits {
                let own = "fork receipt does not match store fork pin";
                (own, own)
            } else {
                (
                    "receipt row names another fork",
                    "fork receipt does not keep its fork's pin",
                )
            };
            for (part, refusal) in [
                ("world", "fork receipt names a world other than main"),
                ("pin", other_pin),
                ("base", other_base),
                ("horizon", "fork receipt left main at another commit"),
                ("row", "receipt row names another fork"),
                ("unpinned", "fork receipt is missing its fork pin"),
            ] {
                refused(commit, part, refusal)?;
            }
        }
        if pin.base.commits > pin.main_horizon {
            refused(
                pin.base.commits,
                "renamed",
                "fork receipt does not keep its fork's pin",
            )?;
        }
    }
    assert_eq!(holds(live.owner(), &rows)?, before);
    Ok(())
}

#[test]
fn a_fork_answers_with_its_own_writes_and_reopens_from_its_file() {
    assert_hegel(8, |tc| forks_answer_and_reopen(&tc).expect("the law holds"));
}

fn companion_state_stays_out_of_forks(tc: &TestCase) -> Run<()> {
    let mut live = cell(HostStore::open_in_memory(model()?)?)?;
    write(
        &mut live,
        &mut Rows::new(),
        draw(tc, VecOf((0..4_u8, 0..1000_u16), 1..3_usize)),
    )?;
    let envelope = r#"{"schema_version":"norn.companion.store/1","marker":"parent-state"}"#;
    live.owner().write_companion_envelope(envelope)?;
    assert_eq!(
        live.owner().read_companion_envelope()?.as_deref(),
        Some(envelope)
    );

    let head = live.owner().verified_head()?;
    let mut forked = live.owner().fork("simulation", &head)?;
    assert!(matches!(
        forked.read_companion_envelope(),
        Err(CellError::WorldPerformForbidden)
    ));
    assert!(matches!(
        forked.write_companion_envelope(r#"{"forged":true}"#),
        Err(CellError::WorldPerformForbidden)
    ));

    let dir = tempfile::tempdir()?;
    let fork_path = dir.path().join("fork-companion.sqlite");
    forked.backup_to_file(&fork_path)?;
    let raw = rusqlite::Connection::open(&fork_path)?;
    let count: i64 = raw.query_row(
        "SELECT COUNT(*) FROM \"_norn_companion_state\"",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(count, 0);
    drop(raw);

    let adopted_path = dir.path().join("adopted-companion.sqlite");
    live.owner().backup_to_file(&adopted_path)?;
    let pin = live.owner().fork_pin_for("adopted", &head)?;
    let engine = NativeEngine::open(&adopted_path, StoreOptions::default())?;
    adopt_fork(&engine, &pin)?;
    drop(engine);
    let raw_adopted = rusqlite::Connection::open(&adopted_path)?;
    let adopted_count: i64 = raw_adopted.query_row(
        "SELECT COUNT(*) FROM \"_norn_companion_state\"",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(adopted_count, 0);
    drop(raw_adopted);

    forked.discard_fork()?;
    assert!(matches!(
        forked.write_companion_envelope(r#"{"after_discard":true}"#),
        Err(CellError::WorldPerformForbidden)
    ));
    assert_eq!(
        live.owner().read_companion_envelope()?.as_deref(),
        Some(envelope)
    );
    Ok(())
}

#[test]
fn fork_isolates_and_scrubs_companion_state() {
    assert_hegel(4, |tc| {
        companion_state_stays_out_of_forks(&tc).expect("fork companion isolation holds");
    });
}
