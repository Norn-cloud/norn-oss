#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

//! The checker receipt binds the ZEN Expression type
//! environment reference and the expression checker profile into
//! the receipt beside the resource-limit profile, the artifact-set identity,
//! the checker version, and the findings digest.

use std::collections::BTreeSet;
use std::path::Path;

use norn_checker::entity_scopes::ScopedView;
use norn_checker::receipt::{
    CHECKER_NAME, CHECKER_VERSION, EXPR_PROFILE, RECEIPT_FORMAT, admission_receipt_sha256,
    recover_legacy_admission_receipt,
};
use norn_checker::{
    CheckReceipt, CheckedArtifactSet, EntityArtifactSetContext, IDENTIFIER_ADMISSION_PROFILE,
    TenantLayer, check_artifact_set_with_receipt,
};
use norn_ir::{ArtifactEnvelope, LimitProfileRef, PropertyTypeName, ResourceLimitProfile};
use serde_json::{Value, json};

const CATALOG: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/commerce.property-types.entity.json");

const INTERFACE: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/party.interface.entity.json");

const SUPPLIER: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/purchasing-supplier.entity.json");

const SKU: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/retail-sku.entity.json");

const UPDATE_ENV: &str = "NORN_CHECKER_UPDATE_GOLDENS";

const GOLDEN: &str = "tests/golden/check-receipt.retail.json";

/// Pinned content hash of the golden receipt. A change here means the
/// receipt's bytes changed: review the golden diff (a field or meaning change
/// is a new `RECEIPT_FORMAT`).
const RETAIL_RECEIPT_SHA256: &str =
    "e6a99657a0874af298ade5b697194467a03d57db545719f66ecefa79d4e857e5";

fn json_of(source: &str) -> Value {
    serde_json::from_str(source).expect("fixture should parse")
}

fn envelopes(values: &[Value]) -> Vec<ArtifactEnvelope> {
    values
        .iter()
        .cloned()
        .map(|value| serde_json::from_value(value).expect("envelope should decode leniently"))
        .collect()
}

fn registry_layer() -> Vec<Value> {
    [CATALOG, INTERFACE, SUPPLIER, SKU]
        .into_iter()
        .map(json_of)
        .collect()
}

fn check_with(
    artifacts: &[Value],
    base: &[Value],
    registry: &BTreeSet<PropertyTypeName>,
    tenant: Option<TenantLayer<'_>>,
    limits: &ResourceLimitProfile,
) -> CheckedArtifactSet {
    let base = envelopes(base);
    let context = EntityArtifactSetContext {
        registry,
        base: &base,
        tenant,
    };
    check_artifact_set_with_receipt(
        &fixture_sources(&envelopes(artifacts), context.base),
        &context,
        limits,
    )
    .expect("receipt should be issued")
}

fn check(artifacts: &[Value]) -> CheckedArtifactSet {
    check_with(
        artifacts,
        &[],
        &BTreeSet::new(),
        None,
        &ResourceLimitProfile::norn_limits_v1(),
    )
}

fn receipt(artifacts: &[Value]) -> CheckReceipt {
    let checked = check(artifacts);
    assert_eq!(
        checked.diagnostics,
        [],
        "fixture set should be clean: {:?}",
        checked.diagnostics
    );
    checked.receipt
}

fn compact(receipt: &CheckReceipt) -> String {
    String::from_utf8(receipt.canonical_json().expect("canonical receipt"))
        .expect("canonical receipt is UTF-8")
}

fn compact_value(value: &Value) -> String {
    String::from_utf8(norn_canonical::canonical_json_of(value).expect("canonical JSON"))
        .expect("canonical JSON is UTF-8")
}

/// The environment of `artifacts` over `base` as their first definition's
/// consumer sees it: every definition these fixtures hold, in one scope.
fn derive_type_env(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    limits: &ResourceLimitProfile,
) -> Result<norn_expr::ZenTypeEnv, Vec<norn_expr::EnvError>> {
    let registry = BTreeSet::new();
    let consumer = artifacts.first().or_else(|| base.first());
    assert!(consumer.is_some(), "a consumer definition");
    consumer
        .map_or_else(
            || ScopedView::uniform(base, &registry),
            |consumer| ScopedView::of(consumer, artifacts, base, &registry),
        )
        .receipt_env(limits)
}

fn pretty(bytes: &[u8]) -> String {
    let value: Value = serde_json::from_slice(bytes).expect("canonical JSON");
    let mut text = serde_json::to_string_pretty(&value).expect("pretty JSON");
    text.push('\n');
    text
}

#[test]
fn retail_receipt_matches_golden_and_pins_env_and_profiles() {
    let values = registry_layer();
    let artifacts = envelopes(&values);
    let limits = ResourceLimitProfile::norn_limits_v1();
    let mut receipt = receipt(&values);
    assert_eq!(receipt.type_env.as_ref().unwrap().version, 3);
    receipt.type_env = Some(
        derive_type_env(&artifacts, &[], &limits)
            .unwrap()
            .reference_at_version(norn_expr::env::TypeEnvVersion::V1)
            .unwrap(),
    );
    let stored = compact(&receipt);
    let hash = receipt.content_sha256().unwrap();
    assert_eq!(
        recover_legacy_admission_receipt(&hash, &artifacts, &[], &limits)
            .expect("historical hash-only receipt recovery"),
        stored
    );
    verify_admission_receipt(&stored, &hash, &artifacts, &[], &limits)
        .expect("historical /1 receipt verifies");
    let mut relabelled: Value = serde_json::from_str(&stored).unwrap();
    relabelled["typeEnv"]["version"] = json!(2);
    let relabelled = compact_value(&relabelled);
    let hash = admission_receipt_sha256(&relabelled).unwrap();
    assert!(verify_admission_receipt(&relabelled, &hash, &artifacts, &[], &limits).is_err());
    let actual = pretty(&receipt.canonical_json().expect("canonical"));
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(GOLDEN);
    if std::env::var_os(UPDATE_ENV).is_some() {
        std::fs::create_dir_all(path.parent().expect("golden directory"))
            .expect("golden directory should be creatable");
        std::fs::write(&path, &actual).expect("write golden");
    }
    let expected = std::fs::read_to_string(&path).expect("read golden");
    assert_eq!(
        actual, expected,
        "{GOLDEN} is stale; regenerate with `{UPDATE_ENV}=1 cargo test -p norn-checker --test suites check_receipt::`"
    );
    assert_eq!(
        receipt.content_sha256().expect("hash"),
        RETAIL_RECEIPT_SHA256,
        "receipt bytes changed: review the golden and re-pin"
    );

    let value: Value = serde_json::from_str(&expected).expect("golden JSON");
    assert_eq!(value["format"], RECEIPT_FORMAT);
    assert_eq!(
        value["checker"],
        json!({ "name": CHECKER_NAME, "version": CHECKER_VERSION })
    );
    assert_eq!(value["exprProfile"], "norn-zen/7");
    assert_eq!(value["identifierProfile"], IDENTIFIER_ADMISSION_PROFILE);
    assert_eq!(EXPR_PROFILE, norn_expr::check::CHECKER_PROFILE);
    assert_eq!(value["typeEnv"]["id"], norn_expr::TYPE_ENV_ID);
    assert_eq!(value["typeEnv"]["version"], 1);
    assert_eq!(value["admitted"], true);
    assert_eq!(value["diagnostics"]["count"], 0);
    assert_eq!(
        value["artifactSet"]["artifacts"].as_array().map(Vec::len),
        Some(4)
    );
    assert_eq!(receipt.limit_profile, LimitProfileRef::norn_limits_v1());
}

#[test]
fn stored_receipts_refuse_tampering_unknown_profiles_and_definition_drift() {
    let artifacts = registry_layer();
    let stored_envelopes = envelopes(&artifacts);
    let limits = ResourceLimitProfile::norn_limits_v1();
    let current = receipt(&artifacts);
    let mut reversed = artifacts.clone();
    reversed.reverse();
    assert_eq!(compact(&current), compact(&receipt(&reversed)));
    let stored = compact(&current);
    let sha256 = current.content_sha256().expect("receipt hash");

    let mut tampered: Value = serde_json::from_str(&stored).expect("receipt JSON");
    tampered["checker"]["version"] = json!("0.1.0");
    tampered["exprProfile"] = json!("norn-zen/5");
    let tampered = compact_value(&tampered);
    assert!(matches!(
        verify_admission_receipt(&tampered, &sha256, &stored_envelopes, &[], &limits),
        Err(norn_checker::ReceiptError::ReceiptHashMismatch { .. })
    ));

    let mut unknown = current;
    unknown.expr_profile = "norn-zen/99".to_owned();
    let unknown_body = compact(&unknown);
    let unknown_hash = unknown.content_sha256().expect("unknown hash");
    assert!(matches!(
        verify_admission_receipt(
            &unknown_body,
            &unknown_hash,
            &stored_envelopes,
            &[],
            &limits
        ),
        Err(norn_checker::ReceiptError::UnsupportedReceiptVersion { .. })
    ));

    let mut changed = artifacts;
    changed[3]["payload"]["objectType"]["description"] = json!("Definition drift.");
    let changed = envelopes(&changed);
    assert!(matches!(
        verify_admission_receipt(&stored, &sha256, &changed, &[], &limits),
        Err(norn_checker::ReceiptError::InvalidStoredReceipt { .. })
    ));
}

fn fixture_sources(
    artifacts: &[norn_ir::ArtifactEnvelope],
    base: &[norn_ir::ArtifactEnvelope],
) -> norn_checker::receipt::ReceiptSources {
    let candidates = norn_ir::runtime::encode(artifacts).expect("receipt fixture");
    let base = norn_ir::runtime::encode(base).expect("receipt fixture");
    norn_checker::ReceiptSources::new(
        candidates.as_array().expect("receipt fixture"),
        base.as_array().expect("receipt fixture"),
    )
    .expect("receipt fixture")
}

fn verify_admission_receipt(
    stored: &str,
    hash: &str,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    limits: &ResourceLimitProfile,
) -> Result<norn_checker::ReceiptVersion, norn_checker::ReceiptError> {
    let candidates = norn_ir::runtime::encode(artifacts)
        .map_err(|detail| norn_checker::ReceiptError::InvalidStoredReceipt { detail })?;
    let installed = norn_ir::runtime::encode(base)
        .map_err(|detail| norn_checker::ReceiptError::InvalidStoredReceipt { detail })?;
    norn_checker::receipt::verify_admission_receipt_sources(
        stored,
        hash,
        candidates.as_array().expect("receipt fixture"),
        installed.as_array().expect("receipt fixture"),
        limits,
    )
}
