#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "focused contract tests use fixture-oriented helpers"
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

use norn_checker::ArtifactValidation;
use norn_checker::validate_ontology_instance;
use norn_ir::{ArtifactEnvelope, JsonValue};
use serde_json::{Value, json};

const PACK_FIXTURE: &str =
    include_str!("../../../verification/ontology/packs/company-commerce-v0/pack.json");
fn fixture_json() -> Value {
    serde_json::from_str(PACK_FIXTURE).expect("ontology fixture is valid JSON")
}

#[expect(
    clippy::unwrap_in_result,
    reason = "This test fixture must panic on failed prerequisites rather than simulate a recoverable domain refusal"
)]
fn validate_fixture(value: Value) -> Result<(), Vec<norn_ir::Diagnostic>> {
    serde_json::from_value::<ArtifactEnvelope>(value)
        .expect("test mutation must remain valid envelope JSON")
        .validate()
}

#[test]
fn ontology_pack_rejects_floating_external_releases() {
    for release_id in ["latest", "release-2026", "nightly", "v1"] {
        let mut candidate = fixture_json();
        let source_index = source_index(&candidate, "source.norn-synthetic-taxonomy");
        candidate["payload"]["sources"][source_index]["releaseId"] = json!(release_id);
        assert_pack_diagnostic(
            candidate,
            &format!("payload.sources[{source_index}].releaseId"),
            "immutable",
        );
    }
}

fn source_index(candidate: &Value, source_id: &str) -> usize {
    candidate["payload"]["sources"]
        .as_array()
        .expect("sources must be an array")
        .iter()
        .position(|source| source["sourceId"] == source_id)
        .expect("source must exist")
}

fn assert_pack_diagnostic(candidate: Value, path: &str, message: &str) {
    let diagnostics = validate_fixture(candidate).expect_err("invalid fixture must be rejected");
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.path.as_deref() == Some(path) && diagnostic.message.contains(message)
        }),
        "expected '{message}' at {path}: {diagnostics:#?}"
    );
}

#[test]
fn mapped_source_is_content_pinned_by_file_or_release_hash() {
    let index = source_index(&fixture_json(), "source.schema-org");
    let mut unpinned = fixture_json();
    unpinned["payload"]["sources"][index]
        .as_object_mut()
        .expect("source must be an object")
        .remove("files");
    assert_pack_diagnostic(
        unpinned.clone(),
        &format!("payload.sources[{index}].releaseId"),
        "content-pinned",
    );

    unpinned["payload"]["sources"][index]["releaseId"] =
        json!("30.0@0f0c97a4f666b2f8563573fe48453782fd51b87a504523cf0c9aff6a71c3eec4");
    validate_fixture(unpinned).expect("a hash-pinned release id is a content pin");
}

#[test]
fn mapping_cannot_cite_a_study_only_source() {
    let mut candidate = fixture_json();
    let index = source_index(&candidate, "source.schema-org");
    candidate["payload"]["sources"][index]["importMode"] = json!("study_only");
    let mapping = candidate["payload"]["mappings"]
        .as_array()
        .expect("mappings must be an array")
        .iter()
        .position(|mapping| mapping["sourceId"] == "source.schema-org")
        .expect("a schema.org mapping must exist");
    assert_pack_diagnostic(
        candidate,
        &format!("payload.mappings[{mapping}].sourceId"),
        "study_only",
    );
}

#[test]
fn ontology_pack_rejects_inactive_shapes_and_instances() {
    let mut candidate = fixture_json();
    let terms = candidate["payload"]["terms"]
        .as_array_mut()
        .expect("terms must be an array");
    let trade_item = terms
        .iter_mut()
        .find(|term| term["termId"] == "norn.logistics.trade-item")
        .expect("trade-item term must exist");
    trade_item["status"] = json!("deprecated");

    let diagnostics = validate_fixture(candidate.clone())
        .expect_err("inactive terms must not retain promotion shapes");
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic
            .message
            .contains("promotion shapes may target active terms only")
    }));

    candidate["payload"]["shapes"]
        .as_array_mut()
        .expect("shapes must be an array")
        .retain(|shape| shape["termId"] != "norn.logistics.trade-item");
    validate_fixture(candidate.clone())
        .expect("deprecated term without a shape remains historical metadata");
    let errors = check_instance(
        candidate,
        "trade-item.historical",
        "norn.logistics.trade-item",
        &json!({}),
    )
    .expect_err("historical instances require explicit admission");
    assert!(
        errors
            .iter()
            .any(|d| d.path.as_deref() == Some("instance.termId")
                && d.message.contains("active ontology term"))
    );
}

#[test]
fn ontology_pack_cannot_smuggle_transition_authority() {
    for forbidden_field in ["capabilities", "effects", "transitionGuards", "roles"] {
        let mut candidate = fixture_json();
        candidate["payload"]["terms"][0][forbidden_field] = json!(["grant_everything"]);

        assert_pack_diagnostic(
            candidate,
            &format!("payload.terms[0].{forbidden_field}"),
            "unknown field",
        );
    }
}

#[test]
fn mappings_require_ratification_review_and_bounded_confidence() {
    const PREFIX: &str = "payload.mappings[0]";
    let mut exact = fixture_json();
    exact["payload"]["mappings"][0]["relation"] = json!("exact_match");
    let errors = validate_fixture(exact).expect_err("exact claims need ratification");
    for field in ["ratifiedBy", "ratifiedAt"] {
        let path = format!("{PREFIX}.{field}");
        assert!(
            errors.iter().any(|d| d.path.as_deref() == Some(&path)),
            "{errors:?}"
        );
    }
    for field in ["confidenceBasisPoints", "reviewedBy", "reviewedAt"] {
        let mut candidate = fixture_json();
        candidate["payload"]["mappings"][0]
            .as_object_mut()
            .expect("mapping")
            .remove(field);
        assert_pack_diagnostic(candidate, &format!("{PREFIX}.{field}"), "");
    }
    for (field, value, message) in [
        ("confidenceBasisPoints", json!(-1), "0 through 10000"),
        ("confidenceBasisPoints", json!(10_001), "0 through 10000"),
        ("confidenceBasisPoints", json!(1.5), "0 through 10000"),
        ("reviewedBy", json!("\u{2003}"), ""),
        ("reviewedAt", json!("2026-02-30T25:61:61Z"), "UTC RFC3339"),
    ] {
        let mut candidate = fixture_json();
        candidate["payload"]["mappings"][0][field] = value;
        assert_pack_diagnostic(candidate, &format!("{PREFIX}.{field}"), message);
    }
    for boundary in [0, 10_000] {
        let mut candidate = fixture_json();
        candidate["payload"]["mappings"][0]["confidenceBasisPoints"] = json!(boundary);
        validate_fixture(candidate).expect("inclusive confidence boundary");
    }
}

fn candidate_with_mapping_replacement() -> Value {
    let mut candidate = fixture_json();
    let mut replacement = candidate["payload"]["mappings"][0].clone();
    replacement["mappingId"] = json!("mapping.party.schema-organization.v2");
    replacement["reviewedAt"] = json!("2026-08-24T01:00:00Z");
    candidate["payload"]["mappings"][0]["supersededByMappingId"] = replacement["mappingId"].clone();
    candidate["payload"]["mappings"]
        .as_array_mut()
        .expect("mappings must be an array")
        .push(replacement);
    candidate
}

#[test]
fn ontology_mapping_allows_one_direct_same_term_same_source_replacement() {
    validate_fixture(candidate_with_mapping_replacement())
        .expect("a direct replacement preserving term and pinned source must validate");

    let mut exact = candidate_with_mapping_replacement();
    let last = exact["payload"]["mappings"]
        .as_array()
        .expect("mappings must be an array")
        .len()
        - 1;
    for index in [0, last] {
        exact["payload"]["mappings"][index]["relation"] = json!("exact_match");
        exact["payload"]["mappings"][index]["ratifiedBy"] =
            json!("principal.norn-ontology-maintainers");
        exact["payload"]["mappings"][index]["ratifiedAt"] = json!("2026-08-24T03:00:00Z");
    }
    validate_fixture(exact)
        .expect("a superseded exact claim must not conflict with its one active replacement");
}

#[test]
fn ontology_mapping_supersession_rejects_invalid_graph_edges() {
    for (replacement_index, message) in [
        (None, "does not resolve"),
        (Some(0), "cannot supersede itself"),
        (Some(3), "preserve the exact Norn term"),
    ] {
        let mut candidate = fixture_json();
        candidate["payload"]["mappings"][0]["supersededByMappingId"] = replacement_index
            .map_or_else(
                || json!("mapping.missing"),
                |index: usize| candidate["payload"]["mappings"][index]["mappingId"].clone(),
            );
        assert_pack_diagnostic(
            candidate,
            "payload.mappings[0].supersededByMappingId",
            message,
        );
    }

    let mut cross_source = candidate_with_mapping_replacement();
    let last = cross_source["payload"]["mappings"]
        .as_array()
        .expect("mappings must be an array")
        .len()
        - 1;
    cross_source["payload"]["mappings"][last]["sourceId"] = json!("source.norn-synthetic-taxonomy");
    assert_pack_diagnostic(
        cross_source,
        "payload.mappings[0].supersededByMappingId",
        "pinned source identity",
    );

    let mut chained = candidate_with_mapping_replacement();
    let mut terminal = chained["payload"]["mappings"]
        .as_array()
        .expect("mappings must be an array")
        .last()
        .expect("replacement mapping must exist")
        .clone();
    terminal["mappingId"] = json!("mapping.party.schema-organization.v3");
    terminal["reviewedAt"] = json!("2026-08-24T02:00:00Z");
    let mappings = chained["payload"]["mappings"]
        .as_array_mut()
        .expect("mappings must be an array");
    mappings.last_mut().expect("replacement mapping must exist")["supersededByMappingId"] =
        terminal["mappingId"].clone();
    mappings.push(terminal);
    assert_pack_diagnostic(
        chained,
        "payload.mappings[0].supersededByMappingId",
        "directly to an active mapping",
    );
}

#[expect(
    clippy::unwrap_in_result,
    reason = "check requires well-formed fixture documents"
)]
fn check_instance(
    pack: Value,
    id: &str,
    term: &str,
    values: &Value,
) -> Result<(), Vec<norn_ir::Diagnostic>> {
    let pack: ArtifactEnvelope = serde_json::from_value(pack).expect("pack fixture");
    let instance: JsonValue = serde_json::from_value(json!({
        "instanceId": id, "termId": term, "values": values,
        "provenance": {
            "sourceKind": "imported_claim", "sourceRef": "source.norn-synthetic-taxonomy",
            "observedAt": "2026-08-22T00:00:00Z",
            "evidenceRefs": ["https://example.invalid/evidence/product-1"]
        }
    }))
    .expect("instance fixture");
    validate_ontology_instance(&pack.payload.to_json_value(), &instance)
}

#[test]
fn closed_instance_checker_accepts_valid_values_and_rejects_unknown_fields() {
    let check =
        |id, values: &Value| check_instance(fixture_json(), id, "norn.commerce.product", values);
    check(
        "product.example-1",
        &json!({
            "name": ["Example product"], "description": ["Fixture instance"],
            "externalIdentifiers": [{"scheme": "sku", "value": "ABC-1", "issuer": "norn-test"}],
            "categories": ["shopify:sg-1"]
        }),
    )
    .expect("valid closed instance");
    let errors = check(
        "product.example-2",
        &json!({
            "name": ["Example product"], "authorizesTransition": [true]
        }),
    )
    .expect_err("closed shape refuses unknown fields");
    assert!(
        errors
            .iter()
            .any(|d| d.path.as_deref() == Some("instance.values.authorizesTransition"))
    );
}
