use std::collections::{BTreeMap, BTreeSet};

use norn_projections::{self as np, ColumnarError::MarkingNotCleared, SolverConfig};
use norn_testkit::hegel::{Hegel, Settings, generators as gs};
use np::intelligence::{bench, ocel_trace as ot, scoped};
use np::{ColumnarOptimizationInput as Supply, plan_from_forecast_and_constraints as plan};
use np::{ColumnarSeriesView as Series, NumericColumn as Col, TournamentConfig};
use serde_json::json;

use crate::TestResult;
const SCOPE: &str = r#"{"world":"w","tenant":"t","sequence":9,"clearance":[]}"#;
#[test]
fn scoped_goal_records_drive_graph_and_integer_solve() -> TestResult {
    use norn_ir::JsonValue::String as Text;
    assert_eq!(bench::prove_synthetic()?.len(), 3);
    let metric = "bi.CertifiedMetric.freshness_sla_ms";
    let sources = [
        include_str!("../../../registry/packs/analytics/artifacts/bi.CertifiedMetric.entity.json"),
        include_str!("../../../registry/packs/goals/artifacts/goals.Goal.entity.json"),
        include_str!("../../../registry/packs/goals/artifacts/goals.Objective.entity.json"),
        include_str!("../../../registry/packs/goals/artifacts/goals.Constraint.entity.json"),
        include_str!(
            "../../../registry/packs/analytics/artifacts/bi.CertifiedMetric.freshness_sla_positive.law.json"
        ),
    ];
    let entity: serde_json::Value = serde_json::from_str(sources[0])?;
    let mut fields = BTreeMap::from([("missing.metric".to_owned(), false)]);
    for p in entity["payload"]["objectType"]["properties"]
        .as_array()
        .ok_or("f")?
    {
        let name = format!("bi.CertifiedMetric.{}", p["id"].as_str().ok_or("id")?);
        fields.insert(name, p["type"]["kind"] == "integer");
    }
    assert!(fields.values().filter(|i| **i).count() == 1 && fields[metric]);
    let names: Vec<&String> = fields.keys().collect();
    let defs: Vec<_> = sources
        .iter()
        .map(|s| serde_json::from_str(s))
        .collect::<Result<_, _>>()?;
    let scope = serde_json::from_str(SCOPE)?;
    let template: [scoped::Fact; 3] = serde_json::from_str(include_str!("fixtures/goals.json"))?;
    Hegel::new(|tc| {
        let draw = |max: usize| tc.draw(gs::integers::<usize>().max_value(max));
        let top = names.len().saturating_sub(1);
        let (target, field) = (names[draw(top)], names[draw(top)]);
        let (law, exact, foreign) = (draw(1) == 1, draw(1) == 1, draw(1) == 1);
        let op = ["==", "<=", ">="][draw(2)];
        let small = tc.draw(gs::integers::<i64>().min_value(-99_999).max_value(99_999));
        let odd = i128::from(tc.draw(gs::integers::<u32>())).saturating_mul(2);
        let n = [odd.saturating_add(9_007_199_254_740_993), small.into()][usize::from(exact)];
        let seq = tc.draw(gs::integers::<u64>().min_value(1).max_value(5));
        let [mut goal, mut obj, mut limit] = template.clone();
        obj.values
            .insert("metric_expr".into(), Text(target.clone()));
        limit
            .values
            .insert("predicate_expr".into(), Text(format!("{field} {op} {n}")));
        (goal.sequence, goal.recorded_ms) = (seq, i64::try_from(seq).expect("ms"));
        goal.receipt_sha256 = format!("{seq:064x}");
        goal.world = ["w", "fork"][usize::from(foreign)].to_owned();
        let facts = [limit, obj, goal.clone()];
        let Ok(query) = scoped::Projection::new(&defs[..if law { 5 } else { 4 }], &scope, &facts)
        else {
            return assert!(seq > 2 || foreign);
        };
        assert!(seq <= 2 && !foreign);
        let graph = query.blast_radius(&goal.object, 1).expect("graph");
        assert_eq!(graph.evidence.downstream.len(), 2);
        let found = query.discover().expect("discover").evidence;
        let cnt: usize = found.directly_follows.edges.iter().map(|e| e.count).sum();
        assert_eq!(cnt, [2, 1][usize::from(seq == 2)]);
        let (lo, hi) = (
            (op != "<=").then_some(n).max(law.then_some(1)),
            (op != ">=").then_some(n),
        );
        let solved = query.optimize();
        let reason = match (fields[target], fields[field], lo) {
            (false, _, _) if law => "unbound law",
            (false, _, _) | (_, false, _) => "declared integer",
            _ if !exact => "no exact f64",
            (_, _, Some(lo)) if hi.is_none_or(|hi| lo <= hi) => {
                let solve = solved.expect("solves");
                assert_eq!(solve.snapshot, graph.snapshot);
                let ev = serde_json::to_value(solve.evidence).expect("evidence");
                return assert_eq!(ev["solution"], json!({ (metric): lo }));
            }
            _ => return assert!(solved.is_err(), "{field} {op} {n}"),
        };
        assert!(
            solved.is_err_and(|e| e.to_string().contains(reason)),
            "{target} {field} {op} {n}"
        );
    })
    .settings(Settings::new().test_cases(96))
    .run();
    Ok(())
}
const MODEL: &str = r#"{"consumption": {"order": "linear"}, "lifecycles": {"order": {"property": "status", "initial": ["open"], "terminal": ["shipped"], "transitions": [{"id": "approve", "from": ["open"], "to": "approved"}, {"id": "ship", "from": ["approved"], "to": "shipped"}]}}}"#;
const SNAPSHOT: &str = r#"{"sequence": 7, "definition_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#;
const ROWS: &str = "* c1 create 0 o1 - open\n* c2 approve 1000 o1 open approved\n* c3 ship 4000 o1 approved shipped\n* c4 create 100 o2 - open\nb c5 approve 2100 o2 - !\nb c6 ship 2600 o2 open shipped\nb c7 create 200 o3 - open\nf c5 approve 2100 o2 open approved\nf c6 ship 9100 o2 approved shipped";
fn traces(slice: &str) -> Result<Vec<ot::CellActionTrace>, Box<dyn std::error::Error>> {
    ROWS.lines().filter(|row| row.starts_with('*') || row.starts_with(slice)).map(|row| {
        let cells: Vec<&str> = row.split_whitespace().collect();
        let [_, call, action, at, id, from, to] = cells.as_slice() else { return Err("row".into()) };
        let (object, refused) = (json!({"object_type": "order", "object_id": id}), *to == "!");
        Ok(serde_json::from_value(json!({"action_id": action, "call_id": call, "committed_at_ms": at.parse::<i64>()?, "actor_id": "clerk", "latency_us": 5, "markings": ["ops"], "pinned_objects": [object],
            "outcome": if refused { json!({"kind": "refused", "refusal_code": "guard.denied"}) } else { json!({"kind": "committed"}) },
            "transitions": if refused { json!([]) } else { json!([{"object": object, "from_state": (*from != "-").then_some(from), "to_state": to}]) }}))?)
    }).collect()
}
#[test]
fn columnar_plan_ocel_conformance_and_replay() -> TestResult {
    let (ts, no) = ([0, 1, 2, 3, 4, 5, 6, 7], [false; 8]);
    let ops = BTreeSet::from(["ops".to_owned()]);
    let values: &[i128] = &[1000, 1200, 1100, 1300, 1200, 1400, 1300, 1500];
    let col = Col::Decimal { values, scale: 2 };
    let series = Series::new(&ts, &ts, col, &no, ops.clone())?;
    let fc = np::forecast_from_columnar(&series, &TournamentConfig::default(), 0.2)?;
    let sup = Supply::new(&["a", "b"], &[1.0, 5.0], &[10.0, 90.0], BTreeSet::new())?;
    let receipt = plan(&fc, &sup, &ops, &SolverConfig::default())?;
    let pl = &receipt.plan;
    let [b] = pl.forecast_bounds.as_slice() else {
        panic!("bounds")
    };
    let [da, db] = pl.decisions.as_slice() else {
        panic!("decisions")
    };
    assert!(pl.status == "optimal" && pl.markings == ops && b.p50 > 10.0 && b.upper < 25.0);
    assert!(
        (da.quantity - 10.0).abs() < 1e-6 && (da.quantity + db.quantity - b.upper).abs() < 1e-6
    );
    crate::check_property([false, true], |cleared| {
        let clr = if cleared {
            ops.clone()
        } else {
            BTreeSet::new()
        };
        let want = [Err(MarkingNotCleared("ops".into())), Ok(receipt.clone())];
        assert_eq!(
            plan(&fc, &sup, &clr, &SolverConfig::default()),
            want[usize::from(cleared)]
        );
    });
    let model = serde_json::from_str(MODEL)?;
    let snap = serde_json::from_str(SNAPSHOT)?;
    let (base, fork) = (traces("b")?, traces("f")?);
    let fnd = ot::discover(&snap, &base, &model, &ops)?.evidence;
    let df = &fnd.directly_follows;
    let act = serde_json::to_value((
        &df.bottleneck,
        df.variants.len(),
        &fnd.conformance.violations,
    ))?;
    let exp: serde_json::Value = serde_json::from_str(
        r#"[{"object_type":"order","from_activity":"approve","to_activity":"ship","count":2,"p50_ms":500,"p95_ms":3000,"max_ms":3000},2,[{"deviation":{"kind":"undeclared_transition","from":"open","to":"shipped"},"object":{"object_type":"order","object_id":"o2"},"witness_call_ids":["c6"]},{"deviation":{"kind":"stranded_linear","state":"open"},"object":{"object_type":"order","object_id":"o3"},"witness_call_ids":["c7"]}]]"#,
    )?;
    assert_eq!(act, exp);
    assert!(ot::discover(&snap, &base, &model, &BTreeSet::new()).is_err());
    let diff = ot::replay_diff(&snap, &base, &fork, &model, &ops)?.evidence;
    let act = serde_json::to_value((&diff.edges, &diff.refusals, diff.baseline_violations))?;
    let exp: serde_json::Value = serde_json::from_str(
        r#"[[{"object_type":"order","from_activity":"approve","to_activity":"ship","baseline_count":2,"counterfactual_count":2,"baseline_p95_ms":3000,"counterfactual_p95_ms":7000}],[{"action_id":"approve","refusal_code":"guard.denied","baseline":1,"counterfactual":0}],2]"#,
    )?;
    assert_eq!((act, diff.counterfactual_violations), (exp, 0));
    Ok(())
}
