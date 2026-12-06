#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

//! Declared read slices — changed vs unaffected slices,
//! coalescing (N identical subscriptions → one evaluation), the per-commit
//! fan-out cap, over-profile refusal, and evaluation against committed
//! state.

use super::common;

use norn_cell::test_door::TestCommit as _;
use std::collections::BTreeMap;

use norn_cell::reactive::{Change, ReactiveLimits, Registry, SliceQuery, evaluate};
use norn_cell::{CellStore, CommitBatch, FactWriteRow, MAIN_WORLD, Model};
use norn_ir::{ResourceLimitProfile, RuntimeValue as Value};
use serde_json::json;

fn model() -> Model {
    let orders = json!({"name":ORDER, "properties":[text("so_number"), text("status")]});
    let customers = json!({"name":"crm.Customer", "properties":[text("status")]});
    schema([
        orders,
        customers,
        subtype("crm.KeyAccount", "crm.Customer"),
        subtype("crm.Prospect", "crm.Customer"),
    ])
}

fn tombstone_model() -> Model {
    tombstone_model_with_status(false)
}

fn tombstone_model_with_status(status: bool) -> Model {
    let properties = if status {
        vec![json!({"id":"status", "type":{"kind":"text"}, "constraints":{"nullable":true}})]
    } else {
        vec![]
    };
    schema([
        json!({"name":"test.Node", "properties":properties}),
        subtype("test.SpecialNode", "test.Node"),
        json!({"name":"norn.SystemRecord", "properties":[text("objectType"), text("key")]}),
        subtype("norn.ObservedTombstone", "norn.SystemRecord"),
        subtype("norn.ArchivedObservedTombstone", "norn.ObservedTombstone"),
        subtype("norn.OtherSystemRecord", "norn.SystemRecord"),
    ])
}

fn schema<const N: usize>(definitions: [serde_json::Value; N]) -> Model {
    common::model_of(
        &definitions
            .map(|definition| serde_json::from_value(definition).expect("definition decodes")),
    )
}

fn text(id: &str) -> serde_json::Value {
    json!({"id": id, "type": {"kind":"text"}})
}

fn subtype(name: &str, parent: &str) -> serde_json::Value {
    json!({"name": name, "extends": parent})
}

fn node_write(object_type: &str, key: &str) -> FactWriteRow {
    super::builders::put_row(object_type.to_owned(), key.to_owned(), BTreeMap::new())
}

fn system_record_write(record_type: &str, object_type: &str, key: &str) -> FactWriteRow {
    super::builders::put_row(
        record_type.to_owned(),
        format!("{object_type}/{key}"),
        BTreeMap::from([
            ("objectType".to_owned(), Value::from(object_type)),
            ("key".to_owned(), Value::from(key)),
        ]),
    )
}

fn tombstone_write(object_type: &str, key: &str) -> FactWriteRow {
    system_record_write("norn.ObservedTombstone", object_type, key)
}

fn writes_batch(writes: Vec<FactWriteRow>) -> CommitBatch {
    CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: "s".to_owned(),
        writes,
        ..CommitBatch::default()
    }
}

fn limits() -> ReactiveLimits {
    ReactiveLimits::from_profile(&ResourceLimitProfile::norn_limits_v1())
}

#[track_caller]
fn live_rows(store: &CellStore, object_type: &str, limit: usize) -> (Vec<(String, String)>, bool) {
    let mut budget = norn_cell::reactive::DecodeBudget::new(&limits());
    store
        .read()
        .untombstoned_root_rows_with_budget(MAIN_WORLD, object_type, limit, &mut budget)
        .expect("scan live roots")
}

const ORDER: &str = "commerce.SalesOrder";

fn order(key: impl Into<String>, source: impl Into<Value>, status: &str) -> FactWriteRow {
    super::builders::put_row(
        ORDER,
        key,
        BTreeMap::from([
            ("so_number".into(), source.into()),
            ("status".into(), Value::from(status)),
        ]),
    )
}

fn orders_with_status(
    store: &mut CellStore,
    rows: impl IntoIterator<Item = (&'static str, &'static str)>,
) {
    commit_writes(
        store,
        rows.into_iter()
            .map(|(key, status)| order(key, key, status))
            .collect(),
    );
}

#[track_caller]
fn commit_writes(store: &mut CellStore, writes: Vec<FactWriteRow>) {
    store.commit(&writes_batch(writes)).expect("commit fixture");
}

fn subscribe(
    registry: &mut Registry,
    model: &Model,
    query: SliceQuery,
) -> norn_cell::reactive::QueryKey {
    registry
        .subscribe(model, query)
        .expect("key")
        .expect("admitted")
        .1
}

fn on_hold() -> SliceQuery {
    SliceQuery {
        binding: None,
        object_type: ORDER.into(),
        filter: BTreeMap::from([("status".to_owned(), Value::from("on_hold"))]),
        limit: 50,
    }
}

fn values(status: &str) -> BTreeMap<String, Value> {
    BTreeMap::from([("status".to_owned(), Value::from(status))])
}

fn change(object_type: &str, key: &str, status: Option<&str>) -> Change {
    Change {
        object_type: object_type.to_owned(),
        key: key.to_owned(),
        after: status.map(values),
    }
}

#[test]
fn a_change_entering_or_leaving_a_slice_invalidates_it_and_others_do_not() {
    let model = model();
    let mut registry = Registry::new(limits());
    let key = subscribe(&mut registry, &model, on_hold());
    registry.record(&key, result_with(&[], true));
    for (kind, id, status, expected) in [
        (ORDER, "SO-1", "on_hold", std::slice::from_ref(&key)),
        (ORDER, "SO-2", "draft", &[]),
        ("crm.Customer", "C-1", "on_hold", &[]),
    ] {
        assert_eq!(
            registry.invalidated(&model, &[change(kind, id, Some(status))]),
            expected
        );
    }

    let mut store = CellStore::open_in_memory(model.clone()).expect("opens");
    orders_with_status(&mut store, [("SO-1", "on_hold")]);
    let result = evaluate(&store.read(), MAIN_WORLD, &on_hold(), &limits(), 1).expect("evaluates");
    assert_eq!(result.items.len(), 1);
    assert!(result.complete);
    registry.record(&key, result);
    for status in [Some("approved"), None] {
        assert_eq!(
            registry.invalidated(&model, &[change(ORDER, "SO-1", status)]),
            std::slice::from_ref(&key)
        );
    }
}

#[test]
fn identical_subscriptions_coalesce_into_one_evaluation() {
    let model = model();
    let mut registry = Registry::new(limits());
    let keys: Vec<_> = (0..5)
        .map(|_| subscribe(&mut registry, &model, on_hold()))
        .collect();
    assert!(keys.windows(2).all(|pair| pair[0] == pair[1]));
    assert_eq!(registry.slice_count(), 1);
    let invalidated = registry.invalidated(&model, &[change(ORDER, "SO-1", Some("on_hold"))]);
    assert_eq!(invalidated.len(), 1, "one evaluation for five subscribers");
    assert_eq!(registry.subscribers(&invalidated[0]).len(), 5);
}

#[test]
fn the_per_commit_fan_out_is_capped() {
    let model = model();
    let mut registry = Registry::new(ReactiveLimits {
        max_fanout_per_commit: 2,
        ..limits()
    });
    for limit in 1..=5 {
        registry
            .subscribe(&model, SliceQuery { limit, ..on_hold() })
            .expect("key")
            .expect("admitted");
    }
    let plan =
        registry.plan(registry.invalidated(&model, &[change(ORDER, "SO-1", Some("on_hold"))]));
    assert_eq!(plan.evaluate.len(), 2);
    assert_eq!(plan.stale.len(), 3);
}

#[test]
fn evaluation_filters_orders_and_bounds() {
    let model = model();
    let mut store = CellStore::open_in_memory(model).expect("opens");
    orders_with_status(
        &mut store,
        [
            ("SO-3", "on_hold"),
            ("SO-1", "on_hold"),
            ("SO-2", "draft"),
            ("SO-4", "on_hold"),
        ],
    );
    let result = evaluate(
        &store.read(),
        MAIN_WORLD,
        &SliceQuery {
            binding: None,
            limit: 2,
            ..on_hold()
        },
        &limits(),
        1,
    )
    .expect("evaluates");
    let keys: Vec<&str> = result.items.iter().map(|item| item.key.as_str()).collect();
    assert_eq!(keys, ["SO-1", "SO-3"], "by key, filtered, bounded");
    assert!(result.complete);
    assert_eq!(result.commit_seq, 1);
}

fn result_with(keys: &[(&str, &str)], complete: bool) -> norn_cell::reactive::SliceResult {
    norn_cell::reactive::SliceResult {
        items: keys
            .iter()
            .map(|(object_type, key)| norn_cell::reactive::SliceItem {
                object_type: (*object_type).to_owned(),
                key: (*key).to_owned(),
                version: 1,
                values: values("on_hold"),
            })
            .collect(),
        complete,
        commit_seq: 1,
    }
}

fn candidate_store(status: &str, count: usize) -> CellStore {
    let mut store = CellStore::open_in_memory(model()).expect("opens");
    let writes = (0..count)
        .map(|index| {
            let key = format!("SO-{index:04}");
            order(key.clone(), key, status)
        })
        .collect();
    commit_writes(&mut store, writes);
    store
}

#[test]
fn candidate_budget_is_shared_across_slices_in_one_turn() {
    let store = candidate_store("on_hold", 1);
    let bounded = ReactiveLimits {
        max_candidate_bytes_per_commit: 350,
        ..limits()
    };
    let mut budget = norn_cell::reactive::DecodeBudget::new(&bounded);
    let first = norn_cell::reactive::evaluate_with_budget(
        &store.read(),
        MAIN_WORLD,
        &on_hold(),
        &bounded,
        1,
        &mut budget,
    )
    .expect("evaluates");
    assert_eq!(first.items.len(), 1);
    assert!(first.complete);
    let second = norn_cell::reactive::evaluate_with_budget(
        &store.read(),
        MAIN_WORLD,
        &SliceQuery {
            binding: None,
            limit: 2,
            ..on_hold()
        },
        &bounded,
        1,
        &mut budget,
    )
    .expect("evaluates");
    assert_eq!(second.items, []);
    assert!(
        !second.complete,
        "a second slice cannot start a fresh turn budget"
    );
    let fresh = evaluate(&store.read(), MAIN_WORLD, &on_hold(), &bounded, 1).expect("evaluates");
    assert_eq!(fresh.items.len(), 1);
}

#[test]
fn oversized_candidate_is_refused_before_decoding() {
    let store = candidate_store(&"d".repeat(50_000), 1);
    let bounded = ReactiveLimits {
        max_candidate_bytes_per_commit: 256,
        ..limits()
    };
    let mut budget = norn_cell::reactive::DecodeBudget::new(&bounded);
    let read = store
        .read()
        .object_with_budget(MAIN_WORLD, ORDER, "SO-0000", &mut budget)
        .expect("bounded read");
    assert!(matches!(read, norn_cell::reactive::BudgetedRead::Exhausted));
    assert!(budget.remaining_bytes() > 0);
}

#[test]
fn live_root_scans_skip_large_tombstone_history_before_budgeting() {
    let mut store = CellStore::open_in_memory(tombstone_model_with_status(true)).expect("opens");
    let history_rows = 10_001;
    let mut writes = Vec::with_capacity(history_rows * 2 + 1);
    for index in 0..history_rows {
        let key = format!("deleted-{index:04}");
        writes.push(node_write("test.Node", &key));
        writes.push(tombstone_write("test.Node", &key));
    }
    let live_key = "zz-live";
    writes.push(node_write("test.Node", live_key));
    commit_writes(&mut store, writes);

    let live_bytes = u64::try_from(
        live_key
            .len()
            .saturating_add("test.Node".len())
            .saturating_add(std::mem::size_of::<(String, String)>()),
    )
    .expect("row size");
    let bounded = ReactiveLimits {
        max_scan: 1,
        max_candidate_bytes_per_commit: live_bytes,
        ..limits()
    };
    let mut budget = norn_cell::reactive::DecodeBudget::new(&bounded);
    let (rows, complete) = store
        .read()
        .untombstoned_root_rows_with_budget(MAIN_WORLD, "test.Node", 1, &mut budget)
        .expect("scans visible rows");

    assert_eq!(rows, vec![(live_key.to_owned(), "test.Node".to_owned())]);
    assert!(
        complete,
        "tombstones do not consume the candidate scan bound"
    );
    assert_eq!(budget.remaining_rows(), 0);
    assert_eq!(budget.remaining_bytes(), 0);
    let mut active_budget = norn_cell::reactive::DecodeBudget::new(&bounded);
    let (active_rows, active_complete) = store
        .read()
        .active_root_rows_with_budget(MAIN_WORLD, "test.Node", 1, &mut active_budget)
        .expect("scans active live rows");
    assert_eq!(active_rows, rows);
    assert!(
        active_complete,
        "active tombstoned roots do not count toward the bound"
    );
    assert_eq!(active_budget.remaining_rows(), 0);
    assert_eq!(active_budget.remaining_bytes(), 0);
}

#[test]
fn tombstones_in_another_world_do_not_hide_root_rows() {
    let mut store = CellStore::open_in_memory(tombstone_model()).expect("opens");
    commit_writes(&mut store, vec![node_write("test.Node", "same-key")]);
    store
        .commit(&CommitBatch {
            world: "fork-1".to_owned(),
            scope: "s".to_owned(),
            writes: vec![tombstone_write("test.Node", "same-key")],
            ..CommitBatch::default()
        })
        .expect("commits fork tombstone");

    let (rows, complete) = live_rows(&store, "test.Node", 2);

    assert_eq!(rows, vec![("same-key".to_owned(), "test.Node".to_owned())]);
    assert!(complete);
}
