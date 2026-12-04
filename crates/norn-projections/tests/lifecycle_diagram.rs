#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

//! Declared lifecycle → Mermaid state diagram, and the
//! business-facing diagram artifacts with their goldens.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use norn_ir::{JsonValue, ObjectTypeDef};
use norn_projections::{
    GoalConflictKind as K, GoalProgramInput, LIFECYCLE_DIAGRAM_DIR, OptimizationCompileError,
    PriorityTier as T, compile_optimization_problem, declared_lifecycle_diagrams,
    lifecycle_state_diagram,
};
use serde_json::json;

const UPDATE_ENV: &str = "NORN_PROJECTIONS_UPDATE_GOLDENS";

fn load_fixture(rel: &str) -> ObjectTypeDef {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    serde_json::from_str(&std::fs::read_to_string(path).expect("fixture reads"))
        .expect("fixture decodes")
}
fn purchase_order() -> ObjectTypeDef {
    load_fixture("../../fixtures/ir/entity-v2/object-types/purchase-order.object-type.json")
}
fn rush_purchase_order() -> ObjectTypeDef {
    load_fixture("../../fixtures/ir/entity-v2/object-types/rush-purchase-order.object-type.json")
}
fn golden_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

#[test]
fn lifecycle_state_labels_are_escaped() {
    let lifecycle = serde_json::from_value(serde_json::json!({
        "property": "stage", "initial": ["on \"hold\"; #1"], "terminal": ["done: ok"],
        "transitions": [{ "id": "finish", "from": ["on \"hold\"; #1"], "to": "done: ok" }]
    }))
    .expect("decodes");
    assert_eq!(
        lifecycle_state_diagram(&[], &lifecycle),
        "stateDiagram-v2\n    state \"on #quot;hold#quot;#59; #35;1\" as s0\n    state \"done#58; ok\" as s1\n    [*] --> s0\n    s0 --> s1 : finish\n    s1 --> [*]\n"
    );
}

#[test]
fn lifecycle_diagram_artifacts_match_their_goldens() {
    let diagrams: Vec<_> = [purchase_order(), rush_purchase_order()]
        .iter()
        .flat_map(declared_lifecycle_diagrams)
        .collect();
    let paths: Vec<&str> = diagrams.iter().map(|d| d.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "projections/lifecycles/commerce.PurchaseOrder.status.mmd",
            "projections/lifecycles/commerce.PurchaseOrder.payment_status.mmd",
            "projections/lifecycles/commerce.RushPurchaseOrder.status.mmd",
        ]
    );
    let root = golden_root();
    let update = std::env::var_os(UPDATE_ENV).is_some();
    if update {
        std::fs::create_dir_all(root.join(LIFECYCLE_DIAGRAM_DIR)).expect("golden dir");
    }
    for diagram in &diagrams {
        let path = root.join(&diagram.path);
        if update {
            std::fs::write(&path, &diagram.mermaid).expect("golden writes");
        }
        let golden = std::fs::read_to_string(&path).expect("missing golden");
        assert_eq!(golden, diagram.mermaid, "{} is stale", diagram.path);
    }
    let on_disk: BTreeSet<String> = std::fs::read_dir(root.join(LIFECYCLE_DIAGRAM_DIR))
        .expect("golden dir")
        .map(|e| {
            format!(
                "{LIFECYCLE_DIAGRAM_DIR}/{}",
                e.expect("entry").file_name().to_string_lossy()
            )
        })
        .collect();
    assert_eq!(
        on_disk,
        paths
            .iter()
            .map(|p| (*p).to_owned())
            .collect::<BTreeSet<_>>()
    );
}

#[test]
fn a_lifecycle_over_an_inherited_property_has_no_declared_diagram() {
    let mut rush = rush_purchase_order();
    rush.properties.clear();
    assert_eq!(declared_lifecycle_diagrams(&rush), Vec::new());
}

#[test]
fn duplicate_states_are_deduplicated_and_front_matter_strips_newlines() {
    let lifecycle = serde_json::from_value(serde_json::json!({
        "property": "status", "initial": ["open"], "terminal": ["closed"],
        "transitions": [{ "id": "close", "from": ["open"], "to": "closed" }]
    }))
    .expect("decodes");
    let diagram = norn_projections::lifecycle_diagram(
        "acme.Order\n---\nmalicious: true",
        &["open", "open", "closed"],
        &lifecycle,
    );
    assert_eq!(diagram.mermaid.matches("state \"open\"").count(), 1);
    assert!(
        !diagram
            .mermaid
            .split("---")
            .nth(1)
            .expect("fm")
            .trim()
            .contains('\n')
    );
}

fn wire(value: serde_json::Value) -> JsonValue {
    serde_json::from_value(value).expect("goal JSON")
}

fn lowered_goals() -> serde_json::Value {
    json!({
        "goalTiers": { "g.safe": "safety_harm_floor", "g.dept": "operational_target" },
        "objectives": [
            {"id":"o.cost","goalId":"g.dept","scopeOwner":"dept","metricExpr":"budget.spend","direction":"minimize","priorityTier":"operational_target","unitCode":"USD","weight":1},
            {"id":"o.care","goalId":"g.safe","scopeOwner":"org","metricExpr":"budget.spend","direction":"maximize","priorityTier":"safety_harm_floor","unitCode":"EUR","weight":1,"targetValue":2,"epsilonTolerance":0}
        ],
        "constraints": [
            {"id":"c.lo","goalId":"g.safe","scopeOwner":"org","metricExpr":"staff.ratio","predicateExpr":"staff.ratio >= 10","priorityTier":"safety_harm_floor","nonCompensatory":true,"lowerBound":10,"unitCode":"1","sourceArtifactId":"c.lo"},
            {"id":"c.hi","goalId":"g.dept","scopeOwner":"dept","metricExpr":"staff.ratio","predicateExpr":"staff.ratio <= 5","priorityTier":"legal_normative","nonCompensatory":true,"upperBound":5,"unitCode":"1","sourceArtifactId":"c.hi"}
        ],
        "contributions": [{"id":"k.1","sourceGoalId":"g.dept","targetGoalId":"g.safe","effect":"hurts"}]
    })
}

fn compile_records(value: serde_json::Value) -> norn_projections::OptimizationProblemSpec {
    let records: Vec<(String, JsonValue)> = serde_json::from_value(value).expect("record payloads");
    let refs: Vec<_> = records.iter().map(|(k, v)| (k.as_str(), v)).collect();
    let input = GoalProgramInput::from_goal_records(&refs).expect("projects records");
    compile_optimization_problem(&input).expect("compiles records")
}

#[test]
fn optimization_compiler_enforces_lexicographic_tiers_and_detects_conflicts() {
    let input = GoalProgramInput::from_lowered_json(&wire(lowered_goals())).expect("lowers");
    let record_spec = compile_records(json!([
        ["goals.Constraint", {"id":"c.hi","name":"Cap","goal_id":"g.dept","metric_expr":"staff.ratio","predicate_expr":"staff.ratio <= 5","priority_tier":"legal_normative","non_compensatory":true,"upper_bound":5,"unit_code":"1","source_artifact_id":"c.hi","rationale":"cap"}],
        ["goals.Goal", {"id":"g.safe","name":"Safety","priority_tier":"safety_harm_floor","scope_owner":"org","status":"active"}],
        ["goals.Goal", {"id":"g.dept","name":"Ops","priority_tier":"operational_target","scope_owner":"dept","status":"active"}],
        ["goals.Objective", {"id":"o.care","name":"Care","goal":"g.safe","scope_owner":"org","metric_expr":"budget.spend","direction":"maximize","priority_tier":"safety_harm_floor","unit_code":"EUR","target_value":2,"epsilon_tolerance":0,"upper_bound":null,"weight":null}],
        ["goals.Objective", {"id":"o.cost","name":"Cost","goal":"g.dept","scope_owner":"dept","metric_expr":"budget.spend","direction":"minimize","priority_tier":"operational_target","unit_code":"USD"}],
        ["goals.Constraint", {"id":"c.lo","name":"Floor","goal":"g.safe","scope_owner":null,"metric_expr":null,"predicate_expr":"staff.ratio >= 10","priority_tier":"safety_harm_floor","non_compensatory":true,"lower_bound":null,"upper_bound":null,"unit_code":"1","source_artifact_id":null,"rationale":"c.lo"}],
        ["goals.Contribution", {"id":"k.1","source_goal":"g.dept","target_goal":"g.safe","effect":"hurts","rationale":null}],
    ]));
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
    assert_eq!(ids, ["c.lo", "c.hi"]);
    assert_eq!(tiers, [T::SafetyHarmFloor, T::OperationalTarget]);
    assert_eq!(spec.decision_variables, ["budget.spend", "staff.ratio"]);
    assert_eq!(
        (
            spec.unit_bindings["budget.spend"].as_str(),
            spec.unit_bindings["staff.ratio"].as_str()
        ),
        ("EUR", "1")
    );
    assert_eq!(
        kinds,
        BTreeSet::from([
            K::HardConstraintContradiction,
            K::OpposingObjectives,
            K::PriorityInversion,
            K::UnitDimensionMismatch
        ])
    );
    let band = compile_records(json!([
        ["goals.Goal", {"id":"g.res","name":"Cash","priority_tier":"safety_harm_floor","scope_owner":"treasury","status":"active"}],
        ["goals.Constraint", {"id":"c.band","name":"Band","goal":"g.res","predicate_expr":"cashflow.reserve >= 100 and cashflow.reserve <= 500","priority_tier":"safety_harm_floor","non_compensatory":true,"unit_code":"USD","rationale":"law.cashflow.band"}],
    ]));
    let c = &band.hard_constraints[0];
    assert_eq!(
        (c.metric_expr.as_deref(), c.lower_bound, c.upper_bound),
        (Some("cashflow.reserve"), Some(100), Some(500))
    );
    assert_eq!(
        (c.scope_owner.as_str(), c.source_artifact_id.as_str()),
        ("treasury", "law.cashflow.band")
    );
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
    for (group, field, value) in [
        ("objectives", "direction", json!("unknown")),
        ("objectives", "goalId", serde_json::Value::Null),
        ("objectives", "priorityTier", json!("unknown")),
        ("constraints", "lowerBound", json!(1.5)),
        ("contributions", "effect", json!("unknown")),
    ] {
        let mut malformed = lowered_goals();
        let record = malformed[group][0].as_object_mut().expect("declaration");
        if value.is_null() {
            record.remove(field);
        } else {
            record.insert(field.to_owned(), value);
        }
        assert!(
            matches!(
                GoalProgramInput::from_lowered_json(&wire(malformed)),
                Err(OptimizationCompileError::InvalidInput(_))
            ),
            "{group}.{field}"
        );
    }
}
