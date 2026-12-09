use std::sync::Arc;

use datafusion::arrow::array::{ArrayRef, StringArray};
use datafusion::arrow::compute::concat_batches;
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::prelude::SessionContext;
use norn_ir::v2::core::Footprint;
use norn_ir::v2::label::LabelSet;
use norn_projections::SolverConfig;
use serde_json::json;

use crate::datalog_bridge::DatalogColumnType::Text;
use crate::datalog_bridge::{DatalogBudget, DatalogOutput, DatalogRelation, evaluate_recursive};
use crate::ds_arrow_bridge::{DsBridgeError, OcelEventColumnNames, OcelRelationColumnNames};
use crate::ds_arrow_bridge::{SeriesColumnNames, SupplyColumnNames, discover_ocel_batch};
use crate::ds_arrow_bridge::{forecast_batch, label_markings, plan_from_slice};
use crate::rollup_mirror::SubscriberId as Sub;
use crate::rollup_mirror::{Aggregate, OnlineForecastSpec, ReactiveRollupMirror, RollupSpec};
use crate::snapshot_bus::{ArrowSnapshotBus, ColumnValues as V, SnapshotColumn as Col};
use crate::snapshot_bus::{SnapshotTable, as_decimal128_slice, as_f64_slice, as_i64_slice};
use crate::snapshot_bus::{as_str_iter, label_flows_to};

const COSTS: &str = "100,250,300,400,500,600,999";
const REACH: &str = "reach(A, B) :- bom(A, B).\nreach(A, C) :- reach(A, B), bom(B, C).";
const BUDGET: DatalogBudget = DatalogBudget::new(64, 64);

fn level(level: u8) -> LabelSet {
    serde_json::from_value(json!({"level": level, "bits": 0, "localOnly": false})).unwrap()
}

fn fp(alias: &str, props: &[&str]) -> Footprint {
    let path = |p| json!({"alias": alias, "property": p});
    let reads: Vec<_> = props.iter().map(path).collect();
    serde_json::from_value(json!({ "reads": reads })).unwrap()
}

fn table(spec: &str) -> SnapshotTable {
    let mut words = spec.split(' ');
    let alias = words.next().unwrap();
    let column = |word: &str| {
        let (head, values) = word.split_once('=').unwrap();
        let [name, label, kind] = head.split(':').collect::<Vec<_>>()[..] else {
            panic!()
        };
        let cells = values.split(',');
        let values = match kind {
            "t" => V::Text(cells.map(|cell| Some(cell.to_owned())).collect()),
            "i" => V::Int(cells.map(|cell| cell.parse().ok()).collect()),
            "f" => V::Float(cells.map(|cell| cell.parse().ok()).collect()),
            _ => V::Decimal {
                precision: 10,
                scale: 2,
                values: cells.map(|cell| cell.parse().ok()).collect(),
            },
        };
        Col::new(name, level(label.parse().unwrap()), values)
    };
    SnapshotTable::new(alias, Vec::new(), words.map(column).collect())
}

fn snapshot(child: &str, costs: &str, margin: &str) -> [SnapshotTable; 2] {
    let margin = [margin; 7].join(",");
    let ids = "id:0:t=p0,p1,p2,p3,p4,p5,x";
    let mut part = table(&format!("Part {ids} cost:0:d={costs} margin:2:f={margin}"));
    part.row_labels = [0, 0, 0, 0, 0, 0, 3].map(level).to_vec();
    let edges = format!("parent:0:t=p0,p1,p2,p3,p4,p4 child:1:t=p1,p2,p3,p4,p5,{child}");
    [part, table(&format!("Bom {edges} qty:0:i=2,2,2,2,2,2"))]
}

fn demand(last: u32) -> SnapshotTable {
    let qty = format!("qty:1:d=1000,1200,1100,1300,1200,1400,1300,{last}");
    table(&format!("Demand t:0:i=0,1,2,3,4,5,6,7 {qty}"))
}

#[test]
fn bus_extracts_once_redacts_by_clearance_and_reuses_footprints() {
    let bus = ArrowSnapshotBus::new(8);
    bus.publish(1, &snapshot("x", COSTS, "0.5")).unwrap();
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
    bus.publish(2, &snapshot("p0", COSTS, "0.5")[1..]).unwrap();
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
async fn one_snapshot_feeds_closure_sql_forecast_plan_and_ocel_and_fails_closed() {
    let edges = fp("Bom", &["parent", "child"]);
    let columns = &[("ancestor", Text), ("component", Text)];
    let out = DatalogOutput {
        predicate: "reach",
        columns,
    };
    let bus = ArrowSnapshotBus::new(8);
    let [part, bom] = snapshot("x", COSTS, "0.5");
    let supply = table("Supply name:0:t=a,b cost:2:f=1,5 cap:0:f=10,90");
    let ev = table("Ev id:1:t=e1,e2,e3 act:0:t=create,approve,ship ts:0:i=0,100,400");
    let rel = table("Rel ev:0:t=e3,e1,e2 ty:0:t=order,order,order ob:0:t=o1,o1,o1");
    bus.publish(1, &[part, bom, demand(1500), supply, ev, rel])
        .unwrap();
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
    let closure_marks = label_markings(&closure.label);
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
    let plan = |reader: u8, target: u8| -> Result<_, DsBridgeError> {
        let series = bus.read(&level(reader), &fp("Demand", &["t", "qty"]))?;
        let cols = SeriesColumnNames::new("t", "qty");
        let fc = forecast_batch(&series, "Demand", cols, &Default::default(), 0.2)?;
        let sup = bus.read(&level(reader), &fp("Supply", &["name", "cost", "cap"]))?;
        let (cols, cleared) = (SupplyColumnNames::new("name", "cost", "cap"), level(target));
        let (cleared, solver) = (label_markings(&cleared), SolverConfig::default());
        plan_from_slice(&fc, &sup, "Supply", cols, &cleared, &solver)
    };
    for (reader, target, want) in [
        (0, 3, r#"Err(Withheld { table: "Demand", column: "qty" })"#),
        (1, 3, r#"Err(Withheld { table: "Supply", column: "cost" })"#),
        (2, 1, r#"Err(Columnar(MarkingNotCleared("level:2")))"#),
    ] {
        let refusal = plan(reader, target).map(|receipt| receipt.plan.status);
        assert_eq!(format!("{refusal:?}"), want);
    }
    let plan = plan(2, 2).unwrap().plan;
    let first = plan
        .decisions
        .first()
        .map(|row| (row.resource.as_str(), row.quantity));
    assert!(
        matches!(first, Some(("a", qty)) if (qty - 10.0).abs() < 1e-6),
        "{plan:?}"
    );
    assert!(plan.status == "optimal" && closure_marks.is_subset(&plan.markings));
    let events = bus
        .read(&level(1), &fp("Ev", &["id", "act", "ts"]))
        .unwrap();
    let links = bus
        .read(&level(1), &fp("Rel", &["ev", "ty", "ob"]))
        .unwrap();
    let event_cols = OcelEventColumnNames::new("Ev", "id", "act", "ts");
    let link_cols = OcelRelationColumnNames::new("Rel", "ev", "ty", "ob");
    for (target, want) in [
        (1, "Ok(Some(300))"),
        (0, r#"Err(Columnar(MarkingNotCleared("level:1")))"#),
    ] {
        let found = discover_ocel_batch(
            &events,
            &links,
            event_cols,
            link_cols,
            &label_markings(&level(target)),
        );
        let found = found.map(|log| log.directly_follows.bottleneck.map(|edge| edge.p95_ms));
        assert_eq!(format!("{found:?}"), want);
    }
    bus.publish(2, &snapshot("p0", COSTS, "0.5")[1..]).unwrap();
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

#[test]
fn mirror_wakes_only_visible_footprints_and_refreshes_caches_per_commit() {
    for (from, to) in [(0, 0), (0, 2), (2, 1), (3, 3)].map(|(from, to)| (level(from), level(to))) {
        let subset = label_markings(&from).is_subset(&label_markings(&to));
        assert_eq!(label_flows_to(&from, &to), subset);
    }
    let mut mirror = ReactiveRollupMirror::new(8);
    let [part, bom] = snapshot("x", COSTS, "0.5");
    mirror
        .publish_commit(1, &[part, bom, demand(1500)])
        .unwrap();
    let readers = [
        (1, 0, "Part", "cost"),
        (2, 1, "Bom", "child"),
        (3, 0, "Part", "margin"),
    ];
    for (id, clearance, alias, prop) in readers {
        let footprint = fp(alias, &[prop]);
        mirror
            .subscribe(Sub(id), level(clearance), footprint)
            .unwrap();
    }
    let rollup = RollupSpec::new("Part", "id", "cost", level(0));
    mirror.register_rollup("cost", rollup).unwrap();
    let spec = OnlineForecastSpec::new("Demand", ("t", "qty"), level(1), Default::default(), 0.2);
    mirror.register_forecast("demand", spec).unwrap();
    let [part, _] = snapshot("x", "150,250,300,400,500,600,999", "0.5");
    let [secret, bom] = snapshot("p0", "150,250,300,400,500,600,1", "0.9");
    for (version, table, woken, rollups, forecasts) in [
        (2, part, &[1_u64][..], &["cost"][..], &[][..]),
        (3, secret, &[][..], &[][..], &[][..]),
        (4, demand(1600), &[][..], &[][..], &["demand"][..]),
        (5, bom, &[2][..], &[][..], &[][..]),
    ] {
        let report = mirror.publish_commit(version, &[table]).unwrap();
        let invalidated: Vec<u64> = report
            .invalidations
            .iter()
            .map(|inv| inv.subscriber.0)
            .collect();
        assert_eq!(invalidated, woken);
        assert_eq!(
            (report.rollups, report.forecasts),
            (owned(rollups), owned(forecasts))
        );
    }
    let (cost, fc) = (
        mirror.rollup("cost").unwrap(),
        mirror.forecast("demand").unwrap(),
    );
    let totals = cost.latest.clone().unwrap().unwrap();
    let p0 = Aggregate {
        count: 1,
        sum: 150,
        min: 150,
        max: 150,
    };
    assert_eq!(
        (cost.refreshes, totals.groups.len(), totals.groups["p0"]),
        (2, 6, p0)
    );
    assert_eq!((fc.refreshes, fc.version), (2, Some(4)));
    let demand_marks = label_markings(&level(1));
    assert!(matches!(&fc.latest, Some(Ok(forecast)) if forecast.markings == demand_marks));
    let pending = mirror
        .pending()
        .into_iter()
        .map(|inv| (inv.subscriber.0, inv.version));
    assert_eq!(pending.collect::<Vec<_>>(), [(1, 2), (2, 5), (3, 1)]);
    for (id, through, ok) in [(1, 2, true), (1, 1, false), (2, 6, false), (2, 5, true)] {
        assert_eq!(mirror.acknowledge(Sub(id), through).is_ok(), ok);
    }
    let stale = format!("{:?}", mirror.publish_commit(5, &[]));
    assert!(
        stale.contains("StaleVersion") && mirror.pending().len() == 1,
        "{stale}"
    );
}

fn owned(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}
