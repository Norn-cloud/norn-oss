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

use norn_ir::ObjectTypeDef;
use norn_projections::{
    ContributionEffect, GoalConstraintDecl, GoalContributionDecl, GoalObjectiveDecl,
    GoalProgramInput, LIFECYCLE_DIAGRAM_DIR, OptimizationCompileError, OptimizationDirection,
    PriorityTier, compile_optimization_problem, declared_lifecycle_diagrams,
    lifecycle_state_diagram,
};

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

#[test]
fn optimization_compiler_enforces_lexicographic_tiers_and_detects_conflicts() {
    let mk_c =
        |id: &str, goal: &str, m: &str, t: PriorityTier, nc: bool, lo, hi| GoalConstraintDecl {
            id: id.into(),
            goal_id: goal.into(),
            scope_owner: "moh".into(),
            metric_expr: Some(m.into()),
            predicate_expr: format!("{m} >= 0"),
            priority_tier: t,
            non_compensatory: nc,
            lower_bound: lo,
            upper_bound: hi,
            unit_code: Some("1".into()),
            source_artifact_id: id.into(),
        };
    let mk_o = |id: &str, goal: &str, d: OptimizationDirection, t: PriorityTier, u: &str| {
        GoalObjectiveDecl {
            id: id.into(),
            goal_id: goal.into(),
            scope_owner: goal.into(),
            metric_expr: "budget.spend".into(),
            direction: d,
            priority_tier: t,
            target_value: None,
            lower_bound: None,
            upper_bound: None,
            unit_code: Some(u.into()),
            weight: 1,
            epsilon_tolerance: None,
        }
    };
    let mut bad = GoalProgramInput::default();
    bad.constraints.push(mk_c(
        "c.bad",
        "g.safe",
        "er.harm",
        PriorityTier::SafetyHarmFloor,
        false,
        None,
        Some(0),
    ));
    assert_eq!(
        compile_optimization_problem(&bad),
        Err(OptimizationCompileError::CompensableSafetyConstraint(
            "c.bad".into()
        ))
    );

    let mut prog = GoalProgramInput::default();
    prog.goal_tiers.extend([
        ("g.safe".into(), PriorityTier::SafetyHarmFloor),
        ("g.dept".into(), PriorityTier::OperationalTarget),
    ]);
    prog.constraints.extend([
        mk_c(
            "c.lo",
            "g.safe",
            "staff.ratio",
            PriorityTier::SafetyHarmFloor,
            true,
            Some(10),
            None,
        ),
        mk_c(
            "c.hi",
            "g.dept",
            "staff.ratio",
            PriorityTier::OperationalTarget,
            true,
            None,
            Some(5),
        ),
    ]);
    prog.objectives.extend([
        mk_o(
            "o.cost",
            "g.dept",
            OptimizationDirection::Minimize,
            PriorityTier::OperationalTarget,
            "USD",
        ),
        mk_o(
            "o.care",
            "g.safe",
            OptimizationDirection::Maximize,
            PriorityTier::SafetyHarmFloor,
            "EUR",
        ),
    ]);
    prog.contributions.push(GoalContributionDecl {
        id: "k.1".into(),
        source_goal_id: "g.dept".into(),
        target_goal_id: "g.safe".into(),
        effect: ContributionEffect::Hurts,
    });
    let spec = compile_optimization_problem(&prog).expect("compiles");
    let tiers: Vec<_> = spec.lexicographic_tiers.iter().map(|t| t.tier).collect();
    assert_eq!(
        tiers,
        vec![
            PriorityTier::SafetyHarmFloor,
            PriorityTier::OperationalTarget
        ]
    );
    assert_eq!(
        spec.conflicts
            .iter()
            .map(|c| c.kind)
            .collect::<BTreeSet<_>>()
            .len(),
        4
    );
}
