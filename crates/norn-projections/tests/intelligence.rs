use std::collections::BTreeSet;

use norn_projections::{self as np, ColumnarError::MarkingNotCleared, SolverConfig};
use np::intelligence::{IntelligenceError, bench, compliance, ocel_trace as ot, optimize_compiler};
use np::{ColumnarOptimizationInput as Supply, plan_from_forecast_and_constraints as plan};
use np::{ColumnarSeriesView as Series, NumericColumn as Col, TournamentConfig};
use serde_json::json;

#[test]
fn seven_compilers_prove_repeatable_governed_results() -> Result<(), IntelligenceError> {
    assert_eq!(bench::prove_synthetic()?.len(), 3);
    Ok(())
}

#[test]
fn unsupported_infeasible_and_unauthorized_paths_refuse() -> Result<(), IntelligenceError> {
    let cases = bench::synthetic_domains()?;
    let Some(mut domain) = cases.into_iter().next() else {
        return Err(IntelligenceError::Arithmetic);
    };
    let snapshot = &domain.snapshot;
    for rule in [
        optimize_compiler::LawRule::MinimumCoverage {
            commitment_id: "cover".to_owned(),
            agents: 3,
        },
        optimize_compiler::LawRule::Unsupported {
            predicate: "nonlinear constraint".to_owned(),
        },
    ] {
        let law = domain
            .allocation
            .laws
            .first_mut()
            .ok_or(IntelligenceError::Arithmetic)?;
        law.rule = rule;
        let result = optimize_compiler::project(snapshot, &domain.allocation)?.evidence;
        assert_eq!(result.selected_assignments, Vec::new());
        assert!(matches!(
            result.diagnostics.as_slice(),
            [optimize_compiler::Diagnostic::SolveRefused {
                status: "infeasible"
            } | optimize_compiler::Diagnostic::UnsupportedHardLaw { .. }]
        ));
    }
    if let Some(execution) = domain.compliance_events.last_mut() {
        execution.actor = "reviewer".to_owned();
    }
    let audit = compliance::project(
        snapshot,
        &domain.compliance_policy,
        &domain.compliance_events,
        &domain.deadlines,
        400,
    )?;
    assert!(matches!(
        audit.evidence.findings.as_slice(),
        [
            compliance::Finding::SegregationOfDuties { .. },
            compliance::Finding::UnapprovedAction { .. },
            compliance::Finding::DeadlineBreach {
                completion_event_id: None,
                ..
            }
        ]
    ));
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
fn columnar_plan_ocel_conformance_and_replay() -> Result<(), Box<dyn std::error::Error>> {
    let (t, n) = ([0, 1, 2, 3, 4, 5, 6, 7], [false; 8]);
    let ops = BTreeSet::from(["ops".to_owned()]);
    let values: &[i128] = &[1000, 1200, 1100, 1300, 1200, 1400, 1300, 1500];
    let series = Series::new(&t, &t, Col::Decimal { values, scale: 2 }, &n, ops.clone())?;
    let fc = np::forecast_from_columnar(&series, &TournamentConfig::default(), 0.2)?;
    let sup = Supply::new(&["a", "b"], &[1.0, 5.0], &[10.0, 90.0], BTreeSet::new())?;
    let receipt = plan(&fc, &sup, &ops, &SolverConfig::default())?;
    let p = &receipt.plan;
    assert!(
        matches!((p.status, p.forecast_bounds.as_slice(), p.decisions.as_slice(), p.markings == ops), ("optimal", [bound], [a, b], true) if bound.p50 > 10.0 && bound.upper < 25.0 && (a.quantity - 10.0).abs() < 1e-6 && (a.quantity + b.quantity - bound.upper).abs() < 1e-6)
    );
    assert_eq!(plan(&fc, &sup, &ops, &SolverConfig::default())?, receipt);
    let refused = plan(&fc, &sup, &BTreeSet::new(), &SolverConfig::default());
    assert_eq!(refused, Err(MarkingNotCleared("ops".to_owned())));
    let (model, snapshot) = (
        serde_json::from_str(MODEL)?,
        serde_json::from_str(SNAPSHOT)?,
    );
    let (base, fork) = (traces("b")?, traces("f")?);
    let found = ot::discover(&snapshot, &base, &model, &ops)?.evidence;
    let (f, c) = (&found.directly_follows, &found.conformance);
    let actual = serde_json::to_value((&f.bottleneck, f.variants.len(), &c.violations))?;
    let expected = json!([{"object_type": "order", "from_activity": "approve", "to_activity": "ship", "count": 2, "p50_ms": 500, "p95_ms": 3000, "max_ms": 3000}, 2,
        [{"deviation": {"kind": "undeclared_transition", "from": "open", "to": "shipped"}, "object": {"object_type": "order", "object_id": "o2"}, "witness_call_ids": ["c6"]},
         {"deviation": {"kind": "stranded_linear", "state": "open"}, "object": {"object_type": "order", "object_id": "o3"}, "witness_call_ids": ["c7"]}]]);
    assert_eq!(actual, expected);
    assert!(ot::discover(&snapshot, &base, &model, &BTreeSet::new()).is_err());
    let d = ot::replay_diff(&snapshot, &base, &fork, &model, &ops)?.evidence;
    let actual = serde_json::to_value((&d.edges, &d.refusals, d.baseline_violations))?;
    let expected = json!([[{"object_type": "order", "from_activity": "approve", "to_activity": "ship", "baseline_count": 2, "counterfactual_count": 2, "baseline_p95_ms": 3000, "counterfactual_p95_ms": 7000}],
        [{"action_id": "approve", "refusal_code": "guard.denied", "baseline": 1, "counterfactual": 0}], 2]);
    assert_eq!((actual, d.counterfactual_violations), (expected, 0));
    Ok(())
}
