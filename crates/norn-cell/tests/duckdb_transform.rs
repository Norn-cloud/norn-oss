//! VIEW-ENGINE-1: analytical engine (`DuckDB` / `DataFusion`) parity with the
//! exact interpreter over one snapshot, and refusal of unlowered plans before any read.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::needless_pass_by_value,
    missing_docs,
    reason = "VIEW-ENGINE-1 native correspondence"
)]

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use super::query_support::governed::GovernedCommit as _;
use super::transform_backend::{ENGINE, evaluate};
use crate::suites::builders::put_row;
use norn_cell::compute::Engine;
use norn_cell::compute::transform::{RowAccess, TransformResult};
use norn_cell::{CellError, CommitBatch, FactWriteRow, HostStore, LinkChange, Model};
use norn_checker::transform::{TransformPlan, admit};
use norn_ir::{ArtifactEnvelope, Decimal, ObjectTypeDef, RuntimeValue as V};
use proptest::prelude::*;
use serde_json::{Value, json};

const WORLD: &str = norn_cell::MAIN_WORLD;
const SCOPE: &str = "synthetic";
const ORDER_JSON: &str = r#"{"name":"shop.Order","properties":[{"id":"amount","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"}}},{"id":"units","type":{"kind":"integer","additivity":{"kind":"additive"}}},{"id":"placed_at","type":{"kind":"timestamp","timezone":"utc"}},{"id":"note","constraints":{"nullable":true},"type":{"kind":"text"}}],"links":[{"id":"customer","target":"shop.Customer","cardinality":{"to":"one","from":"many"}}]}"#;
const CUSTOMER_JSON: &str = r#"{"name":"shop.Customer","properties":[{"id":"region","type":{"kind":"text"}},{"id":"vip","type":{"kind":"boolean"}}]}"#;
const RANKED_NODES: &str = r#"{"order":{"op":"scan","input":"order"},"customer":{"op":"scan","input":"customer"},"joined":{"op":"join","left":"order","right":"customer","on":{"link":{"column":"id","link":"customer"}},"kind":"left","prefix":"c_"},"big":{"op":"filter","input":"joined","predicate":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":2,"lo":"-1000000.00","hi":"1000000.00"},"op":{"kind":"read","path":{"alias":"input","property":"amount"}}},{"id":1,"ty":{"kind":"decimal","scale":2,"lo":"1.00","hi":"1.00"},"op":{"kind":"const","value":{"kind":"decimal","value":"1.00"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":0,"rhs":1}},{"id":3,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":256}},"op":{"kind":"read","path":{"alias":"input","property":"note"}}},{"id":4,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":3}},{"id":5,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"if","cond":4,"then":{"lets":[{"id":6,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"unwrap","value":3}}],"result":6},"otherwise":{"lets":[{"id":7,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"const","value":{"kind":"text","value":""}}}],"result":7}}},{"id":8,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"const","value":{"kind":"text","value":"skip"}}},{"id":9,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":5,"rhs":8}},{"id":10,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":2,"rhs":9}}],"result":10}}},"regional":{"op":"project","input":"big","columns":[{"name":"id","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"read","path":{"alias":"input","property":"id"}}}],"result":0}}},{"name":"region","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":256}},"op":{"kind":"read","path":{"alias":"input","property":"c_region"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":2,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":3,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"unwrap","value":0}}],"result":3},"otherwise":{"lets":[{"id":4,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"const","value":{"kind":"text","value":"unknown"}}}],"result":4}}}],"result":2}}},{"name":"amount","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":2,"lo":"-1000000.00","hi":"1000000.00"},"op":{"kind":"read","path":{"alias":"input","property":"amount"}}}],"result":0}}},{"name":"units","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":-1000000,"hi":1000000},"op":{"kind":"read","path":{"alias":"input","property":"units"}}}],"result":0}}},{"name":"placed_at","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"input","property":"placed_at"}}}],"result":0}}},{"name":"weighted","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":2,"lo":"-1000000.00","hi":"1000000.00"},"op":{"kind":"read","path":{"alias":"input","property":"amount"}}},{"id":1,"ty":{"kind":"int","lo":-1000000,"hi":1000000},"op":{"kind":"read","path":{"alias":"input","property":"units"}}},{"id":2,"ty":{"kind":"decimal","scale":2,"lo":"-1000000000000.00","hi":"1000000000000.00"},"op":{"kind":"scaled-binary","fun":"multiply","lhs":0,"rhs":1,"scale":2,"rounding":"half_even"}},{"id":3,"ty":{"kind":"decimal","scale":2,"lo":"1.00","hi":"1.00"},"op":{"kind":"const","value":{"kind":"decimal","value":"1.00"}}},{"id":4,"ty":{"kind":"decimal","scale":2,"lo":"-1000000000001.00","hi":"1000000000001.00"},"op":{"kind":"bin","fun":"sub","lhs":2,"rhs":3}}],"result":4}}},{"name":"vip","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"bool"}},"op":{"kind":"read","path":{"alias":"input","property":"c_vip"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":3,"ty":{"kind":"bool"},"op":{"kind":"unwrap","value":0}}],"result":3},"otherwise":{"lets":[{"id":4,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":4}}}],"result":2}}}]},"weekly":{"op":"aggregate","input":"regional","groupBy":[{"column":"region"},{"column":"placed_at","grain":"week"}],"measures":[{"name":"revenue","fn":"sum","column":"amount"},{"name":"units","fn":"sum","column":"units"},{"name":"orders","fn":"count"},{"name":"vips","fn":"count_distinct","column":"vip"},{"name":"first","fn":"min","column":"placed_at"},{"name":"biggest","fn":"max","column":"amount"}]},"ranked":{"op":"window","input":"weekly","partitionBy":["region"],"orderBy":[{"column":"placed_at","direction":"asc"}],"columns":[{"name":"week_number","fn":"row_number"},{"name":"rank","fn":"rank"},{"name":"dense","fn":"dense_rank"},{"name":"to_date","fn":"running_sum","column":"revenue"},{"name":"previous","fn":"lag","column":"revenue"},{"name":"next_first","fn":"lead","column":"first","offset":2}]}}"#;
const LATEST_NODES: &str = r#"{"order":{"op":"scan","input":"order"},"customer":{"op":"scan","input":"customer"},"joined":{"op":"join","left":"order","right":"customer","on":{"link":{"column":"id","link":"customer"}},"kind":"left","prefix":"c_"},"latest":{"op":"dedupe","input":"joined","key":["c_id"],"orderBy":[{"column":"placed_at","direction":"desc"},{"column":"id","direction":"asc"}],"keep":"last"}}"#;
const BOTH_NODES: &str = r#"{"order":{"op":"scan","input":"order"},"customer":{"op":"scan","input":"customer"},"a":{"op":"project","input":"order","columns":[{"name":"id","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"read","path":{"alias":"input","property":"id"}}}],"result":0}}},{"name":"label","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":256}},"op":{"kind":"read","path":{"alias":"input","property":"note"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":2,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":3,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"unwrap","value":0}}],"result":3},"otherwise":{"lets":[{"id":4,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"const","value":{"kind":"text","value":"none"}}}],"result":4}}}],"result":2}}}]},"b":{"op":"project","input":"customer","columns":[{"name":"id","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"read","path":{"alias":"input","property":"id"}}}],"result":0}}},{"name":"label","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"read","path":{"alias":"input","property":"region"}}}],"result":0}}}]},"both":{"op":"union","inputs":["a","b"],"branch":"system"}}"#;
const BY_NOTE_NODES: &str = r#"{"order":{"op":"scan","input":"order"},"by_note":{"op":"aggregate","input":"order","groupBy":[{"column":"note"}],"measures":[{"name":"total","fn":"sum","column":"amount"},{"name":"n","fn":"count","column":"note"}]}}"#;
const KEYED_NODES: &str = r#"{"order":{"op":"scan","input":"order"},"customer":{"op":"scan","input":"customer"},"labelled":{"op":"project","input":"order","columns":[{"name":"id","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"read","path":{"alias":"input","property":"id"}}}],"result":0}}},{"name":"label","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":256}},"op":{"kind":"read","path":{"alias":"input","property":"note"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":2,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":3,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"unwrap","value":0}}],"result":3},"otherwise":{"lets":[{"id":4,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"const","value":{"kind":"text","value":"none"}}}],"result":4}}}],"result":2}}}]},"j":{"op":"join","left":"labelled","right":"customer","on":{"key":{"left":["label"],"right":"region"}},"kind":"inner","prefix":"c_"}}"#;
const LATE_NODES: &str = r#"{"order":{"op":"scan","input":"order"},"late":{"op":"aggregate","input":"order","groupBy":[{"column":"placed_at"}],"measures":[{"name":"n","fn":"count"}]}}"#;
const QTY_ORDER_JSON: &str = r#"{"name":"shop.Order","properties":[{"id":"weight","type":{"kind":"decimal","scale":3,"additivity":{"kind":"additive"},"unitSource":["weight_unit"]}},{"id":"weight_unit","type":{"kind":"enum","values":[{"value":"kg"},{"value":"lb"}]}},{"id":"price","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"},"currencySource":{"property":"currency"}}},{"id":"currency","type":{"kind":"enum","values":[{"value":"USD"},{"value":"EGP"}]}}]}"#;
const QTY_AGG_NODES: &str = r#"{"order":{"op":"scan","input":"order"},"a":{"op":"aggregate","input":"order","groupBy":[{"column":"weight_unit"},{"column":"currency"}],"measures":[{"name":"w","fn":"sum","column":"weight"},{"name":"heaviest","fn":"max","column":"weight"},{"name":"p","fn":"sum","column":"price"},{"name":"cheapest","fn":"min","column":"price"}]}}"#;
const QTY_WIN_NODES: &str = r#"{"order":{"op":"scan","input":"order"},"w":{"op":"window","input":"order","partitionBy":["weight_unit"],"orderBy":[{"column":"id","direction":"asc"}],"columns":[{"name":"to_date","fn":"running_sum","column":"weight"}]}}"#;

fn parse(raw: &str) -> Value {
    serde_json::from_str(raw).expect("json")
}
fn types_keyed(keyed: bool) -> [Value; 2] {
    let mut customer = parse(CUSTOMER_JSON);
    if keyed {
        customer["identity"] = parse(
            r#"[{"name":"region","properties":["region"],"rule":{"normalize":[{"property":"region","steps":["lowercase"]}]}}]"#,
        );
    }
    [parse(ORDER_JSON), customer]
}
fn types() -> [Value; 2] {
    types_keyed(false)
}
fn artifact(id: &str, kind: &str, dependencies: Value, payload: Value) -> ArtifactEnvelope {
    serde_json::from_value(json!({
        "irVersion": "0.1", "artifactId": id, "kind": kind, "namespace": "shop", "name": id,
        "version": "0.1.0", "lifecycle": "draft",
        "scope": {"orgId": "org_demo", "environmentId": "dev"}, "dependencies": dependencies,
        "provenance": {"source": "authoring_sdk"}, "payload": payload
    }))
    .expect("artifact")
}
fn plan_over([order, customer]: [Value; 2], output: &str, nodes: Value) -> TransformPlan {
    let entity = |object: Value| {
        let name = object["name"].as_str().expect("name").to_owned();
        artifact(
            &name,
            "entity",
            json!([]),
            json!({"entityVersion": "2.0", "objectType": object}),
        )
    };
    let pin = |id: &str| json!({"artifactId": id, "kind": "entity", "version": "0.1.0", "required": true});
    let input = |id: &str, alias: &str| json!({"artifactId": id, "kind": "entity", "version": "0.1.0", "alias": alias});
    let view = artifact(
        "shop.view",
        "derived",
        json!([pin("shop.Order"), pin("shop.Customer")]),
        json!({
            "viewVersion": "0.1", "viewId": "shop.view",
            "inputs": [input("shop.Order", "order"), input("shop.Customer", "customer")],
            "calc": {"kind": "relational", "output": output, "nodes": nodes},
            "outputSchema": {}, "maintenance": "recompute_on_read"
        }),
    );
    let pool = vec![entity(order), entity(customer), view];
    admit(&pool[2], &pool, &BTreeSet::new()).expect("admitted")
}
fn plan(output: &str, raw_nodes: &str) -> TransformPlan {
    plan_over(types(), output, parse(raw_nodes))
}
fn plans() -> Vec<TransformPlan> {
    vec![
        plan("ranked", RANKED_NODES),
        plan("latest", LATEST_NODES),
        plan("both", BOTH_NODES),
        plan("by_note", BY_NOTE_NODES),
    ]
}
fn open_store(defs: [Value; 2]) -> HostStore {
    let objects: Vec<ObjectTypeDef> = defs
        .into_iter()
        .map(|v| serde_json::from_value(v).expect("type"))
        .collect();
    let model = Model::from_definitions(&objects, &[]).expect("model");
    HostStore::open_in_memory(model).expect("store")
}
fn store() -> HostStore {
    open_store(types())
}
fn put(object_type: &str, key: &str, values: Vec<(&str, V)>) -> FactWriteRow {
    put_row(
        object_type,
        key,
        values.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
    )
}

type Order = (i64, i64, u32, u32, Option<u8>, Option<usize>);

fn load(store: &mut HostStore, customers: &[(u8, bool)], orders: &[Order]) {
    let regions = ["north", "south", "east"];
    let notes = ["skip", "gift", "rush"];
    let mut writes: Vec<_> = customers
        .iter()
        .enumerate()
        .map(|(i, (reg, vip))| {
            put(
                "shop.Customer",
                &format!("c{i}"),
                vec![
                    ("region", V::from(regions[usize::from(*reg) % 3])),
                    ("vip", V::Bool(*vip)),
                ],
            )
        })
        .collect();
    let mut links = Vec::new();
    for (i, (cents, units, day, minute, note, customer)) in orders.iter().enumerate() {
        let id = format!("o{i}");
        let sign = if *cents < 0 { "-" } else { "" };
        let amt = format!("{sign}{}.{:02}", cents.abs() / 100, cents.abs() % 100);
        let (d, h, m) = (1 + day % 28, minute / 60 % 24, minute % 60);
        let ts = format!("2026-10-{d:02}T{h:02}:{m:02}:00+02:00");
        let mut values = vec![
            ("amount", V::from(Decimal::parse(&amt).expect("amount"))),
            ("units", V::from(Decimal::from(*units))),
            ("placed_at", V::from(ts)),
        ];
        if let Some(note) = note {
            values.push(("note", V::from(notes[usize::from(*note) % 3])));
        }
        writes.push(put("shop.Order", &id, values));
        if let Some(cust) = customer.filter(|c| *c < customers.len()) {
            links.push(LinkChange::Add {
                object_type: "shop.Order".into(),
                link: "customer".into(),
                source: id,
                target: format!("c{cust}"),
                target_type: Some("shop.Customer".into()),
                values: BTreeMap::new(),
            });
        }
    }
    let batch = CommitBatch {
        world: WORLD.into(),
        scope: SCOPE.into(),
        logical_time: 1_792_972_800_000,
        writes,
        links,
        ..CommitBatch::default()
    };
    store.commit(&batch).expect("commit");
}

fn same(exact: Result<TransformResult, CellError>, engine: Result<TransformResult, CellError>) {
    let exact = exact.expect("exact");
    let mut engine = engine.expect("the analytical engine");
    assert_eq!(engine.engine, ENGINE);
    engine.engine = Engine::Cell;
    assert_eq!(exact, engine);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn duckdb_rows_and_lineage_equal_the_exact_interpreter(
        customers in prop::collection::vec((0u8..3, any::<bool>()), 0..5),
        orders in prop::collection::vec(
            (
                -500i64..50_000,
                0i64..9,
                0u32..60,
                0u32..2_880,
                prop::option::of(0u8..3),
                prop::option::of(0usize..6),
            ),
            0..24,
        ),
        hidden in prop::option::of(0usize..5),
    ) {
        let mut store = store();
        load(&mut store, &customers, &orders);
        let access = |record: &norn_cell::ObjectRecord| {
            let hide = hidden.is_some_and(|n| record.id == format!("c{n}"));
            Ok(if hide { RowAccess::Count } else { RowAccess::Read })
        };
        for plan in plans() {
            same(
                store.evaluate_transform(&plan, WORLD, SCOPE, access),
                evaluate(&store, &plan, (WORLD, SCOPE), access),
            );
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn a_normalized_key_join_refuses_the_lowering_not_the_answer(cents in 1i64..100_000) {
        let keyed = plan_over(types_keyed(true), "j", parse(KEYED_NODES));
        let mut store = open_store(types_keyed(true));
        load(&mut store, &[(0, true)], &[(cents, 1, 1, 1, None, Some(0))]);
        assert!(store.evaluate_transform(&keyed, WORLD, SCOPE, |_| Ok(RowAccess::Read)).is_ok());
        assert!(matches!(
            evaluate(&store, &keyed, (WORLD, SCOPE), |_| Ok(RowAccess::Read)),
            Err(CellError::ComputeRefused("core.compute.unsupported_engine"))
        ));
    }

    #[test]
    fn an_unsupported_plan_refuses_before_any_read(cents in 1i64..100_000) {
        let compared = plan("late", LATE_NODES);
        let mut store = store();
        load(&mut store, &[(0, true)], &[(cents, 1, 1, 1, None, Some(0))]);
        let offered = Cell::new(0_usize);
        let refused = evaluate(&store, &compared, (WORLD, SCOPE), |_| {
            offered.set(offered.get() + 1);
            Ok(RowAccess::Read)
        });
        assert!(matches!(
            refused,
            Err(CellError::ComputeRefused("core.compute.unsupported_engine"))
        ));
        assert_eq!(offered.get(), 0, "nothing was read");
        assert!(store.evaluate_transform(&compared, WORLD, SCOPE, |_| Ok(RowAccess::Read)).is_ok());
    }

    #[test]
    fn quantities_grouped_by_unit_and_currency_lower_identically(milli in 101u16..999) {
        let order = parse(QTY_ORDER_JSON);
        let [_, customer] = types();
        let grouped = plan_over([order.clone(), customer.clone()], "a", parse(QTY_AGG_NODES));
        let running = plan_over([order.clone(), customer.clone()], "w", parse(QTY_WIN_NODES));
        let mut store = open_store([order, customer]);
        let amt = |text: &str| V::Number(Decimal::parse(text).expect("decimal"));
        let ship = |key: &str, wt: &str, unit: &str, pr: &str, cur: &str| {
            put(
                "shop.Order",
                key,
                vec![
                    ("weight", amt(wt)),
                    ("weight_unit", V::from(unit)),
                    ("price", amt(pr)),
                    ("currency", V::from(cur)),
                ],
            )
        };
        let batch = CommitBatch {
            world: WORLD.into(),
            scope: SCOPE.into(),
            logical_time: 1_792_972_800_000,
            writes: vec![
                ship("o1", &format!("1.{milli}"), "kg", "10.00", "USD"),
                ship("o2", "2.250", "lb", "5.50", "EGP"),
                ship("o3", "0.750", "kg", "3.25", "USD"),
                ship("o4", "4.000", "lb", "7.00", "USD"),
            ],
            ..CommitBatch::default()
        };
        store.commit(&batch).expect("commit");
        for p in [&grouped, &running] {
            same(
                store.evaluate_transform(p, WORLD, SCOPE, |_| Ok(RowAccess::Read)),
                evaluate(&store, p, (WORLD, SCOPE), |_| Ok(RowAccess::Read)),
            );
        }
        let exact =
            store.evaluate_transform(&grouped, WORLD, SCOPE, |_| Ok(RowAccess::Read)).expect("ok");
        let kg_usd = exact
            .rows
            .iter()
            .find(|r| {
                r.values["weight_unit"] == V::from("kg") && r.values["currency"] == V::from("USD")
            })
            .expect("kg in USD");
        assert_eq!(kg_usd.values["w"], amt("2.250"));
        assert_eq!(kg_usd.values["p"], amt("13.25"));
        assert_eq!(exact.rows.len(), 3);
    }
}
