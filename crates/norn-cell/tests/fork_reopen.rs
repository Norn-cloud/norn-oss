#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration-test assertions"
)]

use std::collections::BTreeMap;
use std::error::Error;

use norn_cell::{CellError, HostStore, LedgerHead, MAIN_WORLD, Model, SqliteCell, StoreOptions};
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
    let mut body = store
        .read()
        .receipt_at(commit)?
        .ok_or("the fork receipt is missing")?
        .body;
    if part == "world" {
        "simulation".clone_into(&mut body.world);
    } else {
        let pin = body.fork_pin.as_mut().ok_or("the fork pin is missing")?;
        "elsewhere".clone_into(&mut pin.world);
    }
    let bytes = norn_ir::canonical::canonical_json_of(&body)?;
    let hash = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&bytes);
    rusqlite::Connection::open(&path)?.execute(
        "UPDATE _norn_receipt SET receipt = ?1, receipt_hash = ?2, world = ?3 WHERE commit_seq = ?4",
        rusqlite::params![String::from_utf8(bytes)?, hash, body.world, i64::try_from(commit)?],
    )?;
    let refusal = copy
        .read()
        .verify_ledger()
        .err()
        .ok_or_else(|| format!("the ledger check accepted a forged {part}"))?;
    drop(copy);
    assert!(matches!(
        HostStore::open(&path, model()?, StoreOptions::default()),
        Err(CellError::LedgerCorrupt { seq, .. }) if seq == commit
    ));
    Ok(refusal)
}

fn forks_answer_and_reopen(tc: &TestCase) -> Run<()> {
    let changes = || VecOf((0..4_u8, 0..1000_u16), 1..4_usize);
    let mut rows = Rows::new();
    let mut live = cell(HostStore::open_in_memory(model()?)?)?;
    write(&mut live, &mut rows, draw(tc, changes()))?;
    let before = holds(live.owner(), &rows)?;

    let mut fork_rows = rows.clone();
    let mut fork = cell(live.owner().fork("simulation", &before)?)?;
    write(&mut fork, &mut fork_rows, draw(tc, changes()))?;
    let fork_head = holds(fork.owner(), &fork_rows)?;

    let mut nested_rows = fork_rows.clone();
    let mut nested = cell(fork.owner().fork("nested", &fork_head)?)?;
    write(&mut nested, &mut nested_rows, draw(tc, changes()))?;

    for (store, rows) in [(fork.owner(), &fork_rows), (nested.owner(), &nested_rows)] {
        let head = holds(store, rows)?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("fork.sqlite");
        store.backup_to_file(&path)?;
        let reopened = HostStore::open(&path, model()?, StoreOptions::default())?;
        assert_eq!(reopened.fork_pin(), store.fork_pin());
        assert_eq!(holds(&reopened, rows)?, head);
        for (part, refusal) in [
            ("world", "fork receipt names a world other than main"),
            ("pin", "fork receipt does not match store fork pin"),
        ] {
            let expected = CellError::LedgerCorrupt {
                seq: head.commits,
                reason: refusal.to_owned(),
            };
            assert_eq!(
                forge(store, head.commits, part)?.to_string(),
                expected.to_string()
            );
        }
    }
    assert_eq!(holds(live.owner(), &rows)?, before);
    Ok(())
}

#[test]
fn a_fork_answers_with_its_own_writes_and_reopens_from_its_file() {
    assert_hegel(8, |tc| forks_answer_and_reopen(&tc).expect("the law holds"));
}
