#![allow(clippy::expect_used, reason = "integration tests")]
#![allow(clippy::indexing_slicing, missing_docs, reason = "integration tests")]
//! Declared lifecycle → Mermaid state diagram and goal optimization compiler tests.

use std::collections::BTreeSet;

use norn_ir::JsonValue;
use norn_projections::{
    GoalConflictKind as K, GoalProgramInput, OptimizationCompileError as CompileError,
    OptimizationProblemSpec, PriorityTier as T, compile_optimization_problem,
};
use norn_testkit::hegel::{Hegel, Settings, generators as gs};
use serde_json::json;

#[test]
fn duplicate_states_are_deduplicated_and_front_matter_strips_newlines() {
    let lifecycle = serde_json::from_value(json!({
        "property": "status", "initial": ["open"], "terminal": ["closed"],
        "transitions": [{ "id": "close", "from": ["open"], "to": "closed" }]
    }))
    .expect("decodes");
    crate::check_property(1..=16, |count| {
        let mut states = vec!["open"; count];
        states.push("closed");
        let title = format!("acme.Order{}---\nmalicious: true", "\n".repeat(count));
        let diagram = norn_projections::lifecycle_diagram(&title, &states, &lifecycle);
        assert_eq!(diagram.mermaid.matches("state \"open\"").count(), 1);
        let header = diagram.mermaid.split("---").nth(1).expect("fm");
        assert!(!header.trim().contains('\n'));
    });
}
fn wire(value: serde_json::Value) -> JsonValue {
    serde_json::from_value(value).expect("goal JSON")
}
#[allow(
    clippy::unwrap_in_result,
    clippy::expect_used,
    reason = "test fixture conversion before checking compiler errors"
)]
fn compile_records(value: serde_json::Value) -> Result<OptimizationProblemSpec, CompileError> {
    let records: Vec<(String, JsonValue)> = serde_json::from_value(value).expect("record payloads");
    let refs: Vec<_> = records.iter().map(|(k, v)| (k.as_str(), v)).collect();
    compile_optimization_problem(&GoalProgramInput::from_goal_records(&refs).expect("projects"))
}
#[test]
fn optimization_compiler_enforces_lexicographic_tiers_and_detects_conflicts() {
    Hegel::new(|tc| {
        let int = |max: i32| tc.draw(gs::integers::<i32>().min_value(0).max_value(max));
        let flag = || tc.draw(gs::booleans());
        let garble = |text: &str| {
            if flag() { format!("{text}~{}", int(9)) } else { text.to_owned() }
        };
        let cap = format!("c.cap{}", tc.draw(gs::integers::<u32>()));
        let (lo, hi, target, band_lo, band_hi) = (int(20), int(20), int(20), int(600), int(600));
        let [cost_up, care_up, cost_eur, care_eur, hurts, compensable, drop_goal, fractional] =
            [(); 8].map(|()| flag());
        let dir = |up: bool| ["minimize", "maximize"][usize::from(up)];
        let unit = |eur: bool| ["USD", "EUR"][usize::from(eur)];
        let effect = ["supports", "hurts"][usize::from(hurts)];
        let (cost_dir, cost_tier, garbled) = (garble(dir(cost_up)), garble("operational_target"), garble(effect));
        let valid = cost_dir == dir(cost_up) && cost_tier == "operational_target" && garbled == effect && !drop_goal && !fractional;
        let floor = if fractional { json!(f64::from(lo).mul_add(1.0, 0.5)) } else { json!(lo) };
        let mut lowered = json!({"goalTiers": {"g.safe": "safety_harm_floor", "g.dept": "operational_target"}, "objectives": [{"id":"o.cost","goalId":"g.dept","scopeOwner":"dept","metricExpr":"budget.spend","direction":cost_dir,"priorityTier":cost_tier,"unitCode":unit(cost_eur),"weight":1}, {"id":"o.care","goalId":"g.safe","scopeOwner":"org","metricExpr":"budget.spend","direction":dir(care_up),"priorityTier":"safety_harm_floor","unitCode":unit(care_eur),"weight":1,"targetValue":target,"epsilonTolerance":0}], "constraints": [{"id":"c.lo","goalId":"g.safe","scopeOwner":"org","metricExpr":"staff.ratio","predicateExpr":format!("staff.ratio >= {lo}"),"priorityTier":"safety_harm_floor","nonCompensatory":!compensable,"lowerBound":floor,"unitCode":"1","sourceArtifactId":"c.lo"}, {"id":cap,"goalId":"g.dept","scopeOwner":"dept","metricExpr":"staff.ratio","predicateExpr":format!("staff.ratio <= {hi}"),"priorityTier":"legal_normative","nonCompensatory":true,"upperBound":hi,"unitCode":"1","sourceArtifactId":cap}], "contributions": [{"id":"k.1","sourceGoalId":"g.dept","targetGoalId":"g.safe","effect":garbled}]});
        if drop_goal {
            lowered["objectives"][0].as_object_mut().expect("objective").remove("goalId");
        }
        let input = match GoalProgramInput::from_lowered_json(&wire(lowered)) {
            Ok(input) => input,
            Err(error) => return assert!(!valid && matches!(error, CompileError::InvalidInput(_))),
        };
        assert!(valid);
        let spec = match compile_optimization_problem(&input) {
            Ok(spec) => spec,
            Err(error) => return assert_eq!(error, CompileError::CompensableSafetyConstraint("c.lo".into())),
        };
        assert!(!compensable);
        let record_spec = compile_records(json!([["goals.Constraint", {"id":cap,"name":"Cap","goal_id":"g.dept","metric_expr":"staff.ratio","predicate_expr":format!("staff.ratio <= {hi}"),"priority_tier":"legal_normative","non_compensatory":true,"upper_bound":hi,"unit_code":"1","source_artifact_id":cap,"rationale":"cap"}], ["goals.Goal", {"id":"g.safe","name":"Safety","priority_tier":"safety_harm_floor","scope_owner":"org","status":"active"}], ["goals.Goal", {"id":"g.dept","name":"Ops","priority_tier":"operational_target","scope_owner":"dept","status":"active"}], ["goals.Objective", {"id":"o.care","name":"Care","goal":"g.safe","scope_owner":"org","metric_expr":"budget.spend","direction":dir(care_up),"priority_tier":"safety_harm_floor","unit_code":unit(care_eur),"target_value":target,"epsilon_tolerance":0,"upper_bound":null,"weight":null}], ["goals.Objective", {"id":"o.cost","name":"Cost","goal":"g.dept","scope_owner":"dept","metric_expr":"budget.spend","direction":dir(cost_up),"priority_tier":"operational_target","unit_code":unit(cost_eur)}], ["goals.Constraint", {"id":"c.lo","name":"Floor","goal":"g.safe","scope_owner":null,"metric_expr":null,"predicate_expr":format!("staff.ratio >= {lo}"),"priority_tier":"safety_harm_floor","non_compensatory":true,"lower_bound":null,"upper_bound":null,"unit_code":"1","source_artifact_id":null,"rationale":"c.lo"}], ["goals.Contribution", {"id":"k.1","source_goal":"g.dept","target_goal":"g.safe","effect":effect,"rationale":null}]]));
        let record_spec = record_spec.expect("records");
        assert_eq!((&spec, spec.to_json()), (&record_spec, record_spec.to_json()));
        let json = serde_json::to_value(spec.to_json()).expect("spec serializes");
        assert_eq!(json["hardConstraints"][0]["lowerBound"], lo.to_string());
        assert_eq!(json["lexicographicTiers"][0]["objectives"][0]["targetValue"], target.to_string());
        let ids: Vec<_> = spec.hard_constraints.iter().map(|c| c.id.as_str()).collect();
        let tiers: Vec<_> = spec.lexicographic_tiers.iter().map(|t| t.tier).collect();
        assert_eq!((ids, tiers), (vec!["c.lo", cap.as_str()], vec![T::SafetyHarmFloor, T::OperationalTarget]));
        assert_eq!(spec.decision_variables, ["budget.spend", "staff.ratio"]);
        assert_eq!((spec.unit_bindings["budget.spend"].as_str(), spec.unit_bindings["staff.ratio"].as_str()), (unit(care_eur), "1"));
        let kinds: BTreeSet<_> = spec.conflicts.iter().map(|c| c.kind).collect();
        let want = [(hi < lo, K::HardConstraintContradiction), (cost_up != care_up, K::OpposingObjectives), (hurts, K::PriorityInversion), (cost_eur != care_eur, K::UnitDimensionMismatch)];
        assert_eq!(kinds, want.into_iter().filter_map(|(on, kind)| on.then_some(kind)).collect::<BTreeSet<_>>());
        let band = compile_records(json!([
            ["goals.Goal", {"id":"g.res","name":"Cash","priority_tier":"safety_harm_floor","scope_owner":"treasury","status":"active"}],
            ["goals.Constraint", {"id":"c.band","name":"Band","goal":"g.res","predicate_expr":format!("cashflow.reserve >= {band_lo} and cashflow.reserve <= {band_hi}"),"priority_tier":"safety_harm_floor","non_compensatory":true,"unit_code":"USD","rationale":"law.cashflow.band"}],
        ]));
        let (lower, upper) = (i128::from(band_lo), i128::from(band_hi));
        let band = match band {
            Ok(band) => band,
            Err(error) => return assert_eq!(error, CompileError::InvertedBounds { id: "c.band".into(), lower, upper }),
        };
        let c = &band.hard_constraints[0];
        let found = (c.metric_expr.as_deref(), c.bounds.lower_bound, c.bounds.upper_bound, c.scope_owner.as_str());
        assert_eq!(found, (Some("cashflow.reserve"), Some(lower), Some(upper), "treasury"));
        assert_eq!((lower <= upper, c.source_artifact_id.as_str()), (true, "law.cashflow.band"));
    })
    .settings(Settings::new().test_cases(128))
    .run();
}
