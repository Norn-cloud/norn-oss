use std::sync::Arc;

use datafusion::arrow::array::{ArrayRef, StringArray};
use datafusion::arrow::{compute::concat_batches, record_batch::RecordBatch};
use datafusion::prelude::SessionContext;
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::{core::Footprint, label::LabelSet};
use norn_projections::{SolverConfig, TournamentConfig};
use serde_json::json;

use crate::datalog_bridge::{
    DatalogBudget, DatalogColumnType::Text, DatalogOutput, DatalogRelation, evaluate_recursive,
};
use crate::ds_arrow_bridge::{
    DsBridgeError, OcelEventColumnNames, OcelRelationColumnNames, SeriesColumnNames,
    SupplyColumnNames, discover_ocel_batch, forecast_batch, label_markings, plan_from_slice,
};
use crate::rollup_mirror::{
    Aggregate, OnlineForecastSpec, ReactiveRollupMirror, RollupSpec, SubscriberId as Sub,
};
use crate::snapshot_bus::{
    ArrowSnapshotBus, BusError, ColumnValues as V, SnapshotColumn as Col, SnapshotTable,
    as_decimal128_slice, as_f64_slice, as_i64_slice, as_str_iter, label_flows_to,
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

const COSTS: &str = "100,250,300,400,500,600,999";
const REACH: &str = "reach(A, B) :- bom(A, B).\nreach(A, C) :- reach(A, B), bom(B, C).";
const BUDGET: DatalogBudget = DatalogBudget::new(64, 64);

#[rustfmt::skip]
fn level(level: u8) -> LabelSet { serde_json::from_value(json!({"level": level, "bits": 0, "localOnly": false})).unwrap() }
#[rustfmt::skip]
fn fp(alias: &str, props: &[&str]) -> Footprint { serde_json::from_value(json!({ "reads": props.iter().map(|p| json!({"alias": alias, "property": p})).collect::<Vec<_>>() })).unwrap() }
#[rustfmt::skip]
fn demand(last: u32) -> SnapshotTable { table(&format!("Demand t:0:i=0,1,2,3,4,5,6,7 qty:1:d=1000,1200,1100,1300,1200,1400,1300,{last}")) }

#[rustfmt::skip]
fn table(spec: &str) -> SnapshotTable {
    let mut words = spec.split(' ');
    let alias = words.next().unwrap();
    let cols = words.map(|word| {
        let (head, values) = word.split_once('=').unwrap();
        let [name, label, kind] = head.split(':').collect::<Vec<_>>()[..] else { panic!() };
        let cells = values.split(',');
        let values = match kind {
            "t" => V::Text(cells.map(|c| Some(c.to_owned())).collect()),
            "i" => V::Int(cells.map(|c| c.parse().ok()).collect()),
            "f" => V::Float(cells.map(|c| c.parse().ok()).collect()),
            _ => V::Decimal { precision: 10, scale: 2, values: cells.map(|c| c.parse().ok()).collect() },
        };
        Col::new(name, level(label.parse().unwrap()), values)
    }).collect();
    SnapshotTable::new(alias, Vec::new(), cols)
}

#[rustfmt::skip]
fn snapshot(child: &str, costs: &str, margin: &str) -> [SnapshotTable; 2] {
    let mut part = table(&format!("Part id:0:t=p0,p1,p2,p3,p4,p5,x cost:0:d={costs} margin:2:f={}", [margin; 7].join(",")));
    part.row_labels = [0, 0, 0, 0, 0, 0, 3].map(level).to_vec();
    [part, table(&format!("Bom parent:0:t=p0,p1,p2,p3,p4,p4 child:1:t=p1,p2,p3,p4,p5,{child} qty:0:i=2,2,2,2,2,2"))]
}

#[tokio::test]
#[rustfmt::skip]
async fn oracle_one_snapshot_feeds_closure_sql_forecast_plan_and_ocel_and_fails_closed() {
    let out = DatalogOutput { predicate: "reach", columns: &[("ancestor", Text), ("component", Text)] };
    let bus = ArrowSnapshotBus::new(8);
    let [part, bom] = snapshot("x", COSTS, "0.5");
    let [supply, ev, rel] = ["Supply name:0:t=a,b cost:2:f=1,5 cap:0:f=10,90", "Ev id:1:t=e1,e2,e3 act:0:t=create,approve,ship ts:0:i=0,100,400", "Rel ev:0:t=e3,e1,e2 ty:0:t=order,order,order ob:0:t=o1,o1,o1"].map(table);
    bus.publish(1, &[part, bom, demand(1500), supply, ev, rel]).unwrap();
    let edges = fp("Bom", &["parent", "child"]);
    let dag = bus.read(&level(3), &edges).unwrap();
    let rel_in = |batch| DatalogRelation { predicate: "bom", batch, columns: &["parent", "child"], acyclic: true };
    let (batch, b) = (dag.table("Bom").unwrap(), DatalogBudget::new);
    let closure = evaluate_recursive(REACH, &[rel_in(batch)], &out, b(6,20)).unwrap();
    assert_eq!((closure.input_facts, closure.batch.num_rows(), &closure.label), (6,20, &level(1)));
    let (empty, split) = (batch.slice(0,0), [batch.slice(0,3), batch.slice(3,3)]);
    for (input, clause) in [(batch, "bom(1,2)."), (&empty, "bom(A,B) :- injected(A,B).")] {
        assert!(matches!(evaluate_recursive(&format!("injected(1,2). {clause} {REACH}"), &[rel_in(input)], &out, BUDGET), Err(crate::datalog_bridge::BridgeError::Program(e)) if e == "program defines governed input predicate `bom`"));
    }
    let filtered = r#"candidate("a","b"). reach(A,B) :- candidate(A,B), !blocked(A,B)."#;
    let blocked = DatalogRelation { predicate: "blocked", ..rel_in(&empty) };
    let allowed = evaluate_recursive(filtered, &[blocked], &out, b(1,1)).unwrap();
    assert_eq!((allowed.input_facts, allowed.batch.num_rows(), &allowed.label), (1, 1, &level(1)));
    for (program, msg) in [
        ("other(A,B) :- bom(A,B).", "program does not define output predicate `reach`"),
        ("reach(A,B) :- hidden(A,B). hidden(A,B) :- absent(A,B).", "missing governed input predicate `absent`"),
        (filtered, "missing governed input predicate `blocked`"),
        ("reach(A,A) :- bom(A).", "column count differs from arity of predicate `bom`"),
        ("reach(A) :- bom(A,B).", "column count differs from arity of predicate `reach`"),
    ] { assert!(matches!(evaluate_recursive(program, &[rel_in(&empty)], &out, BUDGET), Err(crate::datalog_bridge::BridgeError::Program(e)) if e == msg)); }
    let seeded = "enabled(1). enabled(1). unused(2). reach(A,B) :- bom(A,B), enabled(1). reach(A,C) :- reach(A,B), bom(B,C).";
    for (program, extra) in [(REACH, 0), (seeded, 3)] {
        let combined = evaluate_recursive(program, &split.each_ref().map(rel_in), &out, b(6+extra,20)).unwrap();
        assert_eq!((&combined.batch, combined.input_facts, &combined.label), (&closure.batch, 6+extra, &closure.label));
        let zero = evaluate_recursive(program, &[rel_in(&empty)], &out, b(extra,0)).unwrap();
        assert_eq!((zero.input_facts, zero.batch.num_rows(), &zero.label), (extra,0,&level(1)));
    }
    let ctx = SessionContext::new();
    closure.register(&ctx, "reach").unwrap();
    ctx.register_batch("ledger", bus.read(&level(0), &fp("Part", &["id", "cost"])).unwrap().table("Part").unwrap().clone()).unwrap();
    let batches = ctx.sql("SELECT ancestor, SUM(cost) AS rolled FROM reach JOIN ledger ON component = id GROUP BY ancestor ORDER BY ancestor").await.unwrap().collect().await.unwrap();
    assert_eq!(as_decimal128_slice(&concat_batches(&batches[0].schema(), &batches).unwrap(), "rolled").unwrap().values, (1..=5).map(|start| COSTS.split(',').take(6).skip(start).map(|v| v.parse::<i128>().unwrap()).sum::<i128>()).collect::<Vec<_>>().as_slice());
    let plan = |reader: u8, target: u8| -> Result<_, DsBridgeError> {
        let fc = forecast_batch(&bus.read(&level(reader), &fp("Demand", &["t", "qty"]))?, "Demand", SeriesColumnNames::new("t", "qty"), &TournamentConfig::default(), 0.2)?;
        let sup = bus.read(&level(reader), &fp("Supply", &["name", "cost", "cap"]))?;
        plan_from_slice(&fc, &sup, "Supply", SupplyColumnNames::new("name", "cost", "cap"), &label_markings(&level(target)), &SolverConfig::default())
    };
    for (reader, target, want) in [
        (0, 3, r#"Err(Withheld { table: "Demand", column: "qty" })"#),
        (1, 3, r#"Err(Withheld { table: "Supply", column: "cost" })"#),
        (2, 1, r#"Err(Columnar(MarkingNotCleared("level:2")))"#),
    ] { assert_eq!(format!("{:?}", plan(reader, target).map(|r| r.plan.status)), want); }
    let plan = plan(2, 2).unwrap().plan;
    assert!(matches!(plan.decisions.first().map(|r| (r.resource.as_str(), r.quantity)), Some(("a", q)) if (q - 10.0).abs() < 1e-6), "{plan:?}");
    assert!(plan.status == "optimal" && label_markings(&closure.label).is_subset(&plan.markings));
    let (events, links) = (bus.read(&level(1), &fp("Ev", &["id", "act", "ts"])).unwrap(), bus.read(&level(1), &fp("Rel", &["ev", "ty", "ob"])).unwrap());
    let (ec, lc) = (OcelEventColumnNames::new("Ev", "id", "act", "ts"), OcelRelationColumnNames::new("Rel", "ev", "ty", "ob"));
    for (target, want) in [(1, "Ok(Some(300))"), (0, r#"Err(Columnar(MarkingNotCleared("level:1")))"#)] {
        assert_eq!(format!("{:?}", discover_ocel_batch(&events, &links, ec, lc, &label_markings(&level(target))).map(|l| l.directly_follows.bottleneck.map(|e| e.p95_ms))), want);
    }
    bus.publish(2, &snapshot("p0", COSTS, "0.5")[1..]).unwrap();
    let cyclic = bus.read(&level(3), &edges).unwrap();
    let raw: ArrayRef = Arc::new(StringArray::from(vec!["a"]));
    let bare = RecordBatch::try_from_iter([("parent", Arc::clone(&raw)), ("child", raw)]).unwrap();
    for (program, batch, budget, refusal) in [
        (seeded, &empty, b(2, 0), "InputBudget { limit: 2 }"),
        (seeded, batch, b(8, 20), "InputBudget { limit: 8 }"),
        (REACH, batch, b(5, 64), "InputBudget { limit: 5 }"),
        (REACH, batch, b(64, 19), "OutputBudget { limit: 19, derived: 20 }"),
        (REACH, cyclic.table("Bom").unwrap(), BUDGET, r#"Cycle { predicate: "bom", node: "p0" }"#),
        (REACH, &bare, BUDGET, r#"Ungoverned { predicate: "bom", column: "norn.rows_label" }"#),
    ] { assert_eq!(format!("{:?}", evaluate_recursive(program, &[rel_in(batch)], &out, budget).unwrap_err()), refusal); }
}

#[test]
fn bus_extracts_once_redacts_by_clearance_and_reuses_footprints() {
    norn_testkit::assert_hegel(4, |tc| {
        use norn_testkit::hegel::generators as gs;
        let generated = tc.draw(gs::from_regex("org/b[a-z]{4,10}"));

        let bus = ArrowSnapshotBus::scoped("org/a", 8);
        bus.publish(1, &snapshot("x", COSTS, "0.5")).unwrap();
        let part = fp("Part", &["id", "cost", "margin"]);
        for (clearance, columns, rows, withheld) in [(0, 2, 6, 1), (3, 3, 7, 0)] {
            let slice = bus.read(&level(clearance), &part).unwrap();
            let batch = slice.table("Part").unwrap();
            assert_eq!(
                (
                    batch.num_columns(),
                    batch.num_rows(),
                    slice.withheld_columns.len()
                ),
                (columns, rows, withheld)
            );
            assert_eq!(
                (&slice.label, slice.scope_key.as_ref()),
                (&level(clearance), "org/a")
            );
        }
        let low = bus.read(&level(0), &part).unwrap();
        let batch = low.table("Part").unwrap();
        assert_eq!(
            (
                batch.num_columns(),
                low.clearance_digest
                    == bus
                        .read_scoped("org/a", &level(3), &part)
                        .unwrap()
                        .clearance_digest
            ),
            (2, false),
            "a cached low read never serves the high slice"
        );
        assert_eq!(
            bus.read_scoped(generated.as_str(), &level(3), &part)
                .map(|slice| slice.version),
            Err(BusError::ScopeMismatch {
                bound: "org/a".into(),
                requested: generated.as_str().into()
            })
        );
        assert_eq!(
            as_decimal128_slice(batch, "cost").unwrap().values,
            &[100, 250, 300, 400, 500, 600]
        );
        assert_eq!(
            as_str_iter(batch, "id")
                .unwrap()
                .flatten()
                .collect::<String>(),
            "p0p1p2p3p4p5"
        );
        assert!(format!("{:?}", as_f64_slice(batch, "cost")).contains("ColumnType"));
        bus.publish(2, &snapshot("p0", COSTS, "0.5")[1..]).unwrap();
        bus.read(&level(0), &part).unwrap();
        let bom = bus.read(&level(1), &fp("Bom", &["qty"])).unwrap();
        assert_eq!(
            as_i64_slice(bom.table("Bom").unwrap(), "qty").unwrap(),
            &[2; 6]
        );
        let s = bus.stats().unwrap();
        assert_eq!(
            [
                s.tables_extracted,
                s.cache_hits,
                s.cache_misses,
                s.carried_forward
            ],
            [3, 3, 3, 2]
        );
        assert_eq!(
            format!("{:?}", bus.publish(2, &[])),
            "Err(StaleVersion { published: 2, offered: 2 })"
        );
        let hop: Footprint = serde_json::from_value(
            json!({"exists": [{"alias": "Bom", "hops": ["uses"], "property": "qty"}]}),
        )
        .unwrap();
        assert!(format!("{:?}", bus.read(&level(0), &hop)).contains("HopUnsupported"));
    });
}

#[test]
fn mirror_wakes_only_visible_footprints_and_refreshes_caches_per_commit() {
    norn_testkit::assert_hegel(4, |tc| {
        use norn_testkit::hegel::generators as gs;
        let generated = tc.draw(gs::from_regex("0[.]9[0-9]{2}"));

        for (from, to) in [(0, 0), (0, 2), (2, 1), (3, 3)].map(|(f, t)| (level(f), level(t))) {
            assert_eq!(
                label_flows_to(&from, &to),
                label_markings(&from).is_subset(&label_markings(&to))
            );
        }
        let mut mirror = ReactiveRollupMirror::new(8);
        let [part, bom] = snapshot("x", COSTS, "0.5");
        mirror
            .publish_commit(1, &[part, bom, demand(1500)])
            .unwrap();
        for (id, clearance, alias, prop) in [
            (1, 0, "Part", "cost"),
            (2, 1, "Bom", "child"),
            (3, 0, "Part", "margin"),
        ] {
            mirror
                .subscribe(Sub(id), level(clearance), fp(alias, &[prop]))
                .unwrap();
        }
        mirror
            .register_rollup("cost", RollupSpec::new("Part", "id", "cost", level(0)))
            .unwrap();
        mirror
            .register_forecast(
                "demand",
                OnlineForecastSpec::new(
                    "Demand",
                    ("t", "qty"),
                    level(1),
                    TournamentConfig::default(),
                    0.2,
                ),
            )
            .unwrap();
        let [part, _] = snapshot("x", "150,250,300,400,500,600,999", "0.5");
        let [secret, bom] = snapshot("p0", "150,250,300,400,500,600,1", generated.as_str());
        for (version, tbl, woken, rollups, forecasts) in [
            (2, part, &[1_u64][..], &["cost"][..], &[][..]),
            (3, secret, &[][..], &[][..], &[][..]),
            (4, demand(1600), &[][..], &[][..], &["demand"][..]),
            (5, bom, &[2][..], &[][..], &[][..]),
        ] {
            let report = mirror.publish_commit(version, &[tbl]).unwrap();
            assert_eq!(
                report
                    .invalidations
                    .iter()
                    .map(|i| i.subscriber.0)
                    .collect::<Vec<_>>(),
                woken
            );
            assert_eq!(report.rollups, rollups);
            assert_eq!(report.forecasts, forecasts);
        }
        let (cost, fc) = (
            mirror.rollup("cost").unwrap(),
            mirror.forecast("demand").unwrap(),
        );
        let totals = cost.latest.clone().unwrap().unwrap();
        assert_eq!(
            (cost.refreshes, totals.groups.len(), totals.groups["p0"]),
            (
                2,
                6,
                Aggregate {
                    count: 1,
                    sum: 150,
                    min: 150,
                    max: 150
                }
            )
        );
        assert_eq!((fc.refreshes, fc.version), (2, Some(4)));
        assert!(matches!(&fc.latest, Some(Ok(f)) if f.markings == label_markings(&level(1))));
        assert_eq!(
            mirror
                .pending()
                .into_iter()
                .map(|i| (i.subscriber.0, i.version))
                .collect::<Vec<_>>(),
            [(1, 2), (2, 5), (3, 1)]
        );
        for (id, through, ok) in [(1, 2, true), (1, 1, false), (2, 6, false), (2, 5, true)] {
            assert_eq!(mirror.acknowledge(Sub(id), through).is_ok(), ok);
        }
        assert!(
            format!("{:?}", mirror.publish_commit(5, &[])).contains("StaleVersion")
                && mirror.pending().len() == 1
        );
    });
}

#[test]
fn views_aggregate_only_the_rows_and_columns_the_caller_is_cleared_for() {
    norn_testkit::assert_hegel(4, |tc| {
        use norn_testkit::hegel::generators as gs;
        let generated = tc.draw(gs::integers::<i128>().min_value(1).max_value(5_999));

        let mut orders = table(&format!(
            "sales.SalesOrder region:0:t=north,south,north,north,south stage:0:t=open,open,shipped,open,open amount:0:d=10000,5000,7000,{generated},2000 margin:2:d=1,1,1,1,1"
        ));
        orders.row_labels = [0, 0, 0, 3, 0].map(level).to_vec();
        let bus = ArrowSnapshotBus::new(8);
        bus.publish(1, &[orders]).unwrap();
        let (enumeration, wide) = (
            json!({ "kind": "enum", "values": ["north", "south"] }),
            json!({ "kind": "decimal", "scale": 2, "lo": "-99999999.99", "hi": "99999999.99" }),
        );
        let stage = json!({ "kind": "enum", "values": ["open", "shipped"] });
        let filter = json!({ "ruleId": "sales.open.where", "ruleVersion": "3", "params": {}, "output": { "kind": "bool" }, "slice": [{ "key": "triggerObject", "name": "order", "objectType": "sales.SalesOrder" }],
            "program": { "params": [], "body": { "result": 2, "lets": [{ "id": 0, "op": { "kind": "read", "path": { "alias": "order", "property": "stage" } }, "ty": stage }, { "id": 1, "op": { "kind": "const", "value": { "kind": "enum", "value": "open" } }, "ty": { "kind": "enum", "values": ["open"] } }, { "id": 2, "op": { "kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1 }, "ty": { "kind": "bool" } }] } } });
        let view = |measure: &str| -> norn_ir::v2::view::ViewIrV2 {
            serde_json::from_value(json!({ "viewId": "sales.open", "from": "sales.SalesOrder", "filter": filter, "groupBy": ["region"], "defaultLimit": 20, "maxLimit": 200, "orderBy": [{ "column": "total", "direction": "desc" }],
            "select": [{ "name": "region", "ty": enumeration, "value": { "kind": "field", "path": { "property": "region" } } }, { "name": "total", "ty": wide, "value": { "kind": "aggregate", "fun": "sum", "path": { "property": measure } } }, { "name": "orders", "ty": { "kind": "int", "lo": 0, "hi": 9_007_199_254_740_991_i64 }, "value": { "kind": "aggregate", "fun": "count" } }] })).unwrap()
        };
        for (clearance, limit, regions, totals, counts) in [
            (0, None, "northsouth", &[10000, 7000][..], &[1, 2][..]),
            (
                3,
                None,
                "northsouth",
                &[10000_i128.saturating_add(generated), 7000],
                &[2, 2],
            ),
            (
                3,
                Some(1),
                "north",
                &[10000_i128.saturating_add(generated)],
                &[2],
            ),
        ] {
            let rows = bus
                .query_view(&view("amount"), &level(clearance), limit)
                .unwrap();
            assert_eq!(
                as_str_iter(&rows.batch, "region")
                    .unwrap()
                    .flatten()
                    .collect::<String>(),
                regions
            );
            assert_eq!(
                (
                    as_decimal128_slice(&rows.batch, "total").unwrap().values,
                    as_i64_slice(&rows.batch, "orders").unwrap()
                ),
                (totals, counts)
            );
            assert_eq!((rows.version, rows.label), (1, level(clearance)));
        }
        for (measure, clearance, limit, refusal) in [
            (
                "amount",
                0,
                Some(0),
                ViewError::Limit { asked: 0, max: 200 },
            ),
            (
                "amount",
                0,
                Some(201),
                ViewError::Limit {
                    asked: 201,
                    max: 200,
                },
            ),
            (
                "margin",
                0,
                None,
                ViewError::Withheld(PropertyId("margin".to_owned())),
            ),
        ] {
            assert_eq!(
                bus.query_view(&view(measure), &level(clearance), limit)
                    .unwrap_err(),
                refusal
            );
        }
    });
}
