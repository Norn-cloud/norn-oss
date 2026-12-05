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
fn decodes<T: serde::de::DeserializeOwned>(payload: Value) -> bool {
    serde_json::from_value::<T>(payload).is_ok()
}

fn widget_ux_payload() -> Value {
    json!({
        "widgetVersion": "0.1",
        "widgetId": "commerce.widget.orders",
        "dataDependencies": [],
        "viewStates": [{ "stateId": "ready", "kind": "ready" }],
        "actionBindings": [],
        "permissions": [],
        "ux": {
            "uxVersion": "0.1",
            "pages": [{
                "pageId": "orders",
                "name": "Orders",
                "contextParams": [],
                "root": {
                    "nodeId": "orders-list",
                    "component": {
                        "kind": "list",
                        "dataBindingId": "orders",
                        "fields": [],
                        "selection": "single"
                    },
                    "children": [{
                        "nodeId": "order-number-field",
                        "component": { "kind": "field", "fieldId": "order-number" },
                        "children": []
                    }]
                }
            }],
            "dataBindings": [{
                "bindingId": "orders",
                "object": { "id": "commerce.Order", "version": "2.0" },
                "query": {
                    "kind": "object_list",
                    "filters": [],
                    "sort": [],
                    "page": { "size": 20, "maxSize": 100 }
                }
            }, {
                "bindingId": "order-customers",
                "object": { "id": "crm.Customer", "version": "2.0" },
                "query": {
                    "kind": "link_traversal",
                    "sourceBindingId": "orders",
                    "linkId": "customer",
                    "maxDepth": 1,
                    "maxRows": 50,
                    "page": { "size": 10, "maxSize": 50 }
                }
            }],
            "actionBindings": [{
                "bindingId": "approve",
                "action": { "id": "commerce.order.approve", "version": "0.1.0" },
                "inputMapping": {},
                "inputs": {},
                "requiredCapability": "commerce.order.approve"
            }],
            "fields": [{
                "fieldId": "order-number",
                "target": {
                    "kind": "property",
                    "property": { "bindingId": "orders", "propertyId": "order_number" }
                },
                "label": { "en": "Order number" },
                "control": "text"
            }, {
                "fieldId": "approve-reason",
                "target": {
                    "kind": "form_input",
                    "formId": "approve-form",
                    "inputName": "reason"
                },
                "label": { "en": "Reason" },
                "control": "text"
            }],
            "forms": [{
                "formId": "approve-form",
                "mode": "action_input",
                "inputNames": ["reason"],
                "submitBindingId": "approve",
                "submit": {
                    "label": { "en": "Approve" },
                    "confirmation": { "severity": "confirm", "strength": "click" }
                }
            }],
            "actionPlacements": [{
                "placementId": "approve-toolbar",
                "bindingId": "approve",
                "label": { "en": "Approve" },
                "formId": "approve-form",
                "location": "toolbar",
                "order": 1,
                "selectionInputMapping": {},
                "confirmation": { "severity": "safe", "strength": "none" }
            }],
            "navigationItems": [],
            "overrides": []
        }
    })
}

fn widget_ux_with_raw_filter_number(number: &str) -> String {
    let mut payload = widget_ux_payload();
    payload["ux"]["dataBindings"][0]["query"]["filters"] = json!([{
        "property": { "bindingId": "orders", "propertyId": "id" },
        "operator": "eq",
        "value": { "kind": "literal", "value": "__RAW_NUMBER__" }
    }]);
    serde_json::to_string(&payload)
        .expect("UX payload should encode")
        .replace("\"__RAW_NUMBER__\"", number)
}

fn widget_envelope_with_raw_filter_number(number: &str) -> String {
    let marker = "\"value\": \"draft\"";
    assert_eq!(WIDGET_UX_FIXTURE.matches(marker).count(), 1);
    WIDGET_UX_FIXTURE.replacen(marker, &format!("\"value\": {number}"), 1)
}

#[test]
fn widget_ux_raw_json_rejects_only_numbers_that_change_through_jsonvalue() {
    for literal in ["9007199254740993", "0.3000000000000000000000000001"] {
        let raw = widget_ux_with_raw_filter_number(literal);
        assert!(
            serde_json::from_str::<WidgetRoot>(&raw).is_err(),
            "direct WidgetRoot ingress must reject lossy UX literal {literal}"
        );

        let raw_filter = format!("{{\"kind\":\"literal\",\"value\":{literal}}}");
        assert!(
            serde_json::from_str::<norn_ir::widget_ux::WidgetFilterValue>(&raw_filter).is_err(),
            "direct WidgetFilterValue ingress must reject lossy literal {literal}"
        );

        let envelope = widget_envelope_with_raw_filter_number(literal);
        assert!(
            serde_json::from_str::<ArtifactEnvelope>(&envelope).is_err(),
            "full flattened envelope ingress must reject lossy UX literal {literal}"
        );
    }

    for literal in ["9007199254740992", "0.1"] {
        let raw = widget_ux_with_raw_filter_number(literal);
        assert!(serde_json::from_str::<WidgetRoot>(&raw).is_ok());
        let raw_filter = format!("{{\"kind\":\"literal\",\"value\":{literal}}}");
        assert!(serde_json::from_str::<norn_ir::widget_ux::WidgetFilterValue>(&raw_filter).is_ok());
        let envelope = widget_envelope_with_raw_filter_number(literal);
        assert!(serde_json::from_str::<ArtifactEnvelope>(&envelope).is_ok());
    }
}

#[test]
fn widget_ux_value_ingress_guards_precision_without_changing_legacy_paths() {
    let ux_envelope: ArtifactEnvelope = serde_json::from_value(
        serde_json::from_str(WIDGET_UX_FIXTURE).expect("UX fixture should parse as JSON"),
    )
    .expect("in-memory envelope decoding remains compatible");
    assert_eq!(ux_envelope.kind(), ArtifactKind::Widget);

    let value_filter = json!({ "kind": "literal", "value": 9_007_199_254_740_993_u64 });
    assert!(serde_json::from_value::<norn_ir::widget_ux::WidgetFilterValue>(value_filter).is_err());
    assert!(
        serde_json::from_value::<norn_ir::widget_ux::WidgetFilterValue>(json!({
            "kind": "literal",
            "value": 0.1
        }))
        .is_ok()
    );

    let mut widget_value = widget_ux_payload();
    widget_value["ux"]["dataBindings"][0]["query"]["filters"] = json!([{
        "property": { "bindingId": "orders", "propertyId": "id" },
        "operator": "eq",
        "value": { "kind": "literal", "value": 9_007_199_254_740_993_u64 }
    }]);
    assert!(serde_json::from_value::<WidgetRoot>(widget_value).is_err());

    let mut envelope_value: Value =
        serde_json::from_str(WIDGET_UX_FIXTURE).expect("UX fixture should parse as JSON");
    envelope_value["payload"]["ux"]["dataBindings"][0]["query"]["filters"][0]["value"]["value"] =
        json!(9_007_199_254_740_993_u64);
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
    let roundtrip = serde_json::to_value(legacy_envelope).expect("legacy envelope should encode");
    assert_eq!(
        roundtrip["payload"]["extensions"]["numeric-test/0.1.0"]
            .as_f64()
            .expect("extension value should remain numeric")
            .to_bits(),
        constructed_float.to_bits(),
        "non-UX from_value numeric bits must not pass through a text reparse"
    );
}

#[test]
fn whole_numbers_accept_integral_values_only() {
    for (value, ok) in [
        (json!(3), true),
        (json!(3.0), true),
        (json!(0), true),
        (json!(1.5), false),
        (json!(-1), false),
        (json!("3"), false),
    ] {
        assert_eq!(
            serde_json::from_value::<WholeNumber>(value.clone()).is_ok(),
            ok,
            "{value}"
        );
    }
}
