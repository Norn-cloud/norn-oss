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
use crate::hegel_support::{Gen, OptionOf, VecOf, assert_hegel, draw, gs};

use norn_cell::test_door::TestCommit as _;
use std::collections::BTreeMap;

use norn_cell::reactive::{Change, ReactiveLimits, Registry, SliceQuery, evaluate};
use norn_cell::{CommitBatch, FactWriteRow, HostStore, MAIN_WORLD, Model};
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
fn live_rows(store: &HostStore, object_type: &str, limit: usize) -> (Vec<(String, String)>, bool) {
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

#[track_caller]
fn commit_writes(store: &mut HostStore, writes: Vec<FactWriteRow>) {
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
fn registry_matches_membership_and_partitions_distinct_slices() {
    assert_hegel(24, |tc| {
        let copies = draw(&tc, 2usize..10);
        let slices = draw(&tc, 1u32..18);
        let cap = draw(&tc, 1usize..18);
        let held = draw(&tc, VecOf(Gen(gs::booleans()), 1..30));
        let changed = draw(&tc, 0usize..32);
        let related = draw(&tc, Gen(gs::booleans()));
        let after = draw(&tc, OptionOf(Gen(gs::booleans())));
        let model = model();
        let mut registry = Registry::new(ReactiveLimits {
            max_fanout_per_commit: cap,
            ..limits()
        });
        let mut store = HostStore::open_in_memory(model.clone()).expect("store");
        let mut expected = Vec::new();
        let writes = held
            .iter()
            .enumerate()
            .map(|(i, hold)| {
                let key = format!("SO-{i}");
                if *hold {
                    expected.push(key.clone());
                }
                order(key.clone(), key, if *hold { "on_hold" } else { "draft" })
            })
            .rev()
            .collect();
        commit_writes(&mut store, writes);
        expected.sort();
        let id = format!("SO-{changed}");
        let mut affected = Vec::new();
        for limit in 1..=slices {
            let query = SliceQuery { limit, ..on_hold() };
            let key = subscribe(&mut registry, &model, query.clone());
            for _ in 1..copies {
                assert_eq!(subscribe(&mut registry, &model, query.clone()), key);
            }
            assert_eq!(registry.subscribers(&key).len(), copies);
            let result =
                evaluate(&store.read(), MAIN_WORLD, &query, &limits(), 1).expect("evaluate");
            let wanted = expected
                .iter()
                .take(usize::try_from(limit).expect("small limit"))
                .collect::<Vec<_>>();
            assert_eq!(
                result
                    .items
                    .iter()
                    .map(|item| &item.key)
                    .collect::<Vec<_>>(),
                wanted
            );
            assert!(result.complete);
            assert_eq!(result.commit_seq, 1);
            if related && (wanted.contains(&&id) || after == Some(true)) {
                affected.push(key.clone());
            }
            registry.record(&key, result);
        }
        assert_eq!(
            registry.slice_count(),
            usize::try_from(slices).expect("slice count")
        );
        let kind = if related { ORDER } else { "crm.Customer" };
        let changed = change(
            kind,
            &id,
            after.map(|hold| if hold { "on_hold" } else { "approved" }),
        );
        let invalid = registry.invalidated(&model, &[changed]);
        assert_eq!(invalid.len(), affected.len());
        assert!(affected.iter().all(|key| invalid.contains(key)));
        let plan = registry.plan(invalid);
        assert_eq!(plan.evaluate.len(), affected.len().min(cap));
        assert_eq!(plan.stale.len(), affected.len().saturating_sub(cap));
        assert!(
            affected
                .iter()
                .all(|key| plan.evaluate.contains(key) ^ plan.stale.contains(key))
        );
    });
}

fn candidate_store(status: &str, count: usize) -> HostStore {
    let mut store = HostStore::open_in_memory(model()).expect("opens");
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
    assert_hegel(24, |tc| {
        use norn_cell::reactive::{DecodeBudget, evaluate_with_budget};
        let count = draw(&tc, 1usize..32);
        let store = candidate_store("on_hold", count);
        let mut probe = DecodeBudget::new(&limits());
        let query = on_hold();
        let first =
            evaluate_with_budget(&store.read(), MAIN_WORLD, &query, &limits(), 1, &mut probe)
                .expect("measure");
        assert!(first.complete);
        assert_eq!(first.items.len(), count);
        let cost = limits()
            .max_candidate_bytes_per_commit
            .saturating_sub(probe.remaining_bytes());
        let bounded = ReactiveLimits {
            max_candidate_bytes_per_commit: cost.saturating_add(1),
            ..limits()
        };
        let mut budget = DecodeBudget::new(&bounded);
        assert_eq!(
            evaluate_with_budget(&store.read(), MAIN_WORLD, &query, &bounded, 1, &mut budget)
                .expect("first"),
            first
        );
        let second = evaluate_with_budget(
            &store.read(),
            MAIN_WORLD,
            &SliceQuery {
                limit: 2,
                ..on_hold()
            },
            &bounded,
            1,
            &mut budget,
        )
        .expect("second");
        assert!(second.items.is_empty() && !second.complete);
        assert_eq!(
            evaluate(&store.read(), MAIN_WORLD, &query, &bounded, 1).expect("fresh turn"),
            first
        );
    });
}

#[test]
fn oversized_candidate_is_refused_before_decoding() {
    assert_hegel(24, |tc| {
        use norn_cell::reactive::{BudgetedRead, DecodeBudget};
        let bytes = draw(&tc, 256u64..4096);
        let extra = draw(&tc, 1usize..55_000);
        let size = usize::try_from(bytes)
            .expect("bounded")
            .saturating_add(extra);
        let store = candidate_store(&"d".repeat(size), 1);
        let mut budget = DecodeBudget::new(&ReactiveLimits {
            max_candidate_bytes_per_commit: bytes,
            ..limits()
        });
        let read = store
            .read()
            .object_with_budget(MAIN_WORLD, ORDER, "SO-0000", &mut budget)
            .expect("bounded read");
        assert!(matches!(read, BudgetedRead::Exhausted));
        assert!(budget.remaining_bytes() > 0);
        let mut full = DecodeBudget::new(&limits());
        assert!(matches!(
            store
                .read()
                .object_with_budget(MAIN_WORLD, ORDER, "SO-0000", &mut full)
                .expect("full read"),
            BudgetedRead::Found(_)
        ));
    });
}

#[test]
fn tombstones_in_another_world_do_not_hide_root_rows() {
    assert_hegel(24, |tc| {
        let population = draw(
            &tc,
            VecOf((Gen(gs::booleans()), Gen(gs::booleans())), 1..32),
        );
        let fork = draw(&tc, "fork-[a-z0-9]{1,12}");
        let mut store = HostStore::open_in_memory(tombstone_model()).expect("opens");
        let mut main = Vec::new();
        let mut other = Vec::new();
        let mut expected = Vec::new();
        for (i, (special, deleted)) in std::iter::once((false, false))
            .chain(population)
            .enumerate()
        {
            let key = format!("node-{i:02}");
            let ty = if special {
                "test.SpecialNode"
            } else {
                "test.Node"
            };
            main.push(node_write(ty, &key));
            other.push(tombstone_write(ty, &key));
            if deleted {
                main.push(tombstone_write(ty, &key));
            } else {
                expected.push((key, ty.to_owned()));
            }
        }
        commit_writes(&mut store, main);
        store
            .commit(&CommitBatch {
                world: fork,
                ..writes_batch(other)
            })
            .expect("fork tombstones");
        assert_eq!(live_rows(&store, "test.Node", 64), (expected, true));
    });
}

#[test]
fn live_root_scans_skip_large_tombstone_history_before_budgeting() {
    assert_hegel(4, |tc| {
        let (extra, suffix) = draw(&tc, (1usize..64, "[a-z0-9]{1,60}"));
        let mut store =
            HostStore::open_in_memory(tombstone_model_with_status(true)).expect("opens");
        let history_rows = limits().max_scan.saturating_add(extra);
        let mut writes = Vec::with_capacity(history_rows * 2 + 1);
        for index in 0..history_rows {
            let key = format!("deleted-{index:04}");
            writes.push(node_write("test.Node", &key));
            writes.push(tombstone_write("test.Node", &key));
        }
        let live_key = format!("zz-{suffix}");
        let live_key = live_key.as_str();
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
    });
}
