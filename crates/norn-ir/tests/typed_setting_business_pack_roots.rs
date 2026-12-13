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

use super::support::{assert_typed_roundtrip, canonical_hash};
use norn_ir::{ArtifactEnvelope, SettingRoot};
use serde_json::{Value, json};

const SETTING_FIXTURE: &str =
    include_str!("../../../fixtures/ir/retail-reorder-threshold.setting.json");
#[test]
fn parameter_exact_1_generated_literals_preserve_value() {
    use hegel::generators as gs;
    crate::assert_hegel(256, |tc| {
        let whole = tc.draw(gs::integers::<u64>());
        let fraction = tc.draw(gs::integers::<u32>().max_value(99_999_999));
        let negative = tc.draw(gs::booleans());
        let literal = format!("{}{whole}.{fraction:08}", if negative { "-" } else { "" });
        let mut wire: Value = serde_json::from_str(SETTING_FIXTURE).expect("fixture");
        wire["payload"]["value"] = json!(&literal);
        let source = serde_json::to_string(&wire).expect("source");
        let envelope: ArtifactEnvelope = serde_json::from_str(&source).expect("envelope");
        let encoded = serde_json::to_string(&envelope).expect("encode");
        assert_eq!(
            canonical_hash(source.as_bytes()),
            canonical_hash(encoded.as_bytes())
        );
        let setting: SettingRoot = assert_typed_roundtrip("exact parameter", &wire["payload"]);
        assert_eq!(
            setting.value.runtime_value().expect("exact runtime"),
            norn_ir::RuntimeValue::from_json_text(&literal).expect("exact decimal")
        );
    });
}
