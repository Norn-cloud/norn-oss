use datafusion::arrow::record_batch::RecordBatch;
use datafusion::prelude::SessionContext;
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::{core::Footprint, label::LabelSet};
use serde_json::json;

use crate::datalog_bridge::{
    DatalogBudget, DatalogColumnType::Text, DatalogOutput, DatalogRelation, evaluate_recursive,
};
use crate::snapshot_bus::{
    ArrowSnapshotBus, ColumnValues as V, SnapshotColumn as Col, SnapshotTable, as_decimal128_slice,
    as_i64_slice, as_str_iter,
};
use crate::v2_view::ViewError;

#[test]
fn recursive_reach_matches_sql_union() {
    norn_testkit::assert_hegel(16, |tc| {
        use norn_testkit::hegel::generators as gs;
        let edges = tc.draw(
            gs::btree_sets(gs::tuples!(
                gs::integers::<u8>().min_value(0).max_value(3),
                gs::integers::<u8>().min_value(0).max_value(3)
            ))
            .min_size(1)
            .max_size(11),
        );
        let parents = edges
            .iter()
            .map(|(a, _)| format!("a{a}"))
            .chain((0..4).map(|b| format!("b{b}")))
            .collect::<Vec<_>>();
        let children = edges
            .iter()
            .map(|(_, b)| format!("b{b}"))
            .chain((0..4).map(|b| format!("c{b}")))
            .collect::<Vec<_>>();
        let bus = ArrowSnapshotBus::new(1);
        bus.publish(
            1,
            &[table(&format!(
                "Bom parent:0:t={} child:1:t={}",
                parents.join(","),
                children.join(",")
            ))],
        )
        .unwrap();
        let slice = bus
            .read(&level(1), &fp("Bom", &["parent", "child"]))
            .unwrap();
        let batch = slice.table("Bom").unwrap();
        let input = DatalogRelation {
            predicate: "bom",
            batch,
            columns: &["parent", "child"],
            acyclic: true,
        };
        let out = DatalogOutput {
            predicate: "reach",
            columns: &[("ancestor", Text), ("component", Text)],
        };
        let closure = evaluate_recursive(REACH, &[input], &out, BUDGET).unwrap();
        let sql = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let ctx = SessionContext::new();
            ctx.register_batch("bom",batch.clone()).unwrap();
            ctx.sql("SELECT parent AS ancestor, child AS component FROM bom UNION SELECT a.parent, b.child FROM bom a JOIN bom b ON a.child = b.parent").await.unwrap().collect().await.unwrap()
        });
        let pairs = |batch: &RecordBatch| {
            as_str_iter(batch, "ancestor")
                .unwrap()
                .zip(as_str_iter(batch, "component").unwrap())
                .map(|(a, b)| (a.unwrap().to_owned(), b.unwrap().to_owned()))
                .collect::<Vec<_>>()
        };
        let mut expected = sql.iter().flat_map(pairs).collect::<Vec<_>>();
        let mut actual = pairs(&closure.batch);
        expected.sort();
        actual.sort();
        assert_eq!(actual, expected);
    });
}

const REACH: &str = "reach(A, B) :- bom(A, B).\nreach(A, C) :- reach(A, B), bom(B, C).";
const BUDGET: DatalogBudget = DatalogBudget::new(64, 64);

fn level(level: u8) -> LabelSet {
    serde_json::from_value(json!({"level": level, "bits": 0, "localOnly": false})).unwrap()
}
fn fp(alias: &str, props: &[&str]) -> Footprint {
    serde_json::from_value(json!({ "reads": props.iter().map(|p| json!({"alias": alias, "property": p})).collect::<Vec<_>>() })).unwrap()
}
fn table(spec: &str) -> SnapshotTable {
    let mut words = spec.split(' ');
    let alias = words.next().unwrap();
    let cols = words
        .map(|word| {
            let (head, values) = word.split_once('=').unwrap();
            let [name, label, kind] = head.split(':').collect::<Vec<_>>()[..] else {
                panic!()
            };
            let cells = values.split(',');
            let values = match kind {
                "t" => V::Text(cells.map(|c| Some(c.to_owned())).collect()),
                _ => V::Decimal {
                    precision: 10,
                    scale: 2,
                    values: cells.map(|c| c.parse().ok()).collect(),
                },
            };
            Col::new(name, level(label.parse().unwrap()), values)
        })
        .collect();
    SnapshotTable::new(alias, Vec::new(), cols)
}

#[test]
fn views_aggregate_only_the_rows_and_columns_the_caller_is_cleared_for() {
    norn_testkit::assert_hegel(16, |tc| {
        use norn_testkit::hegel::generators as gs;
        let row = gs::tuples!(
            gs::sampled_from(&["north", "south"][..]),
            gs::booleans(),
            gs::integers::<i128>().min_value(1).max_value(99_999),
            gs::sampled_from(&[0_u8, 3][..])
        );
        let rows = tc.draw(gs::vecs(row).min_size(1).max_size(6));
        let clearance = tc.draw(gs::integers::<u8>().max_value(3));
        let measure = tc.draw(gs::sampled_from(&["amount", "margin"][..]));
        type RowCell<'a> = (&'a str, bool, i128, u8);
        let column =
            |f: &dyn Fn(&RowCell<'_>) -> String| rows.iter().map(f).collect::<Vec<_>>().join(",");
        let mut orders = table(&format!(
            "sales.SalesOrder region:0:t={} stage:0:t={} amount:0:d={} margin:2:d={}",
            column(&|r| r.0.to_owned()),
            column(&|r| if r.1 { "open" } else { "shipped" }.to_owned()),
            column(&|r| r.2.to_string()),
            column(&|_| "1".to_owned()),
        ));
        orders.row_labels = rows.iter().map(|r| level(r.3)).collect();
        let bus = ArrowSnapshotBus::new(8);
        bus.publish(1, &[orders]).unwrap();
        let (enumeration, wide) = (
            json!({ "kind": "enum", "values": ["north", "south"] }),
            json!({ "kind": "decimal", "scale": 2, "lo": "-99999999.99", "hi": "99999999.99" }),
        );
        let stage = json!({ "kind": "enum", "values": ["open", "shipped"] });
        let filter = json!({ "ruleId": "sales.open.where", "ruleVersion": "3", "params": {}, "output": { "kind": "bool" }, "slice": [{ "key": "triggerObject", "name": "order", "objectType": "sales.SalesOrder" }],
            "program": { "params": [], "body": { "result": 2, "lets": [{ "id": 0, "op": { "kind": "read", "path": { "alias": "order", "property": "stage" } }, "ty": stage }, { "id": 1, "op": { "kind": "const", "value": { "kind": "enum", "value": "open" } }, "ty": { "kind": "enum", "values": ["open"] } }, { "id": 2, "op": { "kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1 }, "ty": { "kind": "bool" } }] } } });
        let view: norn_ir::v2::view::ViewIrV2 = serde_json::from_value(json!({ "viewId": "sales.open", "from": "sales.SalesOrder", "filter": filter, "groupBy": ["region"], "defaultLimit": 20, "maxLimit": 200, "orderBy": [{ "column": "total", "direction": "desc" }],
            "select": [{ "name": "region", "ty": enumeration, "value": { "kind": "field", "path": { "property": "region" } } }, { "name": "total", "ty": wide, "value": { "kind": "aggregate", "fun": "sum", "path": { "property": measure } } }, { "name": "orders", "ty": { "kind": "int", "lo": 0, "hi": 9_007_199_254_740_991_i64 }, "value": { "kind": "aggregate", "fun": "count" } }] })).unwrap();
        let answer = bus.query_view(&view, &level(clearance), None);
        if measure == "margin" && clearance < 2 {
            assert_eq!(
                answer.unwrap_err(),
                ViewError::Withheld(PropertyId(measure.to_owned()))
            );
            return;
        }
        let mut model = std::collections::BTreeMap::<String, (i128, i64)>::new();
        let visible = rows.iter().filter(|r| r.3 <= clearance);
        for (region, _, amount, _) in visible.clone().filter(|r| r.1) {
            let entry = model.entry((*region).to_owned()).or_default();
            entry.0 = entry
                .0
                .saturating_add(if measure == "amount" { *amount } else { 1 });
            entry.1 = entry.1.saturating_add(1);
        }
        let answer = answer.unwrap();
        let batch = &answer.batch;
        let totals = as_decimal128_slice(batch, "total").unwrap();
        let mut actual = as_str_iter(batch, "region")
            .unwrap()
            .map(|r| r.unwrap().to_owned())
            .zip(totals.values.iter().copied())
            .zip(as_i64_slice(batch, "orders").unwrap().iter().copied())
            .map(|((r, t), n)| (r, (t, n)))
            .collect::<Vec<_>>();
        actual.sort();
        assert_eq!(actual, model.into_iter().collect::<Vec<_>>());
        let column = if measure == "margin" { 2 } else { 0 };
        let observed = visible.map(|r| r.3).fold(column, u8::max);
        assert_eq!((answer.version, answer.label), (1, level(observed)));
    });
}
