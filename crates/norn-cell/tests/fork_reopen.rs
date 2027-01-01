#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration-test assertions"
)]

use std::collections::BTreeMap;
use std::error::Error;

use norn_cell::engine::NativeEngine;
use norn_cell::{
    CellError, HostStore, LedgerHead, MAIN_WORLD, Model, SqliteCell, StoreOptions, adopt_fork,
    adopt_hosted_fork,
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
    let mut receipt = store
        .read()
        .receipt_at(commit)?
        .ok_or("the fork receipt is missing")?;
    let body = &mut receipt.body;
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
    let bytes = norn_ir::canonical::canonical_json_of(&receipt.body)?;
    receipt.hash = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&bytes);
    let mut journal = store.export_record(1)?.ok_or("no main export record")?;
    journal.receipt = receipt.clone();
    let seq = i64::try_from(commit)?;
    let file = rusqlite::Connection::open(&path)?;
    file.execute(
        "UPDATE _norn_receipt SET receipt = ?1, receipt_hash = ?2, world = ?3 WHERE commit_seq = ?4",
        rusqlite::params![
            String::from_utf8(bytes)?,
            receipt.hash,
            receipt.body.world,
            seq
        ],
    )?;
    file.execute(
        "UPDATE _norn_export_journal SET record = ?1, hash = ?2 WHERE commit_seq = ?3",
        rusqlite::params![String::from_utf8(journal.bytes()?)?, journal.hash()?, seq],
    )?;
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
    adopts_the_copied_head(store, &head)
}

fn adopts_the_copied_head(store: &HostStore, head: &LedgerHead) -> Run<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("hosted.sqlite");
    store.backup_to_file(&path)?;
    let engine = NativeEngine::open(&path, StoreOptions::default())?;
    for commits in 0..=head.commits {
        let hash = match store.read().receipt_at(commits)? {
            Some(receipt) => receipt.body.ledger_head,
            None => LedgerHead::genesis().hash,
        };
        let seen = LedgerHead {
            seq: 0,
            hash,
            commits,
        };
        let mut foreign = seen.clone();
        foreign.hash = "f".repeat(64);
        assert!(matches!(
            adopt_hosted_fork(&engine, "hosted", &foreign),
            Err(CellError::ForkStaleBase { .. })
        ));
        if commits == 0 {
            let pin = adopt_hosted_fork(&engine, "hosted", &seen)?;
            assert_eq!((&pin.base, pin.main_horizon), (head, head.commits));
        } else {
            assert!(adopt_hosted_fork(&engine, "hosted", &seen).is_err());
        }
    }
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
