#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration scenarios"
)]
use crate::checker_fixture::check_set as findings;
use crate::ir_fixture as ir;
use norn_checker::EntityArtifactSetContext;
use norn_ir::{ArtifactEnvelope, ResourceLimitProfile};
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

proptest::proptest! {
    #[test]
    fn classification_cycle_matches_transitive_closure(bits in proptest::collection::vec(proptest::bool::weighted(0.1), 144), dag in proptest::bool::ANY) {
        let names: Vec<_> = (0..12).map(|i| format!("test.c{i}")).collect();
        let mut reach: Vec<Vec<bool>> = bits.chunks(12).enumerate().map(|(i, row)|
            row.iter().enumerate().map(|(j, edge)| *edge && j != i && (!dag || j < i)).collect()).collect();
        let declarations: Vec<_> = reach.iter().enumerate().map(|(i, row)| declaration(&names[i], "1.0.0",
            &row.iter().enumerate().filter(|(_, edge)| **edge)
                .map(|(j, _)| (names[j].as_str(), "1.0.0")).collect::<Vec<_>>())).collect();
        for k in 0..12 { for i in 0..12 { for j in 0..12 {
            reach[i][j] |= reach[i][k] && reach[k][j];
        } } }
        proptest::prop_assert_eq!(cycles(&declarations, &[]).is_empty(), !(0..12).any(|i| reach[i][i]));
    }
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

proptest::proptest! {
    #[test]
    fn excessive_resource_bounds_never_admit(extra in 1_u64..1_000_000, slot in 0_usize..18) {
        let paths = [
            "/decide/cpu_p99_micros", "/decide/fuel_envelope_micros", "/decide/fuel_units",
            "/turn/cpu_p99_micros", "/turn/fuel_units", "/slice/max_canonical_bytes",
            "/slice/max_records", "/slice/max_relation_depth", "/slice/qualification_ceiling_bytes",
            "/memory/max_turn_working_bytes", "/memory/live_footprint_target_bytes",
            "/envelope/max_output_bytes", "/envelope/max_events", "/envelope/max_commands",
            "/envelope/max_timers", "/helper/cpu_p99_micros", "/helper/aggregate_micros_per_decision",
            "/helper/max_guest_memory_bytes",
        ];
        let mut wire = serde_json::to_value(qualified()).expect("wire");
        let mut bounds = serde_json::to_value(ResourceLimitProfile::norn_limits_v1()).expect("limits");
        let field = bounds.pointer_mut(paths[slot]).expect("profile field");
        *field = json!(field.as_u64().expect("integer cap").saturating_add(extra));
        wire["payload"]["bounds"] = bounds;
        let class = serde_json::from_value(wire).expect("wire remains typed");
        proptest::prop_assert!(findings(&[class], &[item()]).iter()
            .any(|d| d.code.as_str() == "core.graph.incomplete_classification"));
    }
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

proptest::proptest! {
    #[test]
    fn graph_classify_matches_recompute_over_original_ids(amounts in proptest::collection::vec(-1000_i64..1000, 0..40)) {
        let class = classifier(serde_json::to_value(qualified()).expect("wire"));
        let rows: Vec<_> = amounts.iter().enumerate().map(|(i, amount)| row(&i.to_string(), *amount)).collect();
        let expected: BTreeSet<_> = amounts.iter().enumerate().filter(|(_, amount)| **amount > 100)
            .map(|(i, _)| i.to_string()).collect();
        proptest::prop_assert_eq!(class.classify(&rows, true).expect("complete"), expected);
        proptest::prop_assert!(class.classify(&rows, false).is_err());
    }
}
