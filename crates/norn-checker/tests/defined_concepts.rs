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
#[test]
fn forward_dependencies_are_acyclic() {
    let a = declaration("test.a", "1.0.0", &[("test.b", "1.0.0")]);
    let b = declaration("test.b", "1.0.0", &[]);
    assert_eq!(cycles(&[a.clone(), b.clone()], &[]).len(), 0);
    assert_eq!(cycles(&[b, a.clone()], &[]).len(), 0);
    assert_eq!(norn_checker::check_artifact(&a), []);
}
#[test]
fn self_and_retained_classification_cycles_refuse() {
    let a = declaration("test.a", "1.0.0", &[("test.a", "1.0.0")]);
    assert_eq!(cycles(&[a], &[]), ["test.a"]);
    let a = declaration("test.a", "1.0.0", &[("test.b", "1.0.0")]);
    let b = declaration("test.b", "1.0.0", &[("test.a", "1.0.0")]);
    assert_eq!(
        cycles(std::slice::from_ref(&a), std::slice::from_ref(&b)),
        ["test.a"]
    );
    assert_eq!(cycles(&[b, a], &[]), ["test.a"]);
}
#[test]
fn retained_versions_and_ambiguous_identities_never_select_a_cycle_target() {
    let a = declaration("test.a", "2.0.0", &[("test.b", "1.0.0")]);
    let b = declaration("test.b", "1.0.0", &[("test.a", "1.0.0")]);
    let old = declaration("test.a", "1.0.0", &[]);
    assert_eq!(cycles(&[a.clone(), b], &[old]).len(), 0);
    let b = declaration("test.b", "1.0.0", &[("test.a", "2.0.0")]);
    assert_eq!(cycles(&[a, b.clone(), b], &[]).len(), 0);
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
#[test]
fn cross_artifact_admission_types_a_pure_boolean_over_the_exact_base() {
    let base = item();
    let mut newer = serde_json::to_value(&base).expect("wire");
    newer["version"] = json!("2.0.0");
    newer["payload"]["objectType"]["properties"][0]["type"] = json!({"kind":"text"});
    let mut with_member = serde_json::to_value(qualified()).expect("wire");
    with_member["payload"]["dependencies"] = json!([{"artifactId":"test.Item.entity", "version":"1.0.0",
        "member":{"kind":"property", "typeName":"test.Item", "property":"amount"}}]);
    let mut interface = serde_json::to_value(&base).expect("wire");
    interface["payload"] = ir::interface(interface["payload"]["objectType"].take());
    let decode = |wire| serde_json::from_value::<ArtifactEnvelope>(wire).expect("artifact");
    for (class, installed) in [
        (qualified(), vec![base.clone()]),
        (qualified(), vec![base.clone(), decode(newer)]),
        (decode(with_member), vec![base.clone()]),
        (qualified(), vec![decode(interface)]),
    ] {
        assert_eq!(findings(&[class], &installed), []);
    }
    assert_eq!(findings(&[base, qualified()], &[]), []);
}
#[test]
fn classification_uses_only_the_pinned_parent_domain() {
    let parent = |version, kind| {
        serde_json::from_value(
            ir::Envelope::draft("test.Parent.entity", "entity", "test", "Parent", version).payload(
                ir::entity(ir::object_type(
                    "test.Parent",
                    json!([ir::primitive_property("amount", kind)]),
                )),
            ),
        )
        .expect("parent")
    };
    for (version, valid) in [("1.0.0", true), ("2.0.0", false), ("3.0.0", false)] {
        let child = ir::Envelope::draft("test.Item.entity", "entity", "test", "Item", "1.0.0")
            .depending_on(json!([ir::dependency(
                "test.Parent.entity",
                "entity",
                version
            )]))
            .payload(ir::entity(
                json!({"name":"test.Item","extends":"test.Parent"}),
            ));
        let base = [
            serde_json::from_value::<ArtifactEnvelope>(child).expect("child"),
            parent("1.0.0", "integer"),
            parent("2.0.0", "text"),
        ];
        let diagnostics = findings(&[qualified()], &base);
        if valid {
            assert_eq!(diagnostics, []);
        } else {
            assert!(
                diagnostics
                    .iter()
                    .any(|d| d.code.as_str() == "core.graph.incomplete_classification"),
                "{version}: {diagnostics:?}"
            );
        }
    }
}
#[test]
fn missing_pins_members_types_and_unbounded_or_impure_predicates_refuse() {
    let original = serde_json::to_value(qualified()).expect("wire");
    let mut legacy = original.clone();
    legacy["payload"]["predicate"] = json!("fetch('https://example.com')");
    let raw = serde_json::from_value(legacy).expect("envelope retains raw fields");
    assert!(
        findings(&[raw], &[item()])
            .iter()
            .any(|d| d.code.as_str() == "defined_concept.validation.invalid_payload")
    );
    for (pointer, value) in [
        ("/dependencies", json!([])),
        ("/dependencies/0/required", json!(false)),
        ("/dependencies/0/version", json!("2.0.0")),
        ("/dependencies/0/kind", json!("defined_concept")),
        ("/payload/version", json!("2.0.0")),
        ("/payload/base/member/typeName", json!("test.Absent")),
        ("/payload/base/member", json!({"kind":"artifact"})),
        (
            "/payload/dependencies",
            json!([{"artifactId":"test.Item.entity", "version":"1.0.0",
            "member":{"kind":"property", "typeName":"test.Item", "property":"absent"}}]),
        ),
        ("/payload/predicate", core_program("amount-read")),
        ("/payload/predicate", core_program("unknown-amount-gt-zero")),
        ("/payload/predicate", core_program("parameter")),
        ("/payload/predicate", core_program("foreign")),
        ("/payload/bounds/id", json!("unadmitted")),
        ("/payload/bounds/decide/fuel_units", json!(1)),
    ] {
        let mut wire = original.clone();
        *wire.pointer_mut(pointer).expect("field") = value;
        let class = serde_json::from_value(wire).expect("wire remains typed");
        assert!(
            findings(&[class], &[item()])
                .iter()
                .any(|d| d.code.as_str() == "core.graph.incomplete_classification"),
            "{pointer}"
        );
    }
    assert_ne!(findings(&[qualified()], &[]), []);
    let base = item();
    assert_ne!(findings(&[qualified()], &[base.clone(), base]), []);
    let mut pinned = serde_json::to_value(item()).expect("wire");
    pinned["dependencies"] = json!([ir::dependency("test.amounts", "entity", "1.0.0")]);
    pinned["payload"]["objectType"]["properties"][0]["type"] =
        json!({"kind":"ref", "name":"test.amount"});
    let mut catalog = pinned.clone();
    catalog["artifactId"] = json!("test.amounts");
    catalog["dependencies"] = json!([]);
    catalog["payload"] = json!({"entityVersion":"2.0", "propertyTypes":[{"name":"test.amount", "type":{"kind":"integer"}}]});
    let pinned = serde_json::from_value(pinned).expect("base");
    let catalog: ArtifactEnvelope = serde_json::from_value(catalog).expect("catalog");
    assert!(
        findings(&[qualified()], &[pinned, catalog.clone(), catalog])
            .iter()
            .any(|d| d.code.as_str() == "core.graph.incomplete_classification")
    );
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
#[test]
fn graph_classify_keeps_base_ids_and_membership_exit_is_a_pure_read() {
    let class = classifier(serde_json::to_value(qualified()).expect("wire"));
    let original = [row("lot-7", 101)];
    assert_eq!(
        class.classify(&original, true).expect("complete"),
        BTreeSet::from(["lot-7".into()])
    );
    let exited = class.classify(&[row("lot-7", 99)], true).expect("complete");
    assert_eq!(exited, BTreeSet::new());
    assert_eq!(original, [row("lot-7", 101)]);
    assert_eq!(class.definitions().len(), 2);
}
#[test]
fn graph_classify_refuses_partial_missing_duplicate_and_exhausted_inputs() {
    let wire = serde_json::to_value(qualified()).expect("wire");
    let class = classifier(wire.clone());
    let absent = norn_ir::RuntimeValue::Object(std::collections::BTreeMap::new());
    for (rows, complete) in [
        (vec![], false),
        (vec![("unknown".into(), absent)], true),
        (vec![row("same", 101), row("same", 99)], true),
    ] {
        assert!(class.classify(&rows, complete).is_err());
    }
    for (pointer, cap) in [
        ("/payload/bounds/slice/max_records", 1),
        ("/payload/bounds/slice/max_canonical_bytes", 1),
    ] {
        let mut bounded = wire.clone();
        *bounded.pointer_mut(pointer).expect("cap") = json!(cap);
        let class = classifier(bounded);
        let rows = [row("a", 101), row("b", 101)];
        assert!(class.classify(&rows, true).is_err());
    }
    let mut bounded = wire;
    bounded["payload"]["bounds"]["decide"]["fuel_units"] = json!(1000);
    let class = classifier(bounded);
    let rows: Vec<_> = (0..1000).map(|i| row(&i.to_string(), 101)).collect();
    assert!(class.classify(&rows, true).is_err());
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
