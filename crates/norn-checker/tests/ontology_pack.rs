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
use norn_ir::ArtifactEnvelope;
use norn_testkit::hegel::generators as gs;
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
fn ontology_pack_rejects_floating_external_releases() {
    crate::checker_fixture::hegel(256, |tc| {
        let major = tc.draw(gs::integers::<u16>().min_value(1u16).max_value(999));
        let digest = tc.draw(gs::from_regex("[0-9a-f]{64}"));
        let pinned = tc.draw(gs::booleans());

        let mut candidate = fixture_json();
        let index = source_index(&candidate, "source.norn-synthetic-taxonomy");
        let release = if pinned {
            format!("{major}.0@{digest}")
        } else {
            format!("v{major}")
        };
        candidate["payload"]["sources"][index]["releaseId"] = json!(release);
        if pinned {
            validate_fixture(candidate).expect("immutable release");
        } else {
            assert_pack_diagnostic(
                candidate,
                &format!("payload.sources[{index}].releaseId"),
                "immutable",
            );
        }
    });
}
#[test]
fn mappings_require_content_and_cannot_grant_authority() {
    crate::checker_fixture::hegel(256, |tc| {
        let digest = tc.draw(gs::from_regex("[0-9a-f]{64}"));
        let has_files = tc.draw(gs::booleans());
        let has_digest = tc.draw(gs::booleans());
        let role = tc.draw(gs::from_regex("[a-z]{1,16}"));

        let mut doc = fixture_json();
        let index = source_index(&doc, "source.schema-org");
        let source = &mut doc["payload"]["sources"][index];
        if !has_files {
            source.as_object_mut().expect("source").remove("files");
        }
        if has_digest {
            source["releaseId"] = json!(format!("30.0@{digest}"));
        }
        assert_eq!(
            validate_fixture(doc.clone()).is_ok(),
            has_files || has_digest
        );
        doc["payload"]["terms"][0]["roles"] = json!([role]);
        assert_pack_diagnostic(doc, "payload.terms[0].roles", "unknown field");
    });
}
