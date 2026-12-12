#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

//! the store keeps runtime values exact. A decimal column
//! stores the canonical decimal text and reads back the exact number; JSON
//! payloads (ledger events, commands, timers) are parsed exactly; and a file
//! of the previous store format is refused with a clear error, not migrated.

use super::common;

use norn_cell::test_door::TestCommit as _;
use std::collections::BTreeMap;

use norn_cell::{CellError, CommitBatch, HostStore, MAIN_WORLD, StoreOptions};
use norn_ir::{FactChange, RuntimeValue};

/// A ledger event with numbers beyond `f64`.
const EVENT: &str =
    r#"{"type":"priced","amount":9007199254740993,"rate":0.1000000000000000000000000001}"#;

fn exact(text: &str) -> RuntimeValue {
    RuntimeValue::from_json_text(text).expect("exact JSON")
}

/// A sales order line whose `unit_price` is the token `UNIT_PRICE`.
const LINE: &str = r#"{"op":"create","objectType":"commerce.SalesOrderLine","key":"SO-1/1","values":{"order_number":"SO-1","line_number":1,"unit_price":UNIT_PRICE,"currency":"EGP"}}"#;

fn line(unit_price: &str) -> FactChange {
    serde_json::from_str(&LINE.replace("UNIT_PRICE", unit_price)).expect("decodes exactly")
}

#[test]
fn a_decimal_beyond_the_engine_range_is_refused_never_rounded() {
    let mut store = HostStore::open_in_memory(common::corpus_model()).expect("opens");
    let mut values = BTreeMap::new();
    values.insert("order_number".to_owned(), RuntimeValue::from("SO-1"));
    values.insert("line_number".to_owned(), exact("1"));
    values.insert("currency".to_owned(), RuntimeValue::from("EGP"));
    values.insert(
        "unit_price".to_owned(),
        RuntimeValue::from("123456789012345678901234567890.5"),
    );
    let fact = FactChange::Create {
        object_type: norn_ir::ObjectTypeName("commerce.SalesOrderLine".to_owned()),
        key: "SO-1/1".to_owned(),
        values,
    };
    let refused = store.commit(&CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: "org_demo/dev".to_owned(),
        facts: vec![fact],
        ..CommitBatch::default()
    });
    assert!(
        matches!(
            refused,
            Err(CellError::Value(norn_ir::RuntimeValueError::Inexact { .. }))
        ),
        "{refused:?}"
    );
    assert!(
        store
            .read()
            .object(MAIN_WORLD, "commerce.SalesOrderLine", "SO-1/1")
            .expect("reads")
            .is_none()
    );
    assert_eq!(store.read().ledger(1).expect("ledger"), []);
}

#[test]
fn val_round_store_defaults_sets_and_record_members_use_the_declared_site() {
    use serde_json::json;
    let definition: norn_ir::ObjectTypeDef = serde_json::from_value(json!({
        "name":"value.Sample",
        "properties":[
            {"id":"amount","type":{"kind":"decimal","scale":2,"rounding":"half_away_from_zero"},"default":"1.005"},
            {"id":"detail","type":{"kind":"record","members":[{"id":"amount","type":{"kind":"decimal","scale":2,"rounding":"half_even"}}]},"constraints":{"nullable":true}}
        ]
    })).expect("definition");
    let model =
        norn_cell::Model::from_definitions(&[definition], &[]).expect("trusted projection fixture");
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("round.sqlite");
    let mut store = HostStore::open(&path, model.clone(), StoreOptions::default()).expect("open");
    let commit = |store: &mut HostStore, fact| {
        store.commit(&CommitBatch {
            world: MAIN_WORLD.into(),
            scope: "round/proof".into(),
            facts: vec![fact],
            ..CommitBatch::default()
        })
    };
    let create: FactChange = serde_json::from_str(r#"{"op":"create","objectType":"value.Sample","key":"one","values":{"detail":{"amount":1.005}}}"#).expect("create");
    commit(&mut store, create).expect("default and nested rounding");
    let check = |store: &HostStore, amount: &str| {
        let row = store
            .read()
            .object(MAIN_WORLD, "value.Sample", "one")
            .expect("read")
            .expect("row");
        assert_eq!(row.values["amount"], exact(amount));
        assert_eq!(row.values["detail"], exact(r#"{"amount":1}"#));
    };
    check(&store, "1.01");
    let set: FactChange = serde_json::from_str(
        r#"{"op":"set","objectType":"value.Sample","key":"one","property":"amount","value":-1.005}"#,
    )
    .expect("set");
    commit(&mut store, set).expect("set rounding");
    check(&store, "-1.01");
    store.read().verify_ledger().expect("ledger");
    drop(store);
    let store = HostStore::open(&path, model, StoreOptions::default()).expect("reopen");
    check(&store, "-1.01");
}
