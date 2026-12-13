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

use super::support::{assert_typed_roundtrip, canonical_hash, payload_json};
use norn_ir::{ArtifactEnvelope, SettingRoot};
use serde_json::{Value, json};

const SETTING_FIXTURE: &str =
    include_str!("../../../fixtures/ir/retail-reorder-threshold.setting.json");
fn decodes<T: serde::de::DeserializeOwned>(payload: Value) -> bool {
    serde_json::from_value::<T>(payload).is_ok()
}

#[test]
fn parameter_exact_1_decimal_literals_survive_envelope_and_runtime() {
    crate::check_property(
        ["9007199254740993", "0.10", "0.1000000000000000000000000001"],
        |literal| {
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
        },
    );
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

#[test]
fn parameter_exact_1_generated_literals_preserve_value() {
    use hegel::generators as gs;
    crate::assert_hegel(256, |tc| {
        let whole = tc.draw(gs::integers::<u64>().max_value(999_999_999_999));
        let fraction = tc.draw(gs::integers::<u32>().max_value(99_999_999));
        let negative = tc.draw(gs::booleans());
        let literal = format!("{}{whole}.{fraction:08}", if negative { "-" } else { "" });
        let mut payload = payload_json(SETTING_FIXTURE);
        payload["value"] = json!(&literal);
        let setting: SettingRoot = serde_json::from_value(payload.clone()).expect("exact setting");
        assert_eq!(
            setting.value.runtime_value().expect("exact runtime"),
            norn_ir::RuntimeValue::from_json_text(&literal).expect("exact decimal")
        );
        assert_eq!(serde_json::to_value(setting).expect("encode"), payload);
    });
}
