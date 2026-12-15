#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

use super::common;
use crate::hegel_support::{TestCase, cases, draw};
use norn_cell::reactive::{
    BudgetedRead, DecodeBudget, ReactiveLimits, Registry, SliceQuery, evaluate,
};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CommitBatch, FactWriteRow, HostStore, MAIN_WORLD, Model};
use norn_ir::{ResourceLimitProfile, RuntimeValue as Value};
use serde_json::json;
use std::collections::BTreeMap;

const ORDER: &str = "commerce.SalesOrder";

fn schema<const N: usize>(defs: [serde_json::Value; N]) -> Model {
    common::model_of(&defs.map(|d| serde_json::from_value(d).expect("def")))
}
fn text(id: &str) -> serde_json::Value {
    json!({"id": id, "type": {"kind": "text"}})
}
fn order(key: &str, status: &str) -> FactWriteRow {
    super::builders::put_row(
        ORDER,
        key,
        BTreeMap::from([
            ("so_number".into(), Value::from(key)),
            ("status".into(), Value::from(status)),
        ]),
    )
}
fn commit_writes(store: &mut HostStore, writes: Vec<FactWriteRow>) {
    store
        .commit(&CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: "s".to_owned(),
            writes,
            ..CommitBatch::default()
        })
        .expect("commit");
}

#[hegel::test(cases(6))]
fn reactive_registry_budgets_and_tombstones_hold(tc: TestCase) {
    let n = draw(&tc, 2usize..6);
    let m = schema([
        json!({"name": ORDER, "properties": [text("so_number"), text("status")]}),
        json!({"name": "crm.Customer", "properties": [text("status")]}),
        json!({"name": "crm.KeyAccount", "extends": "crm.Customer"}),
    ]);
    let mut store = HostStore::open_in_memory(m.clone()).expect("store");
    let writes: Vec<_> = (0..n)
        .map(|i| order(&format!("SO-{i}"), if i % 2 == 0 { "hold" } else { "open" }))
        .collect();
    commit_writes(&mut store, writes);

    let limits = ReactiveLimits::from_profile(&ResourceLimitProfile::norn_limits_v1());
    let mut reg = Registry::new(limits);
    let q = SliceQuery {
        binding: None,
        object_type: ORDER.into(),
        filter: BTreeMap::from([("status".to_owned(), Value::from("hold"))]),
        limit: 16,
    };
    let key = reg
        .subscribe(&m, q.clone())
        .expect("key")
        .expect("admitted")
        .1;
    assert_eq!(reg.subscribers(&key).len(), 1);
    let res = evaluate(&store.read(), MAIN_WORLD, &q, &limits, 1).expect("eval");
    let expected_holds = (0..n).filter(|i| i % 2 == 0).count();
    assert_eq!(res.items.len(), expected_holds);

    // Oversized candidate is refused before decoding under tight byte budget
    let mut tight = DecodeBudget::new(&ReactiveLimits {
        max_candidate_bytes_per_commit: 4,
        ..limits
    });
    assert!(matches!(
        store
            .read()
            .object_with_budget(MAIN_WORLD, ORDER, "SO-0", &mut tight)
            .expect("read"),
        BudgetedRead::Exhausted
    ));

    // Tombstones in another world do not hide main root rows
    let tm = schema([
        json!({"name": "test.Node", "properties": []}),
        json!({"name": "norn.SystemRecord", "properties": [text("objectType"), text("key")]}),
        json!({"name": "norn.ObservedTombstone", "extends": "norn.SystemRecord"}),
    ]);
    let mut ts = HostStore::open_in_memory(tm).expect("ts");
    commit_writes(
        &mut ts,
        vec![super::builders::put_row("test.Node", "n1", BTreeMap::new())],
    );
    ts.commit(&CommitBatch {
        world: "fork-1".into(),
        scope: "s".into(),
        writes: vec![super::builders::put_row(
            "norn.ObservedTombstone",
            "test.Node/n1",
            BTreeMap::from([
                ("objectType".into(), Value::from("test.Node")),
                ("key".into(), Value::from("n1")),
            ]),
        )],
        ..CommitBatch::default()
    })
    .expect("fork tomb");
    let mut budget = DecodeBudget::new(&limits);
    let (rows, _) = ts
        .read()
        .untombstoned_root_rows_with_budget(MAIN_WORLD, "test.Node", 16, &mut budget)
        .expect("live");
    assert_eq!(rows.len(), 1);
}
