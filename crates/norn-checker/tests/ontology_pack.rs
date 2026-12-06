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
        let path = format!("payload.sources[{source_index}].releaseId");
        let diagnostics = validate_fixture(candidate).expect_err("release must be immutable");
        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic.path.as_deref() == Some(path.as_str())
                && diagnostic.message.contains("immutable")
        }));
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
    let artifact: ArtifactEnvelope =
        serde_json::from_value(candidate).expect("mutated fixture must decode");
    let instance: JsonValue = serde_json::from_value(json!({
        "instanceId": "trade-item.historical",
        "termId": "norn.logistics.trade-item",
        "values": {},
        "provenance": {
            "sourceKind": "imported_claim",
            "sourceRef": "source.norn-synthetic-taxonomy",
            "observedAt": "2026-08-22T00:00:00Z",
            "evidenceRefs": ["https://example.invalid/evidence/product-historical"]
        }
    }))
    .expect("instance must decode");
    let payload = artifact.payload.to_json_value();
    let diagnostics = validate_ontology_instance(&payload, &instance)
        .expect_err("historical instances require an explicit mode that does not exist yet");
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.path.as_deref() == Some("instance.termId")
            && diagnostic.message.contains("active ontology term")
    }));
}

#[test]
fn ontology_pack_cannot_smuggle_transition_authority() {
    for forbidden_field in ["capabilities", "effects", "transitionGuards", "roles"] {
        let mut candidate = fixture_json();
        candidate["payload"]["terms"][0][forbidden_field] = json!(["grant_everything"]);

        let diagnostics = validate_fixture(candidate)
            .expect_err("ontology terms must reject authority-bearing fields");
        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic.path.as_deref() == Some(&format!("payload.terms[0].{forbidden_field}"))
                && diagnostic.message.contains("unknown field")
        }));
    }
}

#[test]
fn exact_external_mapping_requires_explicit_human_ratification() {
    let mut candidate = fixture_json();
    candidate["payload"]["mappings"][0]["relation"] = json!("exact_match");

    let diagnostics = validate_fixture(candidate)
        .expect_err("unratified exact semantic mapping must be rejected");
    for field in ["ratifiedBy", "ratifiedAt"] {
        let path = format!("payload.mappings[0].{field}");
        assert!(
            diagnostics
                .iter()
                .any(|d| d.path.as_deref() == Some(path.as_str())),
            "missing {path}: {diagnostics:?}"
        );
    }
}

#[test]
fn ontology_mapping_requires_reviewed_confidence_provenance() {
    for field in ["confidenceBasisPoints", "reviewedBy", "reviewedAt"] {
        let mut candidate = fixture_json();
        candidate["payload"]["mappings"][0]
            .as_object_mut()
            .expect("mapping must be an object")
            .remove(field);
        let diagnostics = validate_fixture(candidate)
            .expect_err("missing mapping review provenance must be rejected");
        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic.path.as_deref() == Some(&format!("payload.mappings[0].{field}"))
        }));
    }

    for replacement in [json!(-1), json!(10_001), json!(1.5)] {
        let mut candidate = fixture_json();
        candidate["payload"]["mappings"][0]["confidenceBasisPoints"] = replacement;
        let diagnostics = validate_fixture(candidate)
            .expect_err("confidence must be an integer in the closed basis-point range");
        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic.path.as_deref() == Some("payload.mappings[0].confidenceBasisPoints")
                && diagnostic.message.contains("0 through 10000")
        }));
    }

    for boundary in [0, 10_000] {
        let mut candidate = fixture_json();
        candidate["payload"]["mappings"][0]["confidenceBasisPoints"] = json!(boundary);
        validate_fixture(candidate).expect("both basis-point boundaries must be admitted");
    }

    let mut candidate = fixture_json();
    candidate["payload"]["mappings"][0]["reviewedBy"] = json!("\u{2003}");
    let diagnostics = validate_fixture(candidate)
        .expect_err("a whitespace-only reviewer identity must be rejected");
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.path.as_deref() == Some("payload.mappings[0].reviewedBy")
    }));

    let mut candidate = fixture_json();
    candidate["payload"]["mappings"][0]["reviewedAt"] = json!("2026-02-30T25:61:61Z");
    let diagnostics = validate_fixture(candidate)
        .expect_err("review timestamps outside the shared UTC subset must be rejected");
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.path.as_deref() == Some("payload.mappings[0].reviewedAt")
            && diagnostic.message.contains("UTC RFC3339")
    }));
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

#[test]
fn closed_instance_checker_accepts_valid_values_and_rejects_unknown_fields() {
    let artifact: ArtifactEnvelope =
        serde_json::from_str(PACK_FIXTURE).expect("fixture must decode as ArtifactEnvelope");
    let payload = artifact.payload.to_json_value();
    let valid: JsonValue = serde_json::from_value(json!({
        "instanceId": "product.example-1",
        "termId": "norn.commerce.product",
        "values": {
            "name": ["Example product"],
            "description": ["Fixture instance"],
            "externalIdentifiers": [{"scheme": "sku", "value": "ABC-1", "issuer": "norn-test"}],
            "categories": ["shopify:sg-1"]
        },
        "provenance": {
            "sourceKind": "imported_claim",
            "sourceRef": "source.norn-synthetic-taxonomy",
            "observedAt": "2026-08-22T00:00:00Z",
            "evidenceRefs": ["https://example.invalid/evidence/product-1"]
        }
    }))
    .expect("instance must decode as JsonValue");
    validate_ontology_instance(&payload, &valid).expect("valid closed instance should pass");

    let invalid: JsonValue = serde_json::from_value(json!({
        "instanceId": "product.example-2",
        "termId": "norn.commerce.product",
        "values": {
            "name": ["Example product"],
            "authorizesTransition": [true]
        },
        "provenance": {
            "sourceKind": "imported_claim",
            "sourceRef": "source.norn-synthetic-taxonomy",
            "observedAt": "2026-08-22T00:00:00Z",
            "evidenceRefs": ["https://example.invalid/evidence/product-2"]
        }
    }))
    .expect("instance must decode as JsonValue");
    let diagnostics = validate_ontology_instance(&payload, &invalid)
        .expect_err("closed shape must reject authority-smuggling fields");
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.path.as_deref() == Some("instance.values.authorizesTransition")
    }));
}
