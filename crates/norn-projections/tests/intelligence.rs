use std::collections::BTreeSet;

use norn_projections::{self as np, ColumnarError::MarkingNotCleared, SolverConfig};
use np::intelligence::{bench, ocel_trace as ot, scoped};
use np::{ColumnarOptimizationInput as Supply, plan_from_forecast_and_constraints as plan};
use np::{ColumnarSeriesView as Series, NumericColumn as Col, TournamentConfig};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;
const SCOPE: &str = r#"{"world":"w","tenant":"t","sequence":9,"clearance":[]}"#;
#[test]
#[rustfmt::skip]
fn scoped_goal_records_drive_graph_and_integer_solve() -> TestResult {
    use norn_ir::JsonValue::String as Text;
    assert_eq!(bench::prove_synthetic()?.len(), 3);
    let mut defs = [
        include_str!("../../../registry/packs/analytics/artifacts/bi.CertifiedMetric.entity.json"),
        include_str!("../../../registry/packs/goals/artifacts/goals.Goal.entity.json"),
        include_str!("../../../registry/packs/goals/artifacts/goals.Objective.entity.json"),
        include_str!("../../../registry/packs/goals/artifacts/goals.Constraint.entity.json"),
    ].map(serde_json::from_str).into_iter().collect::<Result<Vec<_>, _>>()?;
    let scope = serde_json::from_str(SCOPE)?;
    let [mut goal, mut obj, mut limit]: [scoped::Fact; 3] = serde_json::from_str(include_str!("fixtures/goals.json"))?;
    let metric = "bi.CertifiedMetric.freshness_sla_ms";
    let text = "bi.CertifiedMetric.id";
    crate::check_oracle([
        ("missing.metric", metric, "== 1", None), (metric, text, "== 1", None),
        (text, metric, "== 1", None), (metric, metric, "== 9007199254740993", None),
        (metric, metric, "== 7", Some(7)),
    ], |(target, field, predicate, expected)| -> TestResult {
        obj.values.insert("metric_expr".into(), Text(target.into()));
        limit.values.insert("predicate_expr".into(), Text(format!("{field} {predicate}")));
        let facts = [goal.clone(), obj.clone(), limit.clone()];
        let query = scoped::Projection::new(&defs, &scope, &facts)?;
        let result = query.optimize();
        if let Some(n) = expected {
            assert_eq!(serde_json::to_value(result?.evidence)?["solution"], json!({(metric):n}));
        } else {
            let reason = if field == target { "no exact f64" } else { "declared integer" };
            assert!(result.is_err_and(|e| e.to_string().contains(reason)), "{target} {field} {predicate}");
        }
        Ok(())
})?;
    defs.push(serde_json::from_str(include_str!("../../../registry/packs/analytics/artifacts/bi.CertifiedMetric.freshness_sla_positive.law.json"))?);
    limit.values.insert("predicate_expr".into(), Text(format!("{metric} <= 10")));
    for seq in [4, 2, 1] {
        goal.sequence = seq;
        goal.recorded_ms = i64::try_from(seq)?;
        goal.receipt_sha256 = format!("{seq:064x}");
        let facts = [limit.clone(), obj.clone(), goal.clone()];
        let query = scoped::Projection::new(&defs, &scope, &facts);
        if seq == 4 { assert!(query.is_err()); continue; }
        let query = query?;
        let graph = query.blast_radius(&goal.object, 1)?;
        assert_eq!(graph.evidence.downstream.len(), 2);
        let solve = query.optimize()?;
        assert_eq!(solve.snapshot, graph.snapshot);
        assert_eq!(serde_json::to_value(solve.evidence)?["solution"], json!({(metric):1}));
        assert_eq!(query.discover()?.evidence.directly_follows.edges.iter().map(|e| e.count).sum::<usize>(), if seq == 2 { 1 } else { 2 });
    }
    "fork".clone_into(&mut goal.world);
    assert!(scoped::Projection::new(&defs, &scope, &[goal]).is_err());
    Ok(())
}
#[test]
#[rustfmt::skip]
fn scoped_measure_and_plan_controls() -> TestResult {

crate::check_oracle(["control","separation","audit"], |policy_id| -> TestResult {
        let defs = [
        serde_json::from_str(include_str!("../../../registry/packs/cloud/artifacts/cloud.Organization.entity.json"))?,
        serde_json::from_str(include_str!("../../../registry/packs/compute-units/artifacts/units.compute.UnitDefinition.entity.json"))?,
    ];
    let scope = serde_json::from_str(SCOPE)?;
    let history: Vec<_> = serde_json::from_str(include_str!("fixtures/history.json"))?;
    let query = scoped::Projection::new(&defs, &scope, &history)?;
    let discovery = query.discover()?.evidence;
    assert_eq!((discovery.conformance.checked_transitions, discovery.conformance.violations.len()), (2, 0));
    let policy = serde_json::from_value(json!({"id":policy_id,"segregation_of_duties":[],"privileged_actions":{"close":"approve"}}))?;
    assert_eq!(query.compliance(&policy, "approval", 9)?.evidence.findings.len(), 1);
    let comparison = serde_json::from_value(json!({"kind":"cloud.Organization","price":"max_cells","quantity":"active_cells","currency":"display_name","unit":"plan","baseline_ms":1,"actual_ms":2}))?;
    let v = query.variance(&comparison)?.evidence;
    assert_eq!((v.denominator, v.total.total_delta, v.total.price, v.total.volume), (2, 32, 12, 20));
    let rows: Vec<_> = serde_json::from_str(include_str!("fixtures/planning.json"))?;
    let plan = scoped::Projection::new(&defs, &scope, &rows)?;
    let kind = "cloud.Organization";
    let supply = serde_json::from_value(json!({"kind":"units.compute.UnitDefinition","cost":"denominator","capacity":"numerator","unit":"code"}))?;
    for (cutoff, threshold, clusters) in [(8, 80, 0), (9, 79, 1)] {
        let series = serde_json::from_value(json!({"kind":kind,"value":"active_cells","unit":"display_name","expected_unit":"ms","observed_through_ms":9,"as_of_ms":cutoff}))?;
        let policy = serde_json::from_value(json!({"law_id":"limit","unit":"ms","threshold_minor":threshold,"window_ms":9,"residual_z_threshold":3.0}))?;
        assert_eq!(plan.anomaly(kind, "plan", "active_cells", "display_name", &policy)?.evidence.structuring.len(), clusters);
        let result = plan.plan(&series, &supply);
        if cutoff == 8 { assert!(result.is_err()); } else {
            assert!(matches!(result?.evidence.plan.decisions.as_slice(), [d] if (d.quantity - 10.0).abs() < 1e-6));
        }
    }
        Ok(())
})?;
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
#[rustfmt::skip]
fn columnar_plan_ocel_conformance_and_replay() -> Result<(), Box<dyn std::error::Error>> {
    let (ts, no, ops) = ([0, 1, 2, 3, 4, 5, 6, 7], [false; 8], BTreeSet::from(["ops".to_owned()]));
    let values: &[i128] = &[1000, 1200, 1100, 1300, 1200, 1400, 1300, 1500];
    let series = Series::new(&ts, &ts, Col::Decimal { values, scale: 2 }, &no, ops.clone())?;
    let fc = np::forecast_from_columnar(&series, &TournamentConfig::default(), 0.2)?;
    let sup = Supply::new(&["a", "b"], &[1.0, 5.0], &[10.0, 90.0], BTreeSet::new())?;
    let receipt = plan(&fc, &sup, &ops, &SolverConfig::default())?;
    let pl = &receipt.plan;
    assert!(matches!((pl.status, pl.forecast_bounds.as_slice(), pl.decisions.as_slice(), pl.markings == ops), ("optimal", [bound], [da, db], true) if bound.p50 > 10.0 && bound.upper < 25.0 && (da.quantity - 10.0).abs() < 1e-6 && (da.quantity + db.quantity - bound.upper).abs() < 1e-6));
    crate::check_property([false,true], |cleared| {
        let clr=if cleared {ops.clone()}else{BTreeSet::new()};
        let want=if clr.is_superset(&ops){Ok(receipt.clone())}else{Err(MarkingNotCleared("ops".to_owned()))};
        assert_eq!(plan(&fc, &sup, &clr, &SolverConfig::default()), want);
    });
    let (model, snapshot, base, fork) = (serde_json::from_str(MODEL)?, serde_json::from_str(SNAPSHOT)?, traces("b")?, traces("f")?);
    let found = ot::discover(&snapshot, &base, &model, &ops)?.evidence;
    let actual = serde_json::to_value((&found.directly_follows.bottleneck, found.directly_follows.variants.len(), &found.conformance.violations))?;
    let expected = json!([{"object_type": "order", "from_activity": "approve", "to_activity": "ship", "count": 2, "p50_ms": 500, "p95_ms": 3000, "max_ms": 3000}, 2,
        [{"deviation": {"kind": "undeclared_transition", "from": "open", "to": "shipped"}, "object": {"object_type": "order", "object_id": "o2"}, "witness_call_ids": ["c6"]},
         {"deviation": {"kind": "stranded_linear", "state": "open"}, "object": {"object_type": "order", "object_id": "o3"}, "witness_call_ids": ["c7"]}]]);
    assert_eq!(actual, expected);
    assert!(ot::discover(&snapshot, &base, &model, &BTreeSet::new()).is_err());
    let diff = ot::replay_diff(&snapshot, &base, &fork, &model, &ops)?.evidence;
    let actual = serde_json::to_value((&diff.edges, &diff.refusals, diff.baseline_violations))?;
    let expected = json!([[{"object_type": "order", "from_activity": "approve", "to_activity": "ship", "baseline_count": 2, "counterfactual_count": 2, "baseline_p95_ms": 3000, "counterfactual_p95_ms": 7000}],
        [{"action_id": "approve", "refusal_code": "guard.denied", "baseline": 1, "counterfactual": 0}], 2]);
    assert_eq!((actual, diff.counterfactual_violations), (expected, 0));
    Ok(())
}
