#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration scenarios"
)]
use crate::checker_fixture::check_set as findings;
use crate::checker_fixture::ints;
use crate::ir_fixture as ir;
use norn_checker::EntityArtifactSetContext;
use norn_ir::{ArtifactEnvelope, ResourceLimitProfile};
use norn_testkit::hegel::generators as gs;
use serde_json::json;
use std::collections::BTreeSet;

const CORE_PROGRAMS: &str = include_str!("../../../fixtures/ir/defined-concept-test-programs.json");

fn core_program(name: &str) -> serde_json::Value {
    serde_json::from_str::<serde_json::Value>(CORE_PROGRAMS).expect("fixtures")["programs"][name]
        .clone()
}

fn declaration(id: &str, version: &str, dependencies: &[(&str, &str)]) -> ArtifactEnvelope {
    serde_json::from_value(ir::Envelope::draft(id, "defined_concept", "test", "Class", version).depending_on(json!(dependencies.iter().map(|(id, version)| json!({
            "artifactId":id, "version":version, "kind":"defined_concept", "required":true
        })).collect::<Vec<_>>())).payload(json!({"id":id, "version":version,
            "base":{"artifactId":"test.Item.entity", "version":"1.0.0", "member":{"kind":"type", "typeName":"test.Item"}},
            "predicate":core_program("true"), "bounds":ResourceLimitProfile::norn_limits_v1(),
            "dependencies":dependencies.iter().map(|(id, version)| json!({
                "artifactId":id, "version":version, "member":{"kind":"artifact"}
            })).collect::<Vec<_>>()}))).expect("wire declaration")
}
fn cycles(candidates: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<String> {
    findings(candidates, base)
        .into_iter()
        .filter(|finding| finding.code.as_str() == "core.graph.cycle")
        .filter_map(|finding| finding.artifact_id)
        .collect()
}

#[test]
fn classification_cycle_matches_transitive_closure() {
    crate::checker_fixture::hegel(256, |tc| {
        let bits = tc.draw(
            gs::vecs(gs::weighted_booleans(0.1))
                .min_size(144)
                .max_size(144),
        );
        let dag = tc.draw(gs::booleans());
        let names: Vec<_> = (0..12).map(|i| format!("test.c{i}")).collect();
        let edge = |i: usize, j: usize| bits[i * 12 + j] && j != i && (!dag || j < i);
        let mut reach: Vec<Vec<bool>> = (0..12)
            .map(|i| (0..12).map(|j| edge(i, j)).collect())
            .collect();
        let declare = |(i, row): (usize, &Vec<bool>)| {
            let deps = (0..12)
                .filter(|j| row[*j])
                .map(|j| (names[j].as_str(), "1.0.0"));
            declaration(&names[i], "1.0.0", &deps.collect::<Vec<_>>())
        };
        let declarations: Vec<_> = reach.iter().enumerate().map(declare).collect();
        for (k, i, j) in (0..1728).map(|n| (n / 144, n / 12 % 12, n % 12)) {
            reach[i][j] |= reach[i][k] && reach[k][j];
        }
        let acyclic = !(0..12).any(|i| reach[i][i]);
        assert_eq!(cycles(&declarations, &[]).is_empty(), acyclic);
    });
}

fn item() -> ArtifactEnvelope {
    serde_json::from_value(
        ir::Envelope::draft("test.Item.entity", "entity", "test", "Item", "1.0.0").payload(
            ir::entity(ir::object_type(
                "test.Item",
                json!([ir::primitive_property("amount", "integer")]),
            )),
        ),
    )
    .expect("base entity")
}
fn qualified() -> ArtifactEnvelope {
    let mut wire = serde_json::to_value(declaration("test.HighValue", "1.0.0", &[])).expect("wire");
    wire["dependencies"] = json!([ir::dependency("test.Item.entity", "entity", "1.0.0")]);
    wire["payload"]["predicate"] = core_program("amount-gt-100");
    serde_json::from_value(wire).expect("qualified declaration")
}

#[test]
fn excessive_resource_bounds_never_admit() {
    const PATHS: &str = "decide/cpu_p99_micros decide/fuel_envelope_micros decide/fuel_units \
        turn/cpu_p99_micros turn/fuel_units slice/max_canonical_bytes slice/max_records \
        slice/max_relation_depth slice/qualification_ceiling_bytes memory/max_turn_working_bytes \
        memory/live_footprint_target_bytes envelope/max_output_bytes envelope/max_events \
        envelope/max_commands envelope/max_timers helper/cpu_p99_micros \
        helper/aggregate_micros_per_decision helper/max_guest_memory_bytes";
    let paths: Vec<_> = PATHS
        .split_whitespace()
        .map(|path| format!("/{path}"))
        .collect();
    assert_eq!(paths.len(), 18);
    crate::checker_fixture::hegel(256, |tc| {
        let extra = tc.draw(ints(1_u64, 999_999));
        let path = tc.draw(gs::sampled_from(paths.clone()));
        let mut wire = serde_json::to_value(qualified()).expect("wire");
        let mut bounds =
            serde_json::to_value(ResourceLimitProfile::norn_limits_v1()).expect("limits");
        let field = bounds.pointer_mut(&path).expect("profile field");
        *field = json!(field.as_u64().expect("integer cap").saturating_add(extra));
        wire["payload"]["bounds"] = bounds;
        let class = serde_json::from_value(wire).expect("wire remains typed");
        let refused = |d: &norn_checker::Diagnostic| {
            d.code.as_str() == "core.graph.incomplete_classification"
        };
        assert!(findings(&[class], &[item()]).iter().any(refused));
    });
}

fn classifier(wire: serde_json::Value) -> norn_checker::classification::Classifier {
    norn_checker::classification::Classifier::prepare(
        &serde_json::from_value(wire).expect("class"),
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &[item()],
            tenant: None,
        },
    )
    .expect("admitted classifier")
}
fn row(id: &str, amount: i64) -> (String, norn_ir::RuntimeValue) {
    (
        id.into(),
        norn_ir::RuntimeValue::from_json_text(format!("{{\"amount\":{amount}}}")).expect("row"),
    )
}

#[test]
fn graph_classify_matches_recompute_over_original_ids() {
    crate::checker_fixture::hegel(256, |tc| {
        let amounts = tc.draw(gs::vecs(ints(-1000_i64, 999)).max_size(39));
        let class = classifier(serde_json::to_value(qualified()).expect("wire"));
        let rows: Vec<_> = amounts
            .iter()
            .enumerate()
            .map(|(i, a)| row(&i.to_string(), *a))
            .collect();
        let over = amounts.iter().enumerate().filter(|(_, a)| **a > 100);
        let expected: BTreeSet<_> = over.map(|(i, _)| i.to_string()).collect();
        assert_eq!(class.classify(&rows, true).expect("complete"), expected);
        assert!(class.classify(&rows, false).is_err());
    });
}
