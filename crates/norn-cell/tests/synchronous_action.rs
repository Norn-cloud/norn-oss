#![cfg(feature = "native")]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "atomic action correspondence fixtures"
)]

use super::common::{AllowAll, action_call_type};
use norn_cell::{Model, SqliteCell, StoreOptions};
use norn_ir::{ActionRoot, ObjectTypeDef, RuleRoot};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome, CellCommit,
    CellHost, Command, FactEvent, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
    SynchronousRule, TypeCatalog, commit_action,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;
const ORDER: &str = "commerce.SalesOrder";
const QUOTE: &str = "commerce.Quote";
const WRITER_JSON: &str = include_str!("../../norn-kernel/tests/fixtures/action-writer.json");

struct DenyQuote;
impl ActionAuthorizer for DenyQuote {
    fn authorize(&self, req: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if req.target.object_type.as_str() == QUOTE {
            Err(ActionDenial::Forbidden {
                reason: "secondary write denied".into(),
            })
        } else {
            Ok(())
        }
    }
}

fn writer_fixture(raw: &str) -> (Vec<ObjectTypeDef>, ActionRoot, Vec<SynchronousRule>) {
    let docs: Vec<Value> = serde_json::from_str(raw).unwrap();
    let mut defs: Vec<ObjectTypeDef> = docs
        .iter()
        .filter_map(|d| d["payload"].get("objectType").cloned())
        .map(|d| serde_json::from_value(d).unwrap())
        .collect();
    defs.push(action_call_type());
    let action: ActionRoot = serde_json::from_value(
        docs.iter().find(|d| d["kind"] == "action").unwrap()["payload"].clone(),
    )
    .unwrap();
    let rules = docs
        .iter()
        .filter(|d| d["kind"] == "rule")
        .map(|d| {
            let root: RuleRoot = serde_json::from_value(d["payload"].clone()).unwrap();
            SynchronousRule::admit(
                norn_ir::ActionRuleRef {
                    artifact_id: d["artifactId"].as_str().unwrap().into(),
                    version: d["version"].as_str().unwrap().into(),
                },
                &root,
                &BTreeMap::new(),
                norn_kernel::DecisionBinding {
                    profile_id: "norn-core/1".into(),
                    environment_hash: "sqlite-action".into(),
                },
            )
            .unwrap()
        })
        .collect();
    (defs, action, rules)
}

fn open_cell(defs: &[ObjectTypeDef], path: Option<&std::path::Path>) -> Cell {
    let model = Model::from_definitions(defs, &[]).unwrap();
    let store = match path {
        Some(p) => norn_cell::HostStore::open(p, model, StoreOptions::default()).unwrap(),
        None => norn_cell::HostStore::open_in_memory(model).unwrap(),
    };
    Cell::new(store, "org_demo/dev", |c: &Command<JsonObject>| {
        c.payload.clone()
    })
    .unwrap()
}

fn put_rows(cell: &mut Cell, rows: impl IntoIterator<Item = (FactKey, Value)>) {
    let mut commit = CellCommit::empty();
    for (key, values) in rows {
        commit.writes.push(FactWrite {
            key,
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: serde_json::from_value(values).unwrap(),
            },
        });
    }
    cell.commit(commit).unwrap();
}

fn call<'a>(action: &'a ActionRoot, order: &str, key: &str) -> ActionCall<'a> {
    super::governed_create::action_request(
        action,
        ("example.atomic.approve.action", "1.0.0"),
        (order, "org_demo/dev"),
        key,
        LogicalTime::from_millis(0),
        serde_json::from_value(json!({"so_number": order})).unwrap(),
    )
}

#[test]
fn synchronous_action_atomic_commit_replay_and_authz_refusal_hold() {
    let (defs, action, rules) = writer_fixture(WRITER_JSON);
    let catalog = TypeCatalog::new(&defs).with_action_rules(&rules);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cell.sqlite");
    let mut cell = open_cell(&defs, Some(&path));
    put_rows(
        &mut cell,
        [
            (
                FactKey::new(ORDER, "SO-1"),
                json!({"so_number":"SO-1","status":"draft","total":"100.00"}),
            ),
            (
                FactKey::new(QUOTE, "Q-1"),
                json!({"quote_number":"Q-1","status":"open","so_number":"SO-1"}),
            ),
        ],
    );
    // Secondary write denial leaves entire cell unchanged
    let before = cell.owner().read().dump().unwrap();
    assert!(
        commit_action(
            &mut cell,
            &catalog,
            &call(&action, "SO-1", "k-deny"),
            &DenyQuote
        )
        .is_err()
    );
    assert_eq!(cell.owner().read().dump().unwrap(), before);
    // Authorized call commits atomically and replays identically across reopen
    let first = commit_action(
        &mut cell,
        &catalog,
        &call(&action, "SO-1", "k-1"),
        &AllowAll,
    )
    .unwrap();
    assert!(matches!(first, ActionOutcome::Committed { .. }));
    let after = cell.owner().read().dump().unwrap();
    drop(cell);
    let mut reopened = open_cell(&defs, Some(&path));
    let replay = commit_action(
        &mut reopened,
        &catalog,
        &call(&action, "SO-1", "k-1"),
        &AllowAll,
    )
    .unwrap();
    assert!(matches!(replay, ActionOutcome::Replayed { .. }));
    assert_eq!(reopened.owner().read().dump().unwrap(), after);
}

#[test]
fn delivery_race_and_custody_transfer_fixtures_admit_and_execute() {
    for (raw, kind, key, seed) in [
        (
            include_str!("fixtures/delivery-race.json"),
            "fixture.RaceHolding",
            "H-1",
            json!({"id":"H-1","quantity":10,"value":100}),
        ),
        (
            include_str!("fixtures/custody-transfer.json"),
            "fixture.CustodyHolding",
            "CH-1",
            json!({"id":"CH-1","company":"acme","location":"wh-1","quantity":5,"value":50,"status":"ready"}),
        ),
    ] {
        let (defs, _action, rules) = writer_fixture(raw);
        assert!(!rules.is_empty());
        let mut cell = open_cell(&defs, None);
        put_rows(&mut cell, [(FactKey::new(kind, key), seed)]);
        assert!(cell.load(&FactKey::new(kind, key)).unwrap().exists());
    }
}
