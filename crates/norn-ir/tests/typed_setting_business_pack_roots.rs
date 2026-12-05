#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

//! Typed Setting and `BusinessPack` (composition and ontology) roots.
//!
//! Every fixture of these kinds decodes through the lenient envelope root *and*
//! through the strict typed root, and both re-encode to the same canonical
//! JSON. The two new envelope fixtures pin their Norn1 canonical hashes.

use norn_canonical::HashProfile;
use norn_ir::{ArtifactEnvelope, SettingRoot};
use serde_json::{Value, json};

const SETTING_FIXTURE: &str =
    include_str!("../../../fixtures/ir/retail-reorder-threshold.setting.json");
fn canonical_hash(bytes: &[u8]) -> String {
    HashProfile::Norn1
        .hash_json(bytes)
        .expect("JSON should canonicalize")
}

fn payload_json(source: &str) -> Value {
    let envelope: Value = serde_json::from_str(source).expect("fixture should parse");
    envelope["payload"].clone()
}

/// Decode a payload into its typed root and assert the canonical JSON is
/// unchanged by the typed round-trip.
fn assert_typed_roundtrip<T>(name: &str, payload: &Value) -> T
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    let typed: T = serde_json::from_value(payload.clone())
        .unwrap_or_else(|error| panic!("{name} should decode into its typed root: {error}"));
    let reencoded = serde_json::to_vec(&typed).expect("typed root should encode");
    let source = serde_json::to_vec(payload).expect("payload should encode");
    assert_eq!(
        canonical_hash(&reencoded),
        canonical_hash(&source),
        "{name} canonical JSON changed after typed round-trip"
    );
    typed
}

type Decode = fn(Value) -> bool;

fn decodes<T: serde::de::DeserializeOwned>(payload: Value) -> bool {
    serde_json::from_value::<T>(payload).is_ok()
}

#[test]
fn parameter_exact_1_decimal_literals_survive_envelope_and_runtime() {
    for literal in ["9007199254740993", "0.10", "0.1000000000000000000000000001"] {
        let mut wire: Value = serde_json::from_str(SETTING_FIXTURE).expect("fixture");
        wire["payload"]["value"] = json!(literal);
        let source = serde_json::to_string(&wire).expect("source");
        let envelope: ArtifactEnvelope = serde_json::from_str(&source).expect("envelope");
        let encoded = serde_json::to_string(&envelope).expect("encode");
        assert_eq!(
            canonical_hash(source.as_bytes()),
            canonical_hash(encoded.as_bytes())
        );
        let setting: SettingRoot = assert_typed_roundtrip("exact parameter", &wire["payload"]);
        assert_eq!(
            setting.value.to_json_value(),
            norn_ir::JsonValue::String(literal.into())
        );
        assert_eq!(
            setting.value.runtime_value().expect("runtime"),
            norn_ir::RuntimeValue::from_json_text(literal).expect("exact number")
        );
    }
    for value in [
        json!(9_007_199_254_740_993_u64),
        json!("1e-29"),
        json!("0.00000000000000000000000000001"),
        json!("79228162514264337593543950336"),
        json!("NaN"),
        json!(" 1 "),
    ] {
        let mut payload = payload_json(SETTING_FIXTURE);
        payload["value"] = value.clone();
        assert!(!decodes::<SettingRoot>(payload), "{value}");
    }
}

proptest::proptest! {
    #[test]
    fn parameter_exact_1_generated_literals_preserve_value(
        whole in 0_u64..1_000_000_000_000,
        fraction in 0_u32..100_000_000,
        negative in proptest::bool::ANY,
    ) {
        let literal = format!("{}{whole}.{fraction:08}", if negative { "-" } else { "" });
        let mut payload = payload_json(SETTING_FIXTURE);
        payload["value"] = json!(&literal);
        let setting: SettingRoot = serde_json::from_value(payload.clone()).expect("exact setting");
        proptest::prop_assert_eq!(
            setting.value.runtime_value().expect("exact runtime"),
            norn_ir::RuntimeValue::from_json_text(&literal).expect("exact decimal"));
        proptest::prop_assert_eq!(serde_json::to_value(setting).expect("encode"), payload);
    }
}
