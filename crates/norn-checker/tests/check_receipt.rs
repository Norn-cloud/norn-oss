#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]
use norn_checker::{CheckReceipt, EntityArtifactSetContext, check_artifact_set_with_receipt};
use norn_ir::{ArtifactEnvelope, ResourceLimitProfile};
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::collections::BTreeSet;
const CATALOG: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/commerce.property-types.entity.json");
const INTERFACE: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/party.interface.entity.json");
const SUPPLIER: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/purchasing-supplier.entity.json");
const SKU: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/retail-sku.entity.json");
fn envelopes(values: &[Value]) -> Vec<ArtifactEnvelope> {
    values
        .iter()
        .cloned()
        .map(|value| serde_json::from_value(value).expect("envelope should decode leniently"))
        .collect()
}
fn registry_layer() -> Vec<Value> {
    [CATALOG, INTERFACE, SUPPLIER, SKU]
        .map(|source| serde_json::from_str::<Value>(source).expect("fixture should parse"))
        .into()
}
fn receipt(artifacts: &[Value]) -> CheckReceipt {
    let context = EntityArtifactSetContext {
        registry: &BTreeSet::new(),
        base: &[],
        tenant: None,
    };
    let sources = fixture_sources(&envelopes(artifacts), &[]);
    let limits = ResourceLimitProfile::norn_limits_v1();
    let checked = check_artifact_set_with_receipt(&sources, &context, &limits).expect("receipt");
    assert_eq!(checked.diagnostics, [], "fixture set should be clean");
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
#[test]
fn stored_receipts_refuse_tampering_unknown_profiles_and_definition_drift() {
    crate::checker_fixture::hegel(256, |tc| {
        let historical = tc.draw(crate::checker_fixture::ints::<u16>(3u16, 5));
        let profile = tc.draw(crate::checker_fixture::ints::<u16>(100u16, 999));
        let description = tc.draw(gs::from_regex("[a-z]{1,32}"));
        let turn = tc.draw(gs::integers::<usize>().max_value(3));
        let artifacts = registry_layer();
        let stored_envelopes = envelopes(&artifacts);
        let limits = ResourceLimitProfile::norn_limits_v1();
        let current = receipt(&artifacts);
        let mut reversed = artifacts.clone();
        reversed.rotate_left(turn);
        assert_eq!(compact(&current), compact(&receipt(&reversed)));
        let stored = compact(&current);
        let sha256 = current.content_sha256().expect("receipt hash");
        let mut tampered: Value = serde_json::from_str(&stored).expect("receipt JSON");
        tampered["checker"]["version"] = json!("0.1.0");
        tampered["exprProfile"] = json!(format!("norn-zen/{historical}"));
        let tampered = compact_value(&tampered);
        assert!(matches!(
            verify_admission_receipt(&tampered, &sha256, &stored_envelopes, &[], &limits),
            Err(norn_checker::ReceiptError::ReceiptHashMismatch { .. })
        ));
        let mut unknown = current;
        unknown.expr_profile = format!("norn-zen/{profile}");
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
        changed[3]["payload"]["objectType"]["description"] = json!(description);
        let changed = envelopes(&changed);
        assert!(matches!(
            verify_admission_receipt(&stored, &sha256, &changed, &[], &limits),
            Err(norn_checker::ReceiptError::InvalidStoredReceipt { .. })
        ));
    });
}
