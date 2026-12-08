use std::sync::Arc;

use datafusion::arrow::array::{ArrayRef, StringArray};
use datafusion::arrow::compute::concat_batches;
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::prelude::SessionContext;
use norn_ir::v2::core::Footprint;
use norn_ir::v2::label::LabelSet;
use serde_json::json;

use crate::datalog_bridge::DatalogColumnType::Text;
use crate::datalog_bridge::{DatalogBudget, DatalogOutput, DatalogRelation, evaluate_recursive};
use crate::snapshot_bus::SnapshotColumn as Col;
use crate::snapshot_bus::{ArrowSnapshotBus, ColumnValues, SnapshotTable};
use crate::snapshot_bus::{as_decimal128_slice, as_f64_slice, as_i64_slice, as_str_iter};

const IDS: [&str; 7] = ["p0", "p1", "p2", "p3", "p4", "p5", "x"];
const REACH: &str = "reach(A, B) :- bom(A, B).\nreach(A, C) :- reach(A, B), bom(B, C).";
const BUDGET: DatalogBudget = DatalogBudget::new(64, 64);

fn level(level: u8) -> LabelSet {
    serde_json::from_value(json!({"level": level, "bits": 0, "localOnly": false})).unwrap()
}

fn text(values: &[&str]) -> ColumnValues {
    ColumnValues::Text(values.iter().map(|v| Some((*v).to_owned())).collect())
}

fn fp(alias: &str, props: &[&str]) -> Footprint {
    let path = |p| json!({"alias": alias, "property": p});
    let reads: Vec<_> = props.iter().map(path).collect();
    serde_json::from_value(json!({ "reads": reads })).unwrap()
}

fn snapshot(child: &str) -> [SnapshotTable; 2] {
    let costs = [100, 250, 300, 400, 500, 600, 999].map(Some).to_vec();
    let cost = ColumnValues::Decimal {
        precision: 10,
        scale: 2,
        values: costs,
    };
    let parts = vec![
        Col::new("id", level(0), text(&IDS)),
        Col::new("cost", level(0), cost),
        Col::new("margin", level(2), ColumnValues::Float(vec![Some(0.5); 7])),
    ];
    let parents = text(&["p0", "p1", "p2", "p3", "p4", "p4"]);
    let children = text(&["p1", "p2", "p3", "p4", "p5", child]);
    let bom = vec![
        Col::new("parent", level(0), parents),
        Col::new("child", level(1), children),
        Col::new("qty", level(0), ColumnValues::Int(vec![Some(2); 6])),
    ];
    let row_labels = [0, 0, 0, 0, 0, 0, 3].map(level).to_vec();
    [
        SnapshotTable::new("Part", row_labels, parts),
        SnapshotTable::new("Bom", Vec::new(), bom),
    ]
}

#[test]
fn bus_extracts_once_redacts_by_clearance_and_reuses_footprints() {
    let bus = ArrowSnapshotBus::new(8);
    bus.publish(1, &snapshot("x")).unwrap();
    let part = fp("Part", &["id", "cost", "margin"]);
    for (clearance, columns, rows, withheld) in [(0, 2, 6, 1), (3, 3, 7, 0)] {
        let slice = bus.read(&level(clearance), &part).unwrap();
        let batch = slice.table("Part").unwrap();
        let gone = slice.withheld_columns.len();
        assert_eq!(
            (batch.num_columns(), batch.num_rows(), gone),
            (columns, rows, withheld)
        );
        assert_eq!(slice.label, level(clearance));
    }
    let low = bus.read(&level(0), &part).unwrap();
    let batch = low.table("Part").unwrap();
    let costs = as_decimal128_slice(batch, "cost").unwrap();
    assert_eq!(costs.values, &[100, 250, 300, 400, 500, 600]);
    let ids: String = as_str_iter(batch, "id").unwrap().flatten().collect();
    assert_eq!(ids, "p0p1p2p3p4p5");
    let wrong_type = format!("{:?}", as_f64_slice(batch, "cost"));
    assert!(wrong_type.contains("ColumnType"), "{wrong_type}");
    bus.publish(2, &snapshot("p0")[1..]).unwrap();
    bus.read(&level(0), &part).unwrap();
    let bom = bus.read(&level(1), &fp("Bom", &["qty"])).unwrap();
    let qty = as_i64_slice(bom.table("Bom").unwrap(), "qty").unwrap();
    assert_eq!(qty, &[2; 6]);
    let s = bus.stats().unwrap();
    assert_eq!([s.tables_extracted, s.cache_hits], [3, 2]);
    assert_eq!([s.cache_misses, s.carried_forward], [3, 2]);
    let stale = format!("{:?}", bus.publish(2, &[]));
    assert_eq!(stale, "Err(StaleVersion { published: 2, offered: 2 })");
    let hop = json!({"exists": [{"alias": "Bom", "hops": ["uses"], "property": "qty"}]});
    let hop: Footprint = serde_json::from_value(hop).unwrap();
    assert!(format!("{:?}", bus.read(&level(0), &hop)).contains("HopUnsupported"));
}

#[tokio::test]
async fn recursive_closure_joins_ledger_in_sql_and_fails_closed() {
    let edges = fp("Bom", &["parent", "child"]);
    let columns = &[("ancestor", Text), ("component", Text)];
    let out = DatalogOutput {
        predicate: "reach",
        columns,
    };
    let bus = ArrowSnapshotBus::new(8);
    bus.publish(1, &snapshot("x")).unwrap();
    let dag = bus.read(&level(3), &edges).unwrap();
    let rel = |batch| DatalogRelation {
        predicate: "bom",
        batch,
        columns: &["parent", "child"],
        acyclic: true,
    };
    let closure = evaluate_recursive(REACH, &[rel(dag.table("Bom").unwrap())], &out, BUDGET);
    let closure = closure.unwrap();
    assert_eq!((closure.batch.num_rows(), &closure.label), (20, &level(1)));
    let ctx = SessionContext::new();
    closure.register(&ctx, "reach").unwrap();
    let ledger = bus.read(&level(0), &fp("Part", &["id", "cost"])).unwrap();
    let part = ledger.table("Part").unwrap().clone();
    ctx.register_batch("ledger", part).unwrap();
    let sql = "SELECT ancestor, SUM(cost) AS rolled FROM reach JOIN ledger ON component = id \
               GROUP BY ancestor ORDER BY ancestor";
    let batches = ctx.sql(sql).await.unwrap().collect().await.unwrap();
    let rolled = concat_batches(&batches[0].schema(), &batches).unwrap();
    let rolled = as_decimal128_slice(&rolled, "rolled").unwrap();
    assert_eq!(rolled.values, &[2050, 1800, 1500, 1100, 600]);
    bus.publish(2, &snapshot("p0")[1..]).unwrap();
    let cyclic = bus.read(&level(3), &edges).unwrap();
    let raw: ArrayRef = Arc::new(StringArray::from(vec!["a"]));
    let bare = RecordBatch::try_from_iter([("parent", Arc::clone(&raw)), ("child", raw)]).unwrap();
    let (dag, cyc) = (dag.table("Bom").unwrap(), cyclic.table("Bom").unwrap());
    let b = DatalogBudget::new;
    let ungoverned = r#"Ungoverned { predicate: "bom", column: "norn.rows_label" }"#;
    let cases = [
        (dag, b(5, 64), "InputBudget { limit: 5 }"),
        (dag, b(64, 19), "OutputBudget { limit: 19, derived: 20 }"),
        (cyc, BUDGET, r#"Cycle { predicate: "bom", node: "p0" }"#),
        (&bare, BUDGET, ungoverned),
    ];
    for (batch, budget, refusal) in cases {
        let err = evaluate_recursive(REACH, &[rel(batch)], &out, budget).unwrap_err();
        assert_eq!(format!("{err:?}"), refusal);
    }
}
