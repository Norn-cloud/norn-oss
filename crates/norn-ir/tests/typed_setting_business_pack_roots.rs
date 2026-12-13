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
use hegel::generators as gs;
use norn_ir::{ArtifactEnvelope, SettingRoot};
use serde_json::{Value, json};

const SETTING_FIXTURE: &str =
    include_str!("../../../fixtures/ir/retail-reorder-threshold.setting.json");
const ADMITTED: [&str; 3] = ["9007199254740993", "0.10", "0.1000000000000000000000000001"];
const REFUSED: [&str; 6] = [
    "9007199254740993",
    r#""1e-29""#,
    r#""0.00000000000000000000000000001""#,
    r#""79228162514264337593543950336""#,
    r#""NaN""#,
    r#"" 1 ""#,
];

fn admitted(literal: &str) {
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
        setting.value.runtime_value().expect("exact runtime"),
        norn_ir::RuntimeValue::from_json_text(literal).expect("exact decimal")
    );
}

fn refused(raw: &str) {
    let mut payload = payload_json(SETTING_FIXTURE);
    payload["value"] = serde_json::from_str(raw).expect("raw JSON value");
    assert!(
        serde_json::from_value::<SettingRoot>(payload).is_err(),
        "{raw}"
    );
}

#[test]
fn parameter_exact_1_generated_literals_preserve_value() {
    crate::check_property(ADMITTED, admitted);
    crate::check_property(REFUSED, refused);
    crate::assert_hegel(256, |tc| {
        let whole = tc.draw(gs::integers::<u64>());
        let fraction = tc.draw(gs::integers::<u32>().max_value(99_999_999));
        let sign = if tc.draw(gs::booleans()) { "-" } else { "" };
        let literal = if tc.draw(gs::booleans()) {
            format!("{sign}{whole}")
        } else {
            format!("{sign}{whole}.{fraction:08}")
        };
        admitted(&literal);
        let at = tc.draw(gs::integers::<usize>().max_value(literal.len()));
        let (head, tail) = literal.split_at(at);
        let foreign = tc.draw(gs::sampled_from(&['e', 'E', '+', ' ', 'N', 'x', '_'][..]));
        let digit = tc.draw(gs::integers::<u8>().min_value(1).max_value(9));
        let overflow = 79_228_162_514_264_337_593_543_950_336_u128.checked_add(u128::from(whole));
        let raw = match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => format!("{sign}{whole}"),
            1 => json!(format!("{head}{foreign}{tail}")).to_string(),
            2 => json!(format!("0.{fraction:028}{digit}")).to_string(),
            _ => json!(format!("{sign}{}", overflow.expect("below u128::MAX"))).to_string(),
        };
        refused(&raw);
    });
}
