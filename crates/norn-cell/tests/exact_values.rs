#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use super::common;
use crate::hegel_support::{assert_hegel, draw};

use norn_cell::test_door::TestCommit as _;
use std::collections::BTreeMap;

use norn_cell::{CellError, CommitBatch, HostStore, MAIN_WORLD, StoreOptions};
use norn_ir::{FactChange, RuntimeValue};

fn exact(text: &str) -> RuntimeValue {
    RuntimeValue::from_json_text(text).expect("exact JSON")
}

#[test]
fn a_decimal_beyond_the_engine_range_is_refused_never_rounded() {
    assert_hegel(16, |tc| {
        let price = draw(&tc, "-?[1-9][0-9]{29,45}\\.[1-9]");
        let mut store = HostStore::open_in_memory(common::corpus_model()).expect("opens");
        let mut values = BTreeMap::new();
        values.insert("order_number".to_owned(), RuntimeValue::from("SO-1"));
        values.insert("line_number".to_owned(), exact("1"));
        values.insert("currency".to_owned(), RuntimeValue::from("EGP"));
        values.insert("unit_price".to_owned(), RuntimeValue::from(price.as_str()));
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
    });
}

#[test]
fn rounding_at_each_declared_site_survives_reopen() {
    assert_hegel(16, |tc| {
        use serde_json::json;
        let whole = draw(&tc, 1u32..100_000);
        let definition: norn_ir::ObjectTypeDef = serde_json::from_value(json!({
            "name":"value.Sample",
            "properties":[
                {"id":"amount","type":{"kind":"decimal","scale":2,"rounding":"half_away_from_zero"},"default":format!("{whole}.005")},
                {"id":"detail","type":{"kind":"record","members":[{"id":"amount","type":{"kind":"decimal","scale":2,"rounding":"half_even"}}]},"constraints":{"nullable":true}}
            ]
        })).expect("definition");
        let model = norn_cell::Model::from_definitions(&[definition], &[])
            .expect("trusted projection fixture");
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("round.sqlite");
        let mut store =
            HostStore::open(&path, model.clone(), StoreOptions::default()).expect("open");
        let commit = |store: &mut HostStore, fact| {
            store.commit(&CommitBatch {
                world: MAIN_WORLD.into(),
                scope: "round/proof".into(),
                facts: vec![fact],
                ..CommitBatch::default()
            })
        };
        let create: FactChange = serde_json::from_str(&r#"{"op":"create","objectType":"value.Sample","key":"one","values":{"detail":{"amount":N.005}}}"#.replace("N.005",&format!("{whole}.005"))).expect("create");
        commit(&mut store, create).expect("default and nested rounding");
        let check = |store: &HostStore, amount: &str| {
            let row = store
                .read()
                .object(MAIN_WORLD, "value.Sample", "one")
                .expect("read")
                .expect("row");
            assert_eq!(row.values["amount"], exact(amount));
            assert_eq!(
                row.values["detail"],
                exact(&format!(r#"{{"amount":{whole}}}"#))
            );
        };
        check(&store, &format!("{whole}.01"));
        let set: FactChange = serde_json::from_str(
            &r#"{"op":"set","objectType":"value.Sample","key":"one","property":"amount","value":-N.005}"#.replace("N.005",&format!("{whole}.005")),
        )
        .expect("set");
        commit(&mut store, set).expect("set rounding");
        let negative = format!("-{whole}.01");
        check(&store, &negative);
        store.read().verify_ledger().expect("ledger");
        drop(store);
        let store = HostStore::open(&path, model, StoreOptions::default()).expect("reopen");
        check(&store, &negative);
    });
}
