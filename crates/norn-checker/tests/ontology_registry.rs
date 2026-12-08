#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "focused cross-language ontology registry fixtures"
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

use norn_checker::{
    ontology_term_is_a, validate_ontology_instance, validate_ontology_instance_in_registry,
    validate_ontology_pack, validate_ontology_registry,
};
use norn_ir::JsonValue;

const COMPANY_PACK: &str =
    include_str!("../../../verification/ontology/packs/company-commerce-v0/pack.json");
const QUANTITY_PACK: &str =
    include_str!("../../../verification/ontology/packs/quantity-units-v0/pack.json");
const CONFORMANCE_FIXTURE: &str =
    include_str!("../../../verification/ontology/fixtures/registry-conformance-v0.json");

fn envelope_payload(source: &str) -> JsonValue {
    let envelope: serde_json::Value = serde_json::from_str(source).expect("pack JSON must decode");
    serde_json::from_value(envelope["payload"].clone()).expect("payload must decode")
}

fn packs() -> Vec<JsonValue> {
    vec![
        envelope_payload(COMPANY_PACK),
        envelope_payload(QUANTITY_PACK),
    ]
}

fn find_entry_mut<'a>(
    entries: &'a mut serde_json::Value,
    key: &str,
    expected: &str,
) -> &'a mut serde_json::Value {
    entries
        .as_array_mut()
        .expect("entries must be an array")
        .iter_mut()
        .find(|entry| entry.get(key).and_then(|value| value.as_str()) == Some(expected))
        .expect("entry with the expected stable identifier must exist")
}

fn find_entry_index(entries: &serde_json::Value, key: &str, expected: &str) -> usize {
    entries
        .as_array()
        .expect("entries must be an array")
        .iter()
        .position(|entry| entry.get(key).and_then(|value| value.as_str()) == Some(expected))
        .expect("entry with the expected stable identifier must exist")
}

fn field_diagnostic_path(
    prefix: &str,
    payload: &serde_json::Value,
    shape_id: &str,
    field_id: &str,
) -> String {
    let shape_index = find_entry_index(&payload["shapes"], "shapeId", shape_id);
    let shape = &payload["shapes"]
        .as_array()
        .expect("shapes must be an array")[shape_index];
    let field_index = find_entry_index(&shape["fields"], "fieldId", field_id);
    format!("{prefix}.shapes[{shape_index}].fields[{field_index}].targetTermId")
}

fn replace_pack(packs: &mut [JsonValue], pack_id: &str, replacement: JsonValue) {
    let pack = packs
        .iter_mut()
        .find(|pack| {
            pack.as_object()
                .and_then(|object| object.get("packId"))
                .and_then(|value| value.as_string())
                == Some(pack_id)
        })
        .expect("pack with the expected stable identifier must exist");
    *pack = replacement;
}

fn measurement_unit_refusal(
    target: &str,
    added_term: Option<serde_json::Value>,
) -> (String, Vec<norn_ir::Diagnostic>) {
    let mut registry = packs();
    let mut company: serde_json::Value =
        serde_json::from_str(COMPANY_PACK).expect("company pack must decode");
    let payload = &mut company["payload"];
    if let Some(term) = added_term {
        payload["terms"].as_array_mut().expect("terms").push(term);
    }
    find_entry_mut(
        &mut find_entry_mut(&mut payload["shapes"], "shapeId", "shape.commerce.product")["fields"],
        "fieldId",
        "measurementUnit",
    )["targetTermId"] = serde_json::json!(target);
    let path = field_diagnostic_path(
        "registry.packs[0]",
        payload,
        "shape.commerce.product",
        "measurementUnit",
    );
    replace_pack(
        &mut registry,
        "norn.ontology-pack.company-commerce",
        serde_json::from_value(payload.take()).expect("payload must decode"),
    );
    let diagnostics = validate_ontology_registry(&registry)
        .expect_err("invalid measurement unit targets must fail closed");
    (path, diagnostics)
}

#[test]
fn registry_membership_and_instances_match_the_shared_fixture() {
    let packs = packs();
    validate_ontology_registry(&packs).expect("the canonical closed registry must validate");
    let fixture: serde_json::Value =
        serde_json::from_str(CONFORMANCE_FIXTURE).expect("fixture JSON must decode");

    for case in fixture["membershipCases"]
        .as_array()
        .expect("membership cases must be an array")
    {
        let actual = ontology_term_is_a(
            &packs,
            case["termId"].as_str().expect("termId must be text"),
            case["targetTermId"]
                .as_str()
                .expect("targetTermId must be text"),
        )
        .expect("membership registry must validate");
        assert_eq!(actual, case["expected"].as_bool().expect("expected bool"));
    }

    for case in fixture["instanceCases"]
        .as_array()
        .expect("instance cases must be an array")
    {
        let instance: JsonValue =
            serde_json::from_value(case["instance"].clone()).expect("instance must decode");
        let result = validate_ontology_instance_in_registry(&packs, &instance);
        let expected = case["expected"].as_bool().expect("expected bool");
        assert_eq!(result.is_ok(), expected, "case: {}", case["name"]);
        if let Some(expected_path) = case.get("expectedPath").and_then(serde_json::Value::as_str) {
            let diagnostics = result.expect_err("case with expectedPath must fail");
            assert!(
                diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.path.as_deref() == Some(expected_path)),
                "expected diagnostic at {expected_path}: {diagnostics:#?}"
            );
        }
    }
}

#[test]
fn cross_pack_reference_requires_the_explicit_registry() {
    let packs = packs();
    let fixture: serde_json::Value =
        serde_json::from_str(CONFORMANCE_FIXTURE).expect("fixture JSON must decode");
    let instance: JsonValue =
        serde_json::from_value(fixture["instanceCases"][0]["instance"].clone())
            .expect("instance must decode");

    let diagnostics = validate_ontology_instance(&packs[0], &instance)
        .expect_err("a single-pack checker cannot resolve a cross-pack unit reference");
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.path.as_deref() == Some("instance.values.measurementUnit[0]")
    }));
    validate_ontology_instance_in_registry(&packs, &instance)
        .expect("the explicit two-pack registry resolves the reference");
}

#[test]
fn registry_rejects_duplicate_ids_and_unresolved_targets() {
    let diagnostics = validate_ontology_registry(&[]).expect_err("an empty registry must fail");
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.path.as_deref() == Some("registry.packs"))
    );

    let mut duplicate = packs();
    let mut quantity: serde_json::Value =
        serde_json::from_str(QUANTITY_PACK).expect("quantity pack must decode");
    find_entry_mut(
        &mut quantity["payload"]["terms"],
        "termId",
        "norn.measure.unit",
    )["termId"] = serde_json::json!("norn.commerce.product");
    replace_pack(
        &mut duplicate,
        "norn.ontology-pack.quantity-units",
        serde_json::from_value(quantity["payload"].clone()).expect("payload must decode"),
    );
    let diagnostics = validate_ontology_registry(&duplicate)
        .expect_err("global duplicate term IDs must fail closed");
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("globally unique"))
    );

    let (expected_path, diagnostics) = measurement_unit_refusal("norn.measure.unit.missing", None);
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| { diagnostic.path.as_deref() == Some(expected_path.as_str()) })
    );
}

#[test]
fn term_refs_never_target_vocabulary_handles() {
    for kind in ["action", "predicate"] {
        let mut handle = serde_json::json!({
            "termId": "norn.commerce.product.handle",
            "label": "Handle",
            "definition": "A vocabulary handle, which has no instances.",
            "termKind": kind,
            "status": "active",
            "semanticAuthority": "semantic_only"
        });
        if kind == "action" {
            handle["domainTermId"] = serde_json::json!("norn.commerce.product");
        }
        let (expected_path, diagnostics) =
            measurement_unit_refusal("norn.commerce.product.handle", Some(handle));
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.path.as_deref() == Some(expected_path.as_str())),
            "{kind}: {diagnostics:#?}"
        );
    }
}

#[test]
fn pack_rejects_unbounded_term_refs_and_incompatible_hierarchy() {
    let mut company: serde_json::Value =
        serde_json::from_str(COMPANY_PACK).expect("company pack must decode");
    let target_field = find_entry_mut(
        &mut find_entry_mut(
            &mut company["payload"]["shapes"],
            "shapeId",
            "shape.commerce.product-variant",
        )["fields"],
        "fieldId",
        "parentProduct",
    );
    target_field
        .as_object_mut()
        .expect("field must be an object")
        .remove("targetTermId");
    let expected_path = field_diagnostic_path(
        "payload",
        &company["payload"],
        "shape.commerce.product-variant",
        "parentProduct",
    );
    let payload: JsonValue =
        serde_json::from_value(company["payload"].clone()).expect("payload must decode");
    let diagnostics = validate_ontology_pack(&payload)
        .expect_err("term_ref without a target membership root must fail closed");
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| { diagnostic.path.as_deref() == Some(expected_path.as_str()) })
    );

    let mut company: serde_json::Value =
        serde_json::from_str(COMPANY_PACK).expect("company pack must decode");
    find_entry_mut(
        &mut company["payload"]["terms"],
        "termId",
        "norn.commerce.product-variant",
    )["parentTermId"] = serde_json::json!("norn.identity.external-identifier");
    let payload: JsonValue =
        serde_json::from_value(company["payload"].clone()).expect("payload must decode");
    let diagnostics =
        validate_ontology_pack(&payload).expect_err("a class cannot subclass a value-object term");
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("cannot be a child"))
    );
}

#[test]
fn foundation_quantity_units_pack_is_active_and_pinned() {
    const ACTIVE_PACK: &str = include_str!(
        "../../../registry/packs/quantity-units/artifacts/norn.ontology-pack.quantity-units.json"
    );
    let envelope: norn_ir::ArtifactEnvelope =
        serde_json::from_str(ACTIVE_PACK).expect("active quantity-units envelope must decode");
    assert_eq!(envelope.lifecycle, norn_ir::ArtifactLifecycle::Active);
    assert_eq!(envelope.version, "1.0.0");
    let digest = norn_checker::receipt::ArtifactRef::of(&envelope)
        .expect("receipt ref")
        .sha256;
    assert_eq!(
        digest,
        "6761796d0fdcc33a5ba28169866cb69d5554013565e7b74231612c29c22b7b29"
    );
    let payload = envelope_payload(ACTIVE_PACK);
    validate_ontology_pack(&payload).expect("active quantity-units must validate");
    let packs = [payload];
    for (term, parent) in [
        ("norn.measure.unit.gram", "norn.measure.unit"),
        ("norn.measure.unit.milligram", "norn.measure.unit"),
        ("norn.measure.unit.month", "norn.measure.unit"),
        ("norn.measure.unit.day", "norn.measure.unit"),
        ("norn.measure.unit.hour", "norn.measure.unit"),
        ("norn.measure.unit.minute", "norn.measure.unit"),
        ("norn.measure.unit.count", "norn.measure.unit"),
        ("norn.measure.unit.currency", "norn.measure.unit"),
        (
            "norn.measure.quantity-kind.currency",
            "norn.measure.quantity-kind",
        ),
    ] {
        assert_eq!(
            ontology_term_is_a(&packs, term, parent),
            Ok(true),
            "{term} must be a {parent}"
        );
    }
}
