use std::collections::BTreeSet;

use norn_projections::{self as np, ColumnarError::MarkingNotCleared, SolverConfig};
use np::intelligence::{bench, ocel_trace as ot, scoped};
use np::{ColumnarOptimizationInput as Supply, plan_from_forecast_and_constraints as plan};
use np::{ColumnarSeriesView as Series, NumericColumn as Col, TournamentConfig};
use serde_json::json;

#[test]
fn seven_compilers_prove_repeatable_governed_results() -> Result<(), Box<dyn std::error::Error>> {
    let reports = bench::prove_synthetic()?;
    assert_eq!(reports.len(), 3);
    for domain in bench::synthetic_domains()? {
        let first = domain.transitions.first().ok_or("transition")?;
        let root = &first.object.object_type;
        let model = serde_json::from_value(
            json!({"lifecycles": {(root): {"property": "status", "initial": ["new"], "terminal": ["done"],
            "transitions": [{"id":"start","from":["new"],"to":"active"},{"id":"finish","from":["active"],"to":"done"}]}}}),
        )?;
        let calls = domain.transitions.iter().map(|t| serde_json::from_value(json!({
            "action_id": t.activity, "call_id": t.event_id, "committed_at_ms": t.timestamp_ms,
            "actor_id": t.actor, "outcome": {"kind":"committed"}, "latency_us": 0, "pinned_objects": t.linked_objects,
            "transitions": [{"object": t.object, "from_state": t.from_state, "to_state": t.to_state}]
        }))).collect::<Result<Vec<_>, _>>()?;
        let source = &reports.get(&domain.name).ok_or("report")?.snapshot;
        let receipt = ot::discover(source, &calls, &model, &BTreeSet::new())?;
        let conformance = receipt.evidence.conformance;
        assert_eq!(conformance.checked_transitions, 3);
        let [v] = conformance.violations.as_slice() else {
            return Err("reopen".into());
        };
        assert_eq!(v.witness_call_ids, ["a-reopen"]);
    }
    Ok(())
}
#[test]
fn scoped_goal_records_drive_graph_and_integer_solve() -> Result<(), Box<dyn std::error::Error>> {
    let definitions = [
        include_str!("../../../registry/packs/analytics/artifacts/bi.CertifiedMetric.entity.json"),
        include_str!("../../../registry/packs/analytics/artifacts/bi.CertifiedMetric.freshness_sla_positive.law.json"),
        include_str!("../../../registry/packs/goals/artifacts/goals.Goal.entity.json"),
        include_str!("../../../registry/packs/goals/artifacts/goals.Objective.entity.json"),
        include_str!("../../../registry/packs/goals/artifacts/goals.Constraint.entity.json"),
    ]
    .map(serde_json::from_str)
    .into_iter()
    .collect::<Result<Vec<_>, _>>()?;
    let scope: scoped::Scope =
        serde_json::from_value(json!({"world":"w","tenant":"t","sequence":3,"clearance":[]}))?;
    let goal = json!({"object_type":"goals.Goal","object_id":"g"});
    let metric = "bi.CertifiedMetric.freshness_sla_ms";
    let facts = [
        (1,"Goal","g",json!({"status":"active","scope_owner":"ops"})),
        (2,"Objective","o",json!({"metric_expr":metric,"direction":"minimize","unit_code":"ms","weight":1})),
        (3,"Constraint","c",json!({"predicate_expr":format!("{metric} <= 10"),"non_compensatory":true,"unit_code":"ms","rationale":"upper bound"})),
    ].into_iter().map(|(sequence,kind,id,mut values)| {
        values["id"] = json!(id);
        values["name"] = json!(kind);
        values["priority_tier"] = json!("operational_target");
        serde_json::from_value::<scoped::Fact>(json!({"object":{"object_type":format!("goals.{kind}"),"object_id":id},"values":values,
            "world":"w","tenant":"t","sequence":sequence,"observed_ms":sequence,"recorded_ms":sequence,"action":"create","actor":"writer",
            "receipt_sha256":format!("{sequence:064x}"),"links":if sequence == 1 { json!({}) } else { json!({"goal":[goal]}) }}))
    }).collect::<Result<Vec<_>, _>>()?;
    let projection = scoped::Projection::new(&definitions, &scope, &facts)?;
    let graph = projection.blast_radius(&serde_json::from_value(goal)?, 1)?;
    assert_eq!(graph.evidence.downstream.len(), 2);
    let solve = projection.optimize()?;
    assert_eq!(solve.snapshot, graph.snapshot);
    let values = serde_json::to_value(solve.evidence)?;
    assert_eq!(values["solution"], json!({(metric):1.0}));
    let mut foreign = scope;
    "fork".clone_into(&mut foreign.world);
    assert!(scoped::Projection::new(&definitions, &foreign, &facts).is_err());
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
    for (clr, want) in [(ops.clone(), Ok(receipt)), (BTreeSet::new(), Err(MarkingNotCleared("ops".to_owned())))] {
        assert_eq!(plan(&fc, &sup, &clr, &SolverConfig::default()), want);
    }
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
