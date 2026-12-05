#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use norn_ir::{ArtifactKind, artifact_payload_schema};
use serde_json::{Value, json};

fn widget_schema() -> Value {
    serde_json::to_value(artifact_payload_schema(&ArtifactKind::Widget)).expect("widget schema")
}

fn valid_widget_payload() -> Value {
    json!({
        "widgetVersion": "0.1", "widgetId": "commerce.widget.orders", "dataDependencies": [],
        "viewStates": [{"stateId": "ready", "kind": "ready"}], "actionBindings": [], "permissions": [],
        "ux": {
            "uxVersion": "0.1",
            "pages": [{"pageId": "orders", "name": "Orders", "contextParams": [], "root": {
                "nodeId": "orders-list",
                "component": {"kind": "list", "dataBindingId": "orders", "fields": [], "selection": "single"},
                "children": [{"nodeId": "order-number-field", "component": {"kind": "field", "fieldId": "order-number"}, "children": []}]
            }}],
            "dataBindings": [
                {"bindingId": "orders", "object": {"id": "commerce.Order", "version": "2.0"}, "query": {"kind": "object_list", "filters": [], "sort": [], "page": {"size": 20, "maxSize": 100}}},
                {"bindingId": "order-customers", "object": {"id": "crm.Customer", "version": "2.0"}, "query": {"kind": "link_traversal", "sourceBindingId": "orders", "linkId": "customer", "maxDepth": 1, "maxRows": 50, "page": {"size": 10, "maxSize": 50}}}
            ],
            "actionBindings": [{"bindingId": "approve", "action": {"id": "commerce.order.approve", "version": "0.1.0"}, "inputMapping": {}, "inputs": {}, "requiredCapability": "commerce.order.approve"}],
            "fields": [
                {"fieldId": "order-number", "target": {"kind": "property", "property": {"bindingId": "orders", "propertyId": "order_number"}}, "label": {"en": "Order number"}, "control": "text"},
                {"fieldId": "approve-reason", "target": {"kind": "form_input", "formId": "approve-form", "inputName": "reason"}, "label": {"en": "Reason"}, "control": "text"}
            ],
            "forms": [{"formId": "approve-form", "mode": "action_input", "inputNames": ["reason"], "submitBindingId": "approve", "submit": {"label": {"en": "Approve"}, "confirmation": {"severity": "confirm", "strength": "click"}}}],
            "actionPlacements": [{"placementId": "approve-toolbar", "bindingId": "approve", "label": {"en": "Approve"}, "formId": "approve-form", "location": "toolbar", "order": 1, "selectionInputMapping": {}, "confirmation": {"severity": "safe", "strength": "none"}}],
            "navigationItems": [], "overrides": []
        }
    })
}

fn validation_errors(schema: &Value, instance: &Value) -> Vec<String> {
    jsonschema::options()
        .build(schema)
        .expect("schema compiles")
        .iter_errors(instance)
        .map(|e| e.to_string())
        .collect()
}

fn assert_rejected(schema: &Value, instance: &Value, case: &str) {
    assert_ne!(
        validation_errors(schema, instance).len(),
        0,
        "{case} should fail schema validation"
    );
}

#[test]
fn widget_ux_payload_schema_accepts_a_closed_bounded_contract() {
    let errors = validation_errors(&widget_schema(), &valid_widget_payload());
    assert_eq!(errors.len(), 0, "valid Widget UX payload: {errors:?}");
}

#[test]
fn widget_ux_payload_schema_rejects_invalid_versions_null_and_unknown_members() {
    type Mutator = fn(&mut Value);
    let (schema, payload) = (widget_schema(), valid_widget_payload());
    let cases: [(&str, Mutator); 5] = [
        ("unknown UX version", |v| {
            v["ux"]["uxVersion"] = json!("0.2");
        }),
        ("null UX", |v| v["ux"] = Value::Null),
        ("unknown UX member", |v| v["ux"]["unexpected"] = json!(true)),
        ("unknown query member", |v| {
            v["ux"]["dataBindings"][0]["query"]["unexpected"] = json!(true);
        }),
        ("unknown component member", |v| {
            v["ux"]["pages"][0]["root"]["component"]["unexpected"] = json!(true);
        }),
    ];
    for (case, mutate) in cases {
        let mut invalid = payload.clone();
        mutate(&mut invalid);
        assert_rejected(&schema, &invalid, case);
    }
}

#[test]
fn widget_ux_payload_schema_requires_list_and_traversal_bounds() {
    let (schema, payload) = (widget_schema(), valid_widget_payload());
    let mut invalid = payload.clone();
    invalid["ux"]["dataBindings"][0]["query"]
        .as_object_mut()
        .expect("obj")
        .remove("page");
    assert_rejected(&schema, &invalid, "list query without page bounds");
    for bound in ["maxDepth", "maxRows", "page"] {
        let mut invalid = payload.clone();
        invalid["ux"]["dataBindings"][1]["query"]
            .as_object_mut()
            .expect("obj")
            .remove(bound);
        assert_rejected(&schema, &invalid, &format!("traversal without {bound}"));
    }
}

#[test]
fn child_grid_schema_is_closed_and_requires_its_ordered_collection_contract() {
    let schema = widget_schema();
    let component = schema["$defs"]["WidgetComponent"]["oneOf"]
        .as_array()
        .expect("variants")
        .iter()
        .find(|v| v["properties"]["kind"]["const"] == "child_grid")
        .expect("child_grid");
    assert_eq!(component["additionalProperties"], json!(false));
    for member in [
        "formId",
        "label",
        "collectionId",
        "orderingKey",
        "rowOpsInputName",
        "maxRows",
        "fieldIds",
    ] {
        assert!(
            component["required"]
                .as_array()
                .is_some_and(|m| m.iter().any(|v| v.as_str() == Some(member))),
            "{member}"
        );
    }
    let mut payload = valid_widget_payload();
    payload["ux"]["pages"][0]["root"]["children"].as_array_mut().expect("children").push(json!({
        "nodeId": "items-grid",
        "component": {"kind": "child_grid", "formId": "approve-form", "label": {"en": "Items"}, "collectionId": "items", "orderingKey": "idx", "rowOpsInputName": "rows", "maxRows": 8, "fieldIds": ["item-name"]},
        "children": []
    }));
    payload["ux"]["fields"].as_array_mut().expect("fields").push(json!({
        "fieldId": "item-name",
        "target": {"kind": "child_row_property", "formId": "approve-form", "collectionId": "items", "propertyId": "name"},
        "label": {"en": "Item name"}, "control": "text"
    }));
    assert_eq!(validation_errors(&schema, &payload).len(), 0);
    payload["ux"]["pages"][0]["root"]["children"][1]["component"]["unexpected"] = json!(true);
    assert_rejected(&schema, &payload, "unknown child grid member");
}

#[test]
fn orders_customer_widget_fixture_is_valid_against_the_generated_schema() {
    let envelope: Value = serde_json::from_str(include_str!(
        "../../../fixtures/ir/ux-orders-customer.widget.json"
    ))
    .expect("fixture");
    let errors = validation_errors(&widget_schema(), &envelope["payload"]);
    assert_eq!(
        errors.len(),
        0,
        "demo Widget UX fixture schema errors: {errors:?}"
    );
}
