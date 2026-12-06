//! the outcome algebra, UI SDK layers (L1), every pending exit (L2),
//! notifications (L3), Retry or Close (L4), the authority split (L5), agent capabilities (L6),
//! marked and exact values, and behaviours from the generated UI SDK catalog. Each law has a
//! fixture it refuses and one it admits.

use super::{
    WIDGET_ID, action_artifact, approve_machine, customer_entity, drop_transition, edit, envelope,
    findings_with_support, machine_widget, order_entity, widget_findings,
};
use crate::{JsonAt, TestMust};
use norn_checker::Diagnostic;
use serde_json::{Value, json};

/// `(code, pointer, message)` of every finding on the widget whose code starts with a prefix.
fn coded(found: Vec<Diagnostic>, prefixes: &[&str]) -> Vec<(String, String, String)> {
    found
        .into_iter()
        .filter(|finding| finding.artifact_id.as_deref() == Some(WIDGET_ID))
        .filter(|finding| {
            prefixes
                .iter()
                .any(|p| finding.code.as_str().starts_with(p))
        })
        .map(|finding| {
            let pointer = finding.span.map_or_default(|span| span.pointer);
            (finding.code.as_str().to_owned(), pointer, finding.message)
        })
        .collect()
}

fn assert_refuses(found: &[(String, String, String)], code: &str, part: &str) {
    assert!(
        found.iter().any(|(c, _, m)| c == code && m.contains(part)),
        "expected {code} containing {part:?}; got {found:#?}"
    );
}

fn assert_admits(found: &[(String, String, String)], code: &str) {
    assert!(
        !found.iter().any(|(c, _, _)| c == code),
        "expected no {code}; got {found:#?}"
    );
}

const LAYER: &str = "widget.layer.dismissal_refused_without_cause";

/// The approve page with a `confirming` idle state the orders list opens, and a UI SDK layer.
fn layered(entry: &str, props: &Value, held_in: &Value, change: impl FnOnce(&mut Value)) -> Value {
    let mut widget = machine_widget(approve_machine());
    let ux = widget.at_mut("payload").at_mut("ux");
    let page = ux.at_mut("pages").at_mut(0);
    page.at_mut("root").at_mut("children").as_array_mut().req("children").push(json!({
        "nodeId": "confirm-layer",
        "component": { "kind": "catalog", "entry": { "entryId": entry }, "props": props, "heldIn": held_in },
        "children": [{
            "nodeId": "cancel-node",
            "component": { "kind": "control", "label": { "en": "Cancel", "ar": "إلغاء" }, "input": "trigger" },
            "children": []
        }]
    }));
    let machine = page.at_mut("machine");
    machine
        .at_mut("states")
        .as_array_mut()
        .req("states")
        .push(json!({ "stateId": "confirming", "role": "idle" }));
    machine.at_mut("events").as_array_mut().req("events").extend([
        json!({ "eventId": "confirm-open", "source": { "kind": "user", "nodeId": "orders-list-node" } }),
        json!({ "eventId": "confirm-cancel", "source": { "kind": "user", "nodeId": "cancel-node" } }),
        json!({ "eventId": "confirm-ask", "source": { "kind": "user", "nodeId": "confirm-layer", "emits": "onDismissAttempt" } }),
    ]);
    machine.at_mut("transitions").as_array_mut().req("transitions").extend([
        json!({ "transitionId": "confirm-open", "from": "browsing", "on": "confirm-open", "target": "confirming" }),
        json!({ "transitionId": "confirm-cancel", "from": "confirming", "on": "confirm-cancel", "target": "browsing" }),
    ]);
    change(machine);
    widget
}

fn without(machine: &mut Value, transition: &str) {
    drop_transition(machine, transition);
}

fn layer_codes(widget: Value) -> Vec<(String, String, String)> {
    coded(
        widget_findings(widget),
        &[
            "widget.layer.",
            "widget.catalog.",
            "widget.view.",
            "widget.validation.",
        ],
    )
}

#[test]
fn l1_an_accidental_dismissal_lock_needs_pending_a_question_or_cancel() {
    let found = layer_codes(layered(
        "ui-sdk:alert-dialog",
        &json!({}),
        &json!(["confirming"]),
        |_| {},
    ));
    assert_admits(&found, LAYER);
    let found = layer_codes(layered(
        "ui-sdk:alert-dialog",
        &json!({}),
        &json!(["confirming"]),
        |m| {
            without(m, "confirm-cancel");
        },
    ));
    assert_refuses(&found, LAYER, "locks out an outside press or swipe");
    let found = layer_codes(layered(
        "ui-sdk:dialog",
        &json!({ "dismissible": "false" }),
        &json!(["confirming"]),
        |m| {
            without(m, "confirm-cancel");
            m.at_mut("transitions").as_array_mut().req("transitions").push(json!({
            "transitionId": "confirm-ask", "from": "confirming", "on": "confirm-ask", "target": "browsing"
        }));
        },
    ));
    assert_admits(&found, LAYER);
    let found = layer_codes(layered(
        "ui-sdk:alert-dialog",
        &json!({}),
        &json!(["failed"]),
        |_| {},
    ));
    assert_refuses(&found, LAYER, "`failed`");
    let found = layer_codes(layered("ui-sdk:dialog", &json!({}), &json!([]), |_| {}));
    assert_admits(&found, LAYER);
}

const NOTIFICATION: &str = "widget.layer.notification_intrusive";

fn toast(props: &Value, held_in: &Value) -> Vec<(String, String, String)> {
    let mut widget = machine_widget(approve_machine());
    widget
        .at_mut("payload")
        .at_mut("ux")
        .at_mut("pages")
        .at_mut(0)
        .at_mut("root")
        .at_mut("children")
        .as_array_mut()
        .req("children")
        .push(json!({
        "nodeId": "status-toast",
        "component": { "kind": "catalog", "entry": { "entryId": "ui-sdk:toast" }, "props": props, "heldIn": held_in },
        "children": []
    }));
    layer_codes(widget)
}

#[test]
fn l3_notifications_never_hold_the_page() {
    assert_admits(
        &toast(
            &json!({ "priority": "\"polite\"", "duration": "5000" }),
            &json!([]),
        ),
        NOTIFICATION,
    );
    assert_admits(&toast(&json!({}), &json!([])), NOTIFICATION);
    assert_admits(
        &toast(&json!({ "priority": "\"assertive\"" }), &json!([])),
        NOTIFICATION,
    );
    assert_admits(
        &toast(&json!({ "type": "\"error\"" }), &json!([])),
        NOTIFICATION,
    );
    assert_refuses(
        &toast(
            &json!({ "type": "\"loading\"", "dismissible": "false" }),
            &json!([]),
        ),
        NOTIFICATION,
        "neither expires nor can be dismissed",
    );
    assert_refuses(
        &toast(&json!({}), &json!(["browsing"])),
        NOTIFICATION,
        "held open",
    );
    let mut widget = machine_widget(approve_machine());
    widget["payload"]["ux"]["pages"][0]["root"]["behaviors"] =
        json!(["platform/announce", "popups/modal"]);
    assert_refuses(&layer_codes(widget), NOTIFICATION, "never modal");
}

const AUTHORITY: &str = "widget.authority.action_outside_binding";

#[test]
fn l5_an_action_is_reached_only_through_its_binding() {
    let operation = |operation_id: &str| {
        coded(
            widget_findings(edit(approve_machine(), |m| {
                m["states"][1]["awaits"] =
                    json!({ "kind": "operation", "operationId": operation_id });
            })),
            &["widget.authority."],
        )
    };
    assert_refuses(&operation("callAction"), AUTHORITY, "callAction");
    assert_refuses(&operation("post_message"), AUTHORITY, "post_message");
    assert_admits(&operation("decideDecision"), AUTHORITY);
    assert_admits(
        &coded(
            widget_findings(machine_widget(approve_machine())),
            &["widget.authority."],
        ),
        AUTHORITY,
    );
}

#[test]
fn l6_a_renderer_without_agent_redaction_and_confirm_must_refuse() {
    let widget = envelope(layered("ui-sdk:dialog", &json!({}), &json!([]), |_| {}));
    let norn_ir::ArtifactPayload::Widget(payload) = &widget.payload else {
        panic!("widget payload");
    };
    let ux: norn_ir::WidgetUx =
        serde_json::from_value(serde_json::to_value(payload.ux.as_value().req("ux")).req("ux"))
            .req("typed ux");
    let required = norn_ui_checker::ui_sdk::renderer_capabilities(&ux);
    assert!(required.contains("ui-sdk:dialog"), "{required:?}");
    let without_agent: std::collections::BTreeSet<String> = required
        .iter()
        .filter(|capability| !capability.starts_with("agent:"))
        .cloned()
        .collect();
    let missing = norn_ui_checker::ui_sdk::missing_renderer_capabilities(&ux, &without_agent);
    assert_eq!(
        missing.into_iter().collect::<Vec<_>>(),
        ["agent:confirm", "agent:redaction"]
    );
    assert!(norn_ui_checker::ui_sdk::missing_renderer_capabilities(&ux, &required).is_empty());
    let steps = norn_ui_checker::ui_sdk::agent_steps(&ux);
    assert!(
        steps["confirm-layer"].iter().any(|step| step == "setOpen"),
        "{steps:?}"
    );
}

/// The order entity with an exact decimal `total` and a marked `email`, and a widget listing both
/// through the contract's own renderers for numbers and text.
fn handled(number: Value, text: Value) -> Vec<(String, String, String)> {
    let mut order = order_entity();
    let payload = order.at_mut("payload");
    let properties = payload
        .at_mut("objectType")
        .at_mut("properties")
        .as_array_mut()
        .req("properties");
    properties.push(json!({ "id": "total", "type": { "kind": "decimal", "scale": 2 } }));
    properties
        .push(json!({ "id": "email", "type": { "kind": "text" }, "markings": ["pii.contact"] }));
    let mut widget = machine_widget(approve_machine());
    let ux = widget.at_mut("payload").at_mut("ux");
    ux.at_mut("pages")
        .at_mut(0)
        .at_mut("root")
        .at_mut("children")
        .at_mut(0)
        .at_mut("component")
        .at_mut("fields")
        .as_array_mut()
        .req("fields")
        .extend([
            json!({ "bindingId": "orders", "propertyId": "total" }),
            json!({ "bindingId": "orders", "propertyId": "email" }),
        ]);
    let mut catalog = Vec::new();
    for (entry, value_type, handles) in [("money", "number", number), ("plain", "text", text)] {
        if !handles.is_null() {
            catalog.push(json!({ "entryId": entry, "label": { "en": entry }, "trust": "native", "renders": value_type, "handles": handles }));
        }
    }
    ux.set("catalog", Value::Array(catalog));
    coded(
        findings_with_support(
            widget,
            vec![order, customer_entity(), action_artifact()],
            &[],
        ),
        &["widget.binding."],
    )
}

#[test]
fn a_marked_or_exact_value_needs_a_renderer_that_handles_it() {
    let found = handled(json!([]), json!([]));
    assert_refuses(&found, "widget.binding.exact_value_unhandled", "total");
    assert_refuses(&found, "widget.binding.marked_value_unhandled", "email");
    let found = handled(json!(["exact"]), json!(["masked"]));
    assert_eq!(found, [], "{found:#?}");
    let found = handled(Value::Null, Value::Null);
    assert_eq!(found, [], "{found:#?}");
}
