#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

//! Typed Access (`policy`), Widget, Connector, Customization, and
//! View (`derived`) roots.
//!
//! Every fixture of these kinds decodes through the lenient envelope root *and*
//! through the strict typed root, and both re-encode to the same canonical
//! JSON. The three new envelope fixtures pin their Norn1 canonical hashes.

use norn_ir::{ArtifactEnvelope, ArtifactKind, WholeNumber, WidgetRoot};
use serde_json::{Value, json};

const WIDGET_FIXTURE: &str = include_str!("../../../fixtures/ir/retail-replenishment.widget.json");
const WIDGET_UX_FIXTURE: &str = include_str!("../../../fixtures/ir/ux-orders-customer.widget.json");
fn widget_ux_payload() -> Value {
    super::support::payload_json(WIDGET_UX_FIXTURE)
}

fn widget_envelope_with_raw_filter_number(number: &str) -> String {
    let marker = "\"value\": \"draft\"";
    assert_eq!(WIDGET_UX_FIXTURE.matches(marker).count(), 1);
    WIDGET_UX_FIXTURE.replacen(marker, &format!("\"value\": {number}"), 1)
}

#[test]
fn widget_ux_raw_json_rejects_only_numbers_that_change_through_jsonvalue() {
    #[derive(serde::Deserialize)]
    struct RawWidget<'a> {
        #[serde(borrow)]
        payload: &'a serde_json::value::RawValue,
    }
    use hegel::generators as gs;
    crate::assert_hegel(128, |tc| {
        let near = tc.draw(
            gs::integers::<u64>()
                .min_value(9_007_199_254_740_980)
                .max_value(9_007_199_254_741_024),
        );
        let fraction = tc.draw(gs::from_regex("0\\.[0-9]{0,27}[1-9]"));
        let literal = if tc.draw(gs::booleans()) {
            near.to_string()
        } else {
            fraction
        };
        let accepted = literal.parse::<f64>().expect("finite decimal").to_string() == literal;
        let envelope = widget_envelope_with_raw_filter_number(&literal);
        let raw: RawWidget<'_> = serde_json::from_str(&envelope).expect("raw widget envelope");
        let filter = format!(r#"{{"kind":"literal","value":{literal}}}"#);
        assert_eq!(
            serde_json::from_str::<WidgetRoot>(raw.payload.get()).is_ok(),
            accepted,
            "{literal}"
        );
        assert_eq!(
            serde_json::from_str::<norn_ir::widget_ux::WidgetFilterValue>(&filter).is_ok(),
            accepted,
            "{literal}"
        );
        assert_eq!(
            serde_json::from_str::<ArtifactEnvelope>(&envelope).is_ok(),
            accepted,
            "{literal}"
        );
    });
}

#[test]
fn widget_ux_value_ingress_guards_precision_without_changing_legacy_paths() {
    crate::check_property(
        (9_007_199_254_740_993_u64..=9_007_199_254_741_009).step_by(2),
        |n| {
            let ux_envelope: ArtifactEnvelope = serde_json::from_value(
                serde_json::from_str(WIDGET_UX_FIXTURE).expect("UX fixture should parse as JSON"),
            )
            .expect("in-memory envelope decoding remains compatible");
            assert_eq!(ux_envelope.kind(), ArtifactKind::Widget);

            let value_filter = json!({ "kind": "literal", "value": n });
            assert!(
                serde_json::from_value::<norn_ir::widget_ux::WidgetFilterValue>(value_filter)
                    .is_err()
            );
            assert!(
                serde_json::from_value::<norn_ir::widget_ux::WidgetFilterValue>(json!({
                    "kind": "literal",
                    "value": 0.1
                }))
                .is_ok()
            );

            let mut widget_value = widget_ux_payload();
            widget_value["ux"]["dataBindings"][0]["query"]["filters"][0]["value"]["value"] =
                json!(n);
            assert!(serde_json::from_value::<WidgetRoot>(widget_value).is_err());

            let mut envelope_value: Value =
                serde_json::from_str(WIDGET_UX_FIXTURE).expect("UX fixture should parse as JSON");
            envelope_value["payload"]["ux"]["dataBindings"][0]["query"]["filters"][0]["value"]["value"] =
                json!(n);
            assert!(serde_json::from_value::<ArtifactEnvelope>(envelope_value).is_err());

            let legacy_with_large_number = WIDGET_FIXTURE.replace(
                "\"kind\": \"ready\"",
                "\"kind\": \"ready\", \"legacyNumber\": 9007199254740993",
            );
            assert!(serde_json::from_str::<ArtifactEnvelope>(&legacy_with_large_number).is_ok());

            let constructed_float = 9.1417e60_f64;
            let mut legacy_value: Value =
                serde_json::from_str(WIDGET_FIXTURE).expect("legacy widget should parse as JSON");
            legacy_value["payload"]["extensions"] = json!({
                "numeric-test/0.1.0": constructed_float
            });
            let legacy_envelope: ArtifactEnvelope = serde_json::from_value(legacy_value)
                .expect("legacy constructed float should remain accepted");
            let roundtrip =
                serde_json::to_value(legacy_envelope).expect("legacy envelope should encode");
            assert_eq!(
                roundtrip["payload"]["extensions"]["numeric-test/0.1.0"]
                    .as_f64()
                    .expect("extension value should remain numeric")
                    .to_bits(),
                constructed_float.to_bits(),
                "non-UX from_value numeric bits must not pass through a text reparse"
            );
        },
    );
}

#[test]
fn whole_numbers_accept_integral_values_only() {
    crate::check_property(-64_i32..=64, |n| {
        for value in [json!(n), json!(f64::from(n) / 2.0), json!(n.to_string())] {
            let ok = value.as_f64().is_some_and(|x| x >= 0.0 && x.fract() == 0.0);
            assert_eq!(
                serde_json::from_value::<WholeNumber>(value.clone()).is_ok(),
                ok,
                "{value}"
            );
        }
    });
}
