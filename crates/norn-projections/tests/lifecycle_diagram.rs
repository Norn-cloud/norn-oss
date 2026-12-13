#![allow(clippy::expect_used, reason = "integration tests")]
#![allow(clippy::indexing_slicing, missing_docs, reason = "integration tests")]
//! Declared lifecycle → Mermaid state diagram and goal optimization compiler tests.

use std::collections::BTreeSet;

use norn_ir::JsonValue;
use norn_projections::{
    GoalConflictKind as K, GoalProgramInput, OptimizationCompileError, PriorityTier as T,
    compile_optimization_problem,
};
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
fn lowered_goals() -> serde_json::Value {
    json!({"goalTiers": {"g.safe": "safety_harm_floor", "g.dept": "operational_target"}, "objectives": [{"id":"o.cost","goalId":"g.dept","scopeOwner":"dept","metricExpr":"budget.spend","direction":"minimize","priorityTier":"operational_target","unitCode":"USD","weight":1}, {"id":"o.care","goalId":"g.safe","scopeOwner":"org","metricExpr":"budget.spend","direction":"maximize","priorityTier":"safety_harm_floor","unitCode":"EUR","weight":1,"targetValue":2,"epsilonTolerance":0}], "constraints": [{"id":"c.lo","goalId":"g.safe","scopeOwner":"org","metricExpr":"staff.ratio","predicateExpr":"staff.ratio >= 10","priorityTier":"safety_harm_floor","nonCompensatory":true,"lowerBound":10,"unitCode":"1","sourceArtifactId":"c.lo"}, {"id":"c.hi","goalId":"g.dept","scopeOwner":"dept","metricExpr":"staff.ratio","predicateExpr":"staff.ratio <= 5","priorityTier":"legal_normative","nonCompensatory":true,"upperBound":5,"unitCode":"1","sourceArtifactId":"c.hi"}], "contributions": [{"id":"k.1","sourceGoalId":"g.dept","targetGoalId":"g.safe","effect":"hurts"}]})
}
fn compile_records(value: serde_json::Value) -> norn_projections::OptimizationProblemSpec {
    let records: Vec<(String, JsonValue)> = serde_json::from_value(value).expect("record payloads");
    let refs: Vec<_> = records.iter().map(|(k, v)| (k.as_str(), v)).collect();
    let input = GoalProgramInput::from_goal_records(&refs).expect("projects records");
    compile_optimization_problem(&input).expect("compiles records")
}
#[test]
fn optimization_compiler_enforces_lexicographic_tiers_and_detects_conflicts() {
    crate::check_property(["c.hi", "c.limit", "c.max"], |cap_id| {
        let mut goals = lowered_goals();
        goals["constraints"][1]["id"] = json!(cap_id);
        goals["constraints"][1]["sourceArtifactId"] = json!(cap_id);
        let input = GoalProgramInput::from_lowered_json(&wire(goals)).expect("lowers");
        let record_spec = compile_records(
            json!([["goals.Constraint", {"id":cap_id,"name":"Cap","goal_id":"g.dept","metric_expr":"staff.ratio","predicate_expr":"staff.ratio <= 5","priority_tier":"legal_normative","non_compensatory":true,"upper_bound":5,"unit_code":"1","source_artifact_id":cap_id,"rationale":"cap"}], ["goals.Goal", {"id":"g.safe","name":"Safety","priority_tier":"safety_harm_floor","scope_owner":"org","status":"active"}], ["goals.Goal", {"id":"g.dept","name":"Ops","priority_tier":"operational_target","scope_owner":"dept","status":"active"}], ["goals.Objective", {"id":"o.care","name":"Care","goal":"g.safe","scope_owner":"org","metric_expr":"budget.spend","direction":"maximize","priority_tier":"safety_harm_floor","unit_code":"EUR","target_value":2,"epsilon_tolerance":0,"upper_bound":null,"weight":null}], ["goals.Objective", {"id":"o.cost","name":"Cost","goal":"g.dept","scope_owner":"dept","metric_expr":"budget.spend","direction":"minimize","priority_tier":"operational_target","unit_code":"USD"}], ["goals.Constraint", {"id":"c.lo","name":"Floor","goal":"g.safe","scope_owner":null,"metric_expr":null,"predicate_expr":"staff.ratio >= 10","priority_tier":"safety_harm_floor","non_compensatory":true,"lower_bound":null,"upper_bound":null,"unit_code":"1","source_artifact_id":null,"rationale":"c.lo"}], ["goals.Contribution", {"id":"k.1","source_goal":"g.dept","target_goal":"g.safe","effect":"hurts","rationale":null}]]),
        );
        let spec = compile_optimization_problem(&input).expect("compiles lowered JSON");
        assert_eq!(
            (&spec, spec.to_json()),
            (&record_spec, record_spec.to_json())
        );
        let json = serde_json::to_value(spec.to_json()).expect("spec serializes");
        assert_eq!(json["hardConstraints"][0]["lowerBound"], "10");
        assert_eq!(
            json["lexicographicTiers"][0]["objectives"][0]["targetValue"],
            "2"
        );
        let ids: Vec<_> = spec
            .hard_constraints
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        let tiers: Vec<_> = spec.lexicographic_tiers.iter().map(|t| t.tier).collect();
        let kinds: BTreeSet<_> = spec.conflicts.iter().map(|c| c.kind).collect();
        assert_eq!(ids, ["c.lo", cap_id]);
        assert_eq!(tiers, [T::SafetyHarmFloor, T::OperationalTarget]);
        assert_eq!(spec.decision_variables, ["budget.spend", "staff.ratio"]);
        assert_eq!(spec.unit_bindings["budget.spend"], "EUR");
        assert_eq!(spec.unit_bindings["staff.ratio"], "1");
        let want = [
            K::HardConstraintContradiction,
            K::OpposingObjectives,
            K::PriorityInversion,
            K::UnitDimensionMismatch,
        ];
        assert_eq!(kinds, BTreeSet::from(want));
        let band = compile_records(json!([
            ["goals.Goal", {"id":"g.res","name":"Cash","priority_tier":"safety_harm_floor","scope_owner":"treasury","status":"active"}],
            ["goals.Constraint", {"id":"c.band","name":"Band","goal":"g.res","predicate_expr":"cashflow.reserve >= 100 and cashflow.reserve <= 500","priority_tier":"safety_harm_floor","non_compensatory":true,"unit_code":"USD","rationale":"law.cashflow.band"}],
        ]));
        let c = &band.hard_constraints[0];
        assert_eq!(c.metric_expr.as_deref(), Some("cashflow.reserve"));
        assert_eq!(
            (c.bounds.lower_bound, c.bounds.upper_bound),
            (Some(100), Some(500))
        );
        assert_eq!(
            (c.scope_owner.as_str(), c.source_artifact_id.as_str()),
            ("treasury", "law.cashflow.band")
        );
    });
}
#[test]
fn optimization_bridge_refuses_invalid_inputs_and_compensable_safety() {
    let mut bad = lowered_goals();
    bad["constraints"][0]["nonCompensatory"] = json!(false);
    let input = GoalProgramInput::from_lowered_json(&wire(bad)).expect("decodes a boolean");
    assert_eq!(
        compile_optimization_problem(&input),
        Err(OptimizationCompileError::CompensableSafetyConstraint(
            "c.lo".into()
        ))
    );
    crate::check_property(
        [
            ("objectives", "direction", json!("unknown")),
            ("objectives", "goalId", serde_json::Value::Null),
            ("objectives", "priorityTier", json!("unknown")),
            ("constraints", "lowerBound", json!(1.5)),
            ("contributions", "effect", json!("unknown")),
        ],
        |(group, field, value)| {
            let mut malformed = lowered_goals();
            let record = malformed[group][0].as_object_mut().expect("declaration");
            if value.is_null() {
                record.remove(field);
            } else {
                record.insert(field.to_owned(), value);
            }
            let res = GoalProgramInput::from_lowered_json(&wire(malformed));
            assert!(
                matches!(res, Err(OptimizationCompileError::InvalidInput(_))),
                "{group}.{field}"
            );
        },
    );
}
