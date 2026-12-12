//! Admission of the compute and analytics packs over core, token pricing
//! refusals, and the digest binding for the diagnostics function.

use crate::checker_fixture::check_set;
use crate::core_preservation_fixtures::{
    decode_envelopes, find_mut, load_pack_values, read_json, registry_base, repo_root,
};
use norn_checker::ArtifactValidation;
use norn_ir::{ArtifactEnvelope, DiagnosticSeverity};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;

fn core_base() -> Vec<ArtifactEnvelope> {
    decode_envelopes(registry_base(&[], &[]))
}

#[test]
fn compute_units_and_analytics_packs_admit_cleanly_over_core() {
    let base = core_base();
    let mut values = load_pack_values("compute-units");
    values.extend(load_pack_values("analytics"));
    let artifacts = decode_envelopes(values);
    assert_eq!(artifacts.len(), 48);

    for artifact in &artifacts {
        let validated = artifact.validate();
        assert!(
            validated.is_ok(),
            "{}: {validated:#?}",
            artifact.artifact_id
        );
    }

    let findings = check_set(&artifacts, &base);
    let law_ids: BTreeSet<&str> = artifacts
        .iter()
        .filter(|artifact| artifact.kind() == norn_ir::ArtifactKind::Law)
        .map(|artifact| artifact.artifact_id.as_str())
        .collect();
    for d in &findings {
        assert_ne!(d.severity, DiagnosticSeverity::Error, "{d:#?}");
        assert!(!d.code.as_str().starts_with("lifecycle."), "{d:#?}");
        assert!(
            !d.artifact_id
                .as_deref()
                .is_some_and(|id| law_ids.contains(id)),
            "{d:#?}"
        );
    }
}

#[test]
fn val_rate_token_pricing_refuses_mismatched_unpinned_and_unknown_units() {
    let base = core_base();
    let original = load_pack_values("compute-units");
    let mismatch = "core.values.unit_mismatch";
    for (label, unit, code, message) in [
        (
            "VAL-RATE mismatch",
            Some("{GPU}.s"),
            "action.validation.invalid_payload",
            mismatch,
        ),
        ("units.compute pin absent", None, mismatch, ""),
        ("unknown unit", Some("{bogus}"), mismatch, ""),
    ] {
        let mut mutated = original.clone();
        let action = find_mut(&mut mutated, "compute.usage.price.action");
        if let Some(unit) = unit {
            action["payload"]["inputSchema"]["properties"]["token_quantity"]["nornType"]["unit"]
                ["code"] = json!(unit);
        } else {
            action["dependencies"] = json!([]);
        }
        let findings = check_set(&decode_envelopes(mutated), &base);
        assert!(
            findings.iter().any(|d| {
                d.severity == DiagnosticSeverity::Error
                    && d.artifact_id.as_deref() == Some("compute.usage.price.action")
                    && d.code.as_str() == code
                    && d.message.contains(message)
            }),
            "expected {code} for {label}: {findings:#?}"
        );
    }
}

#[test]
#[allow(clippy::expect_used, clippy::panic, reason = "integration test")]
fn analytics_study_evaluate_pins_admitted_diagnostics_function_manifest() {
    let manifest_path =
        repo_root().join("registry/packs/analytics/diagnostics.function-manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|error| panic!("{} should be readable: {error}", manifest_path.display()));
    let manifest = norn_checker::function::decode_function_manifest(&manifest_text)
        .unwrap_or_else(|findings| panic!("diagnostics manifest should decode: {findings:#?}"));
    let admitted = norn_checker::function::admit_function_manifest(&manifest)
        .unwrap_or_else(|findings| panic!("diagnostics manifest should admit: {findings:#?}"));

    let evaluate_action = read_json(
        &repo_root()
            .join("registry/packs/analytics/artifacts/analytics.study.evaluate.action.json"),
    );
    let pinned_digest =
        evaluate_action["payload"]["effectProgram"]["acceptReceipt"]["manifestDigest"]
            .as_str()
            .expect("analytics.study.evaluate must pin acceptReceipt.manifestDigest");
    assert_eq!(
        admitted.digest.0, pinned_digest,
        "analytics.study.evaluate.action must pin the admitted diagnostics FunctionManifest digest"
    );
}
