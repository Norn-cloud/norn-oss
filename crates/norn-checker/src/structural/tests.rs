use serde_json::{Value, json};

use super::*;

#[allow(clippy::expect_used, reason = "test fixture envelope must decode")]
fn entity(id: &str, kind: &str, props: &Value, immutable: bool) -> ArtifactEnvelope {
    let mut def = json!({"name": id, "properties": props});
    if immutable {
        def["immutable"] = json!(true);
    }
    crate::decode_artifact_json(&json!({
        "irVersion": "0.1", "artifactId": id, "kind": "entity", "namespace": "demo",
        "name": id, "version": "0.1.0", "lifecycle": "draft",
        "scope": {"orgId": "demo", "environmentId": "dev"}, "dependencies": [],
        "provenance": {"source": "authoring_sdk", "sourcePath": "demo.ts"},
        "payload": {"entityVersion": "2.0", (kind): def}
    }))
    .expect("entity envelope")
}

fn prop(id: &str, kind: &str) -> Value {
    json!({"id": id, "type": {"kind": kind}})
}

#[test]
#[allow(clippy::expect_used, reason = "test asserts expected structural match")]
fn root_attributes_and_directed_edge_sources_change_advisory_similarity() {
    let artifacts = [
        entity("demo.A", "objectType", &json!([prop("item", "text")]), true),
        entity(
            "demo.B",
            "objectType",
            &json!([prop("item", "text")]),
            false,
        ),
    ];
    let mut index = StructuralIndex::with_entity_shapes(entity::shapes(&artifacts));
    adapters::index_artifacts(
        &artifacts,
        &[],
        &mut index,
        &mut Vec::new(),
        &mut Vec::new(),
    );
    let matches = index.near_duplicates(1);
    assert!(matches.first().expect("shared property").similarity_bps < 10_000);
    assert_eq!(index.exact_clusters(), []);

    let mut left = StructuralGraph::default();
    let source = left.add_node("first");
    let other = left.add_node("second");
    let target = left.add_node("target");
    let mut right = left.clone();
    left.add_edge(source, target, "writes");
    right.add_edge(other, target, "writes");
    let mut index = StructuralIndex::new();
    index.insert(IrSurface::Trace, "left", &left);
    index.insert(IrSurface::Trace, "right", &right);
    let matches = index.near_duplicates(1);
    let found = matches.first().expect("shared nodes");
    assert_eq!(found.similarity_bps, 6_000);
    assert_eq!(
        found
            .diff
            .missing_features
            .first()
            .expect("missing edge")
            .feature,
        "first -[writes]-> target"
    );
}

#[test]
#[allow(clippy::expect_used, reason = "test asserts expected exact cluster")]
fn equal_wl_histograms_require_a_bijection() {
    let graph = |targets: [usize; 6]| {
        let mut graph = StructuralGraph::default();
        for _ in 0..6 {
            graph.add_node("vertex");
        }
        for (from, to) in targets.into_iter().enumerate() {
            graph.add_edge(from, to, "next");
        }
        graph
    };
    let mut index = StructuralIndex::new();
    index.insert(IrSurface::Trace, "cycle", &graph([1, 2, 3, 4, 5, 0]));
    index.insert(IrSurface::Trace, "triangles", &graph([1, 2, 0, 4, 5, 3]));
    index.insert(IrSurface::Trace, "renamed", &graph([2, 0, 4, 1, 5, 3]));
    let exact = index.exact_clusters();
    assert_eq!(
        exact.first().expect("cycle cluster").members,
        ["cycle", "renamed"]
    );
    let near = index.near_duplicates(7_000);
    assert_eq!(near.len(), 2);
    assert!(near.iter().all(|matched| matched.similarity_bps < 10_000));
}

#[test]
#[allow(clippy::expect_used, reason = "test asserts expected base match")]
fn containment_finds_specializations_and_checks_interface_reuse() {
    let base = entity(
        "demo.Contract",
        "interface",
        &json!([prop("code", "text")]),
        false,
    );
    let candidate = entity(
        "demo.Record",
        "objectType",
        &json!([prop("code", "text"), prop("amount", "integer")]),
        false,
    );
    let report = analyze_structural_with_base(&[candidate], &[base]);
    let matched = report.base_matches.first().expect("contained interface");
    assert_eq!(
        (matched.base_coverage_bps, matched.similarity_bps),
        (10_000, 5_000)
    );
    assert_eq!(matched.diff.missing_features, []);
    assert_eq!(matched.diff.extra_features.len(), 1);
    assert!(
        matched
            .diff
            .extra_features
            .first()
            .expect("extra property")
            .feature
            .contains("amount")
    );
    assert!(matched.suggestion.contains("`implements`"));
    assert_eq!(
        report
            .to_json_value()
            .pointer("/baseMatches/0/baseCoverage"),
        Some(&json!(1.0))
    );
}

#[test]
fn reuse_suggestion_requires_a_compatible_named_contract() {
    let candidate = entity(
        "demo.Record",
        "objectType",
        &json!([prop("one", "text"), prop("two", "integer")]),
        false,
    );
    let incompatible = entity(
        "demo.Contract",
        "interface",
        &json!([
            prop("one", "text"),
            prop("two", "integer"),
            prop("missing", "boolean")
        ]),
        false,
    );
    let parent = entity(
        "demo.Parent",
        "objectType",
        &json!([prop("one", "text")]),
        false,
    );
    let report = analyze_structural_with_base(&[candidate], &[incompatible, parent]);
    assert!(
        report
            .base_matches
            .iter()
            .any(|m| m.base_id == "demo.Parent" && m.suggestion.contains("`extends`"))
    );
    assert!(
        report
            .base_matches
            .iter()
            .any(|m| m.base_id == "demo.Contract"
                && m.suggestion.starts_with("Structurally overlaps"))
    );
}

#[test]
#[allow(
    clippy::expect_used,
    reason = "test asserts expected near-duplicate match"
)]
fn similar_candidate_entities_report_both_sides_of_the_diff() {
    let with_extra = |extra| {
        let mut props: Vec<_> = (0..6)
            .map(|i| prop(&format!("field_{i}"), "integer"))
            .collect();
        props.push(prop("extra", extra));
        json!(props)
    };
    let report = analyze_structural(&[
        entity("demo.Left", "objectType", &with_extra("text"), false),
        entity("demo.Right", "objectType", &with_extra("boolean"), false),
    ]);
    let matched = report.near_duplicates.first().expect("similar entities");
    let weights = |features: &[FeatureCount]| features.iter().map(|f| f.count).sum::<usize>();
    assert_eq!(weights(&matched.diff.shared_features), 13);
    assert_eq!(weights(&matched.diff.extra_features), 2);
    assert_eq!(weights(&matched.diff.missing_features), 2);
    assert!(
        matched
            .diff
            .extra_features
            .iter()
            .all(|f| f.feature.contains("boolean"))
    );
    assert!(
        matched
            .diff
            .missing_features
            .iter()
            .all(|f| f.feature.contains("text"))
    );
}

#[test]
fn posting_and_result_budget_omissions_are_visible() {
    let mut index = StructuralIndex::new();
    for i in 0..128 {
        let mut graph = StructuralGraph::default();
        for _ in 0..8 {
            graph.add_node("shared");
        }
        graph.add_node(format!("unique_{i}"));
        index.insert(IrSurface::Trace, &format!("unit_{i}"), &graph);
    }
    let (near_duplicates, near_duplicate_stats) = matching::peer_matches(&index, &[], 7_000);
    let retained = near_duplicates.len();
    let report = StructuralReport {
        near_duplicates,
        near_duplicate_stats,
        ..StructuralReport::default()
    };
    let value = report.to_json_value();
    let stats = &value["comparisonStats"]["nearDuplicates"];
    assert_eq!(stats["compared"], matching::PAIR_BUDGET);
    assert_eq!(
        stats["omitted"],
        8_128_usize.saturating_sub(matching::PAIR_BUDGET)
    );
    assert_eq!(
        stats["truncated"],
        matching::PAIR_BUDGET.saturating_sub(retained)
    );
    assert_eq!(stats["budgetExhausted"], true);
}
