#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration-test crate"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

//! Lifecycle validation codes, guard narrowing, and interface inheritance.

use crate::checker_fixture::code_pointers;
use crate::ir_fixture as ir;
use serde_json::json;
use std::collections::BTreeSet;

use norn_checker::{EntityContext, EntityModel, check_entity_model, lifecycles::codes};
use norn_ir::{ExtensionNamespace, InterfaceDef, ObjectTypeDef, PropertyTypeName};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/ir/entity-v2");

fn read(path: &str) -> String {
    std::fs::read_to_string(format!("{FIXTURES}/{path}"))
        .unwrap_or_else(|error| panic!("{path} should be readable: {error}"))
}

fn purchase_order() -> ObjectTypeDef {
    serde_json::from_str(&read("object-types/purchase-order.object-type.json"))
        .expect("purchase order JSON")
}

fn typed_guard(name: &str) -> serde_json::Value {
    serde_json::from_str::<serde_json::Value>(include_str!("fixtures/lifecycle-typed-guards.json"))
        .expect("typed lifecycle guard fixtures")["guards"][name]
        .clone()
}

/// Check `object_types` as a layer over the base `base`, for `tenant`.
fn run(
    object_types: &[ObjectTypeDef],
    base: &[ObjectTypeDef],
    tenant: Option<&str>,
) -> Vec<(String, String)> {
    let registry = BTreeSet::<PropertyTypeName>::new();
    let tenant = tenant.map(|namespace| ExtensionNamespace(namespace.to_owned()));
    let context = EntityContext {
        catalog: &[],
        registry: &registry,
        base: EntityModel {
            object_types: base,
            ..EntityModel::EMPTY
        },
        tenant: tenant.as_ref(),
    };
    let model = EntityModel {
        object_types,
        ..EntityModel::EMPTY
    };
    code_pointers(check_entity_model(&model, &context))
}

fn model_types(value: &serde_json::Value) -> Vec<ObjectTypeDef> {
    serde_json::from_value(value["objectTypes"].clone()).expect("object types decode")
}

#[test]
fn every_lifecycle_code_has_a_negative_fixture() {
    let manifest: serde_json::Value =
        serde_json::from_str(&read("lifecycles/invalid/manifest.json")).expect("manifest");
    let base = [purchase_order()];
    let mut covered = BTreeSet::from([codes::UNDECLARED_WRITE.to_owned()]);
    let fixtures = manifest["fixtures"].as_array().expect("fixture list");
    for fixture in fixtures {
        let file = fixture["file"].as_str().expect("file");
        let code = fixture["code"].as_str().expect("code");
        let at = fixture["error_at"].as_str().expect("error_at");
        let document: serde_json::Value =
            serde_json::from_str(&read(&format!("lifecycles/invalid/{file}"))).expect("JSON");
        assert_eq!(
            run(&model_types(&document), &base, fixture["tenant"].as_str()),
            vec![(code.to_owned(), at.to_owned())],
            "{file}"
        );
        covered.insert(code.to_owned());
    }
    let mut invalid = purchase_order();
    invalid.lifecycles[0].transitions[0].guard_refusal_code =
        Some("not.registered.code".to_owned());
    assert!(
        run(&[invalid], &[], None)
            .iter()
            .any(|(code, _)| code == codes::INVALID_GUARD_DIAGNOSTIC)
    );
    covered.insert(codes::INVALID_GUARD_DIAGNOSTIC.to_owned());
    let files = std::fs::read_dir(format!("{FIXTURES}/lifecycles/invalid"))
        .expect("fixture directory")
        .count();
    assert_eq!(
        files,
        fixtures.len() + 1,
        "every fixture is in the manifest"
    );
    let registered: BTreeSet<String> = norn_checker::codes::REGISTRY
        .iter()
        .map(|entry| entry.code)
        .filter(|code| code.starts_with("lifecycle.validation."))
        .map(str::to_owned)
        .collect();
    assert_eq!(
        covered, registered,
        "negative cases cover exactly the lifecycle codes"
    );
}

/// A subtype's redeclared `submit` with `guards`, over the purchase order.
fn submit_guards(guards: &serde_json::Value) -> Vec<(String, String)> {
    let subtype: ObjectTypeDef = serde_json::from_value(serde_json::json!({
        "name": "test.CheckedOrder",
        "extends": "commerce.PurchaseOrder",
        "lifecycles": [ir::lifecycle("status", &["draft"], &["received", "cancelled"], json!([
                { "id": "submit", "from": ["draft"], "to": "submitted", "guards": guards },
                ir::transition("approve", &["submitted"], "approved"),
                ir::transition("receive", &["approved"], "received"),
                ir::transition("reject", &["submitted"], "rejected"),
                ir::transition("revise", &["rejected"], "draft"),
                ir::transition("cancel", &["draft"], "cancelled")
            ]))]
    }))
    .expect("decodes");
    run(&[subtype], &[purchase_order()], None)
}

#[test]
fn a_subtype_lifecycle_guard_conjoins_and_is_never_dropped() {
    assert_eq!(
        submit_guards(&json!([
            typed_guard("po-number-nonempty"),
            typed_guard("len-po-number-eq-10")
        ])),
        Vec::new()
    );
    assert_eq!(
        submit_guards(&serde_json::json!([typed_guard("po-number-nonempty")])),
        Vec::new()
    );
    let drops = vec![(
        codes::DROPS_GUARD.to_owned(),
        "/objectTypes/0/lifecycles/0/transitions/0/id".to_owned(),
    )];
    assert_eq!(submit_guards(&serde_json::json!([])), drops);
    assert_eq!(submit_guards(&json!([typed_guard("always-true")])), drops);
}

fn run_with_interfaces(
    interfaces: &[InterfaceDef],
    object_types: &[ObjectTypeDef],
) -> Vec<(String, String)> {
    let model = EntityModel {
        interfaces,
        object_types,
        ..EntityModel::EMPTY
    };
    let context = EntityContext {
        catalog: &[],
        registry: &BTreeSet::new(),
        base: EntityModel::EMPTY,
        tenant: None,
    };
    code_pointers(check_entity_model(&model, &context))
}

fn commitment_lifecycle(guards: &[&str], cancel_from: &[&str]) -> serde_json::Value {
    let guards: Vec<_> = guards.iter().map(|guard| typed_guard(guard)).collect();
    ir::lifecycle(
        "status",
        &["proposed"],
        &["fulfilled", "cancelled"],
        json!([
            { "id": "activate", "from": ["proposed"], "to": "active", "guards": guards },
            { "id": "fulfill", "from": ["active"], "to": "fulfilled", "mode": "fact" },
            ir::transition("cancel", cancel_from, "cancelled")
        ]),
    )
}

fn commitment_interface() -> InterfaceDef {
    let mut lifecycle = commitment_lifecycle(&["code-nonempty"], &["proposed", "active"]);
    lifecycle["immutable"] = json!(["fulfilled"]);
    lifecycle["endings"] = json!([
        { "state": "fulfilled", "outcome": "completed" },
        { "state": "cancelled", "outcome": "cancelled" }
    ]);
    lifecycle["pathProperties"] = json!([{ "target": "fulfilled", "via": "active" }]);
    serde_json::from_value(json!({
        "name": "core.Commitment",
        "properties": [ir::primitive_property("code", "text"), ir::property("status", ir::enum_type(&["proposed", "active", "fulfilled", "cancelled"]))],
        "lifecycles": [lifecycle]
    })).expect("commitment interface decodes")
}

fn commitment_implementer(name: &str, extra: &serde_json::Value) -> ObjectTypeDef {
    let mut obj = serde_json::json!({
        "name": name, "implements": ["core.Commitment"],
        "properties": [ir::primitive_property("code", "text"), { "id": "status", "type": ir::enum_type(&["proposed", "active", "fulfilled", "cancelled"]), "default": "proposed" }],
        "identity": [ir::object_type("primary", json!(["code"]))]
    });
    if let Some(map) = extra.as_object() {
        for (k, v) in map {
            obj[k] = v.clone();
        }
    }
    serde_json::from_value(obj).expect("implementer decodes")
}

#[test]
fn interface_lifecycle_diamond_meets_cleanly_and_conflicts_fail_closed() {
    let base = commitment_interface();
    let [left, right]: [InterfaceDef; 2] = [
        ("test.LeftCommitment", "len-code-gt-1"),
        ("test.RightCommitment", "len-code-lt-50"),
    ]
    .map(|(name, guard)| {
        serde_json::from_value(json!({
            "name": name,
            "extends": ["core.Commitment"],
            "lifecycles": [commitment_lifecycle(&["code-nonempty", guard], &["proposed", "active"])]
        }))
        .expect("diamond parent decodes")
    });
    let join_obj = commitment_implementer(
        "test.DiamondCommitment",
        &serde_json::json!({ "implements": ["test.LeftCommitment", "test.RightCommitment"] }),
    );
    assert_eq!(
        run_with_interfaces(&[base.clone(), left, right], &[join_obj]),
        Vec::new()
    );

    let conflicting: InterfaceDef = serde_json::from_value(serde_json::json!({
        "name": "test.ConflictingCommitment",
        "properties": [ir::property("status", ir::enum_type(&["proposed", "active", "fulfilled", "cancelled"]))],
        "lifecycles": [ir::lifecycle("status", &["proposed"], &["fulfilled", "cancelled"], json!([
                ir::transition("activate", &["proposed"], "active"),
                { "id": "fulfill", "from": ["active"], "to": "cancelled", "mode": "fact" }
            ]))]
    }))
    .expect("conflicting decodes");
    let bad_obj = commitment_implementer(
        "test.ConflictedObj",
        &serde_json::json!({ "implements": ["core.Commitment", "test.ConflictingCommitment"] }),
    );
    let found = run_with_interfaces(&[base.clone(), conflicting.clone()], &[bad_obj]);
    assert!(found.iter().any(|(code, at)| code
        == norn_checker::object_types::codes::INTERFACE_REQUIREMENT_CONFLICT
        && at == "/objectTypes/0/implements/1"));

    let bad_iface: InterfaceDef = serde_json::from_value(serde_json::json!({
        "name": "test.ConflictedIface",
        "extends": ["core.Commitment", "test.ConflictingCommitment"]
    }))
    .expect("bad iface decodes");
    let found_iface = run_with_interfaces(&[base, conflicting, bad_iface], &[]);
    assert!(found_iface.iter().any(|(code, at)| code
        == norn_checker::interfaces::codes::INVALID_INHERITANCE
        && at == "/interfaces/2/extends"));
}

#[test]
fn interface_lifecycle_diamond_lattice_over_cycle_stays_linear() {
    let mut parents = vec!["test.CycleRoot".to_owned()];
    let node = |name, extends| {
        serde_json::from_value(json!({"name": name, "extends": extends}))
            .expect("interface decodes")
    };
    let mut interfaces = vec![node(parents[0].clone(), parents.clone())];
    for level in 0..25_u32 {
        let next = ["A", "B"].map(|side| format!("test.L{level}{side}"));
        interfaces.extend(next.clone().map(|name| node(name, parents.clone())));
        parents = next.to_vec();
    }
    let found = run_with_interfaces(&interfaces, &[]);
    assert!(
        found
            .iter()
            .any(|(code, _)| code == norn_checker::interfaces::codes::INVALID_INHERITANCE),
        "cycle must still be reported: {found:?}"
    );
}
