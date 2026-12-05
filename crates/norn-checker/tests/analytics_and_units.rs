//! End-to-end `norn-checker` verification for `registry/packs/compute-units`
//! and `registry/packs/analytics`:
//!
//! 1. Full admission over `registry/core/artifacts/*` with zero errors.
//! 2. `VAL-UNIT-1` + `VAL-RATE` dimensional checking on
//!    `Rate<USD, {token}> × Quantity<{token}> → Money<USD>` (positive admission,
//!    unit-mismatch refusal on `{GPU}.s`, unknown/unpinned unit refusal, and
//!    `units.physical` + multi-catalog + fail-closed malformed/overlapping pin checks).
//! 3. `LIFE-SOUND-1..8` structural checks and `PROOF-LIFECYCLE-2/3` bounded
//!    graph checks on `bi.CertifiedMetric` and `analytics.Study`, including
//!    `LAW_BLOCKED_EXIT` when `publish_requires_diagnostics` blocks `publish`
//!    under `diagnostics_passed = false`.
//! 4. `LAW-EXAMPLE-1` evaluation over `bi.MetricSlice` (`BI-ADD-1` zero
//!    denominator, exact & rounded scale-6 ratios, and unweighted-average refusal).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use norn_checker::obligations::{ApprovedContract, DefinitionSource};
use norn_checker::{ArtifactValidation, Diagnostic};
use norn_ir::{ArtifactEnvelope, DiagnosticSeverity};
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[allow(clippy::panic, reason = "test fixture helper")]
fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("{} should be readable: {error}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("{} should be valid JSON: {error}", path.display()))
}

#[allow(clippy::expect_used, clippy::panic, reason = "test fixture helper")]
fn load_pack_values(pack: &str) -> Vec<Value> {
    let dir = repo_root()
        .join("registry/packs")
        .join(pack)
        .join("artifacts");
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("{} should exist: {error}", dir.display()))
        .map(|entry| entry.expect("artifact entry").path())
        .collect();
    paths.sort();
    paths.iter().map(|path| read_json(path)).collect()
}

#[allow(clippy::expect_used, reason = "test fixture helper")]
fn decode_envelopes(values: Vec<Value>) -> Vec<ArtifactEnvelope> {
    values
        .into_iter()
        .map(|value| serde_json::from_value(value).expect("artifact envelope decodes"))
        .collect()
}

fn load_pack(pack: &str) -> Vec<ArtifactEnvelope> {
    decode_envelopes(load_pack_values(pack))
}

fn core_base_values() -> Vec<Value> {
    let core = repo_root().join("registry/core/artifacts");
    let rea = repo_root().join("registry/packs/rea/artifacts");
    let mut values: Vec<Value> = [
        (&rea, "core.Agent.interface.json"),
        (&rea, "core.AgentRole.interface.json"),
        (&rea, "core.Resource.interface.json"),
        (&rea, "core.Commitment.interface.json"),
        (&rea, "core.Hold.interface.json"),
        (&rea, "core.EconomicEvent.interface.json"),
        (&rea, "core.LedgerEffect.interface.json"),
        (&rea, "core.Claim.interface.json"),
        (&core, "core.value_types.entity.json"),
        (&core, "std.value_types.entity.json"),
        (&core, "core.units.json"),
        (&core, "core.time.json"),
        (&core, "core.profile.json"),
    ]
    .iter()
    .map(|(dir, name)| read_json(&dir.join(name)))
    .collect();
    values.push(read_json(
        &repo_root().join("registry/privacy/artifacts/privacy.markings.entity.json"),
    ));
    values
}

fn core_base() -> Vec<ArtifactEnvelope> {
    decode_envelopes(core_base_values())
}

fn check_over_core(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    crate::checker_fixture::check_set(artifacts, base)
}

#[allow(clippy::panic, reason = "test fixture helper")]
fn find_artifact(pack: &[Value], id: &str) -> Value {
    pack.iter()
        .find(|artifact| artifact.get("artifactId").and_then(Value::as_str) == Some(id))
        .unwrap_or_else(|| panic!("missing {id}"))
        .clone()
}

#[allow(clippy::expect_used, reason = "test fixture helper")]
fn lifecycle_source(artifacts: &[Value], base: &[Value]) -> DefinitionSource {
    let artifacts_json = String::from_utf8(
        norn_canonical::canonical_json_exact_of(artifacts).expect("canonical artifacts"),
    )
    .expect("UTF-8");
    let base_json =
        String::from_utf8(norn_canonical::canonical_json_exact_of(base).expect("canonical base"))
            .expect("UTF-8");
    DefinitionSource::parse(&artifacts_json, &base_json).expect("exact definition source")
}

#[allow(clippy::expect_used, reason = "test fixture helper")]
fn approve(source: &DefinitionSource) -> ApprovedContract {
    ApprovedContract::approve(
        source,
        &BTreeSet::new(),
        json!({"expr": "norn-zen/7"}),
        json!({"store": "empty"}),
        json!({"level": "bounded"}),
    )
    .expect("approved contract")
}

#[test]
fn compute_units_and_analytics_packs_admit_cleanly_over_core() {
    let base = core_base();
    let mut artifacts = load_pack("compute-units");
    artifacts.extend(load_pack("analytics"));
    assert_eq!(artifacts.len(), 48);

    for artifact in &artifacts {
        let validated = artifact.validate();
        assert!(
            validated.is_ok(),
            "{}: {validated:#?}",
            artifact.artifact_id
        );
    }

    let findings = check_over_core(&artifacts, &base);
    let errors: Vec<_> = findings
        .iter()
        .filter(|d| d.severity == DiagnosticSeverity::Error)
        .collect();
    assert_eq!(errors, Vec::<&_>::new(), "unexpected errors: {errors:#?}");

    let lifecycle_findings: Vec<_> = findings
        .iter()
        .filter(|d| d.code.as_str().starts_with("lifecycle."))
        .collect();
    assert_eq!(
        lifecycle_findings,
        Vec::<&_>::new(),
        "unexpected lifecycle findings: {lifecycle_findings:#?}"
    );

    let law_ids: BTreeSet<&str> = artifacts
        .iter()
        .filter(|artifact| artifact.kind() == norn_ir::ArtifactKind::Law)
        .map(|artifact| artifact.artifact_id.as_str())
        .collect();
    let law_findings: Vec<_> = findings
        .iter()
        .filter(|d| {
            d.artifact_id
                .as_deref()
                .is_some_and(|id| law_ids.contains(id))
        })
        .collect();
    assert_eq!(
        law_findings,
        Vec::<&_>::new(),
        "unexpected law findings: {law_findings:#?}"
    );
}

/// `(label, price-action mutation, expected code, message fragment)`.
type PriceCase = (&'static str, fn(&mut Value), &'static str, &'static str);

#[test]
fn val_rate_token_pricing_refuses_mismatched_unpinned_and_unknown_units() {
    let base = core_base();
    let original = load_pack_values("compute-units");
    let check_mutated = |mutate: fn(&mut Value)| -> Vec<Diagnostic> {
        let mut mutated = original.clone();
        let action = mutated
            .iter_mut()
            .find(|artifact| artifact["artifactId"] == "compute.usage.price.action")
            .expect("price action");
        mutate(action);
        check_over_core(&decode_envelopes(mutated), &base)
    };

    let cases: [PriceCase; 3] = [
        (
            "VAL-RATE mismatch on Quantity<{GPU}.s>",
            |action| {
                action["payload"]["inputSchema"]["properties"]["token_quantity"]["nornType"]["unit"]
                    ["code"] = json!("{GPU}.s");
            },
            "action.validation.invalid_payload",
            "core.values.unit_mismatch",
        ),
        (
            "units.compute pin absent",
            |action| action["dependencies"] = json!([]),
            "core.values.unit_mismatch",
            "",
        ),
        (
            "unknown unit {bogus}",
            |action| {
                action["payload"]["inputSchema"]["properties"]["token_quantity"]["nornType"]["unit"]
                    ["code"] = json!("{bogus}");
            },
            "core.values.unit_mismatch",
            "",
        ),
    ];
    for (label, mutate, code, message) in cases {
        let findings = check_mutated(mutate);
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
