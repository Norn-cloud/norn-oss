#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test assertions"
)]

use crate::ir_fixture as ir;
use norn_checker::{DefinitionDiff, decode_artifact_json, diff_definition_sets};
use serde_json::{Value, json};

const SALES_ORDER: &str = include_str!("fixtures/mapping/model/commerce.sales-order.entity.json");

fn decode(value: &Value) -> norn_ir::ArtifactEnvelope {
    decode_artifact_json(value).expect("fixture is a decodable artifact")
}

fn object_type_artifact(artifact_id: &str, object_type: Value) -> norn_ir::ArtifactEnvelope {
    let mut artifact: Value = serde_json::from_str(SALES_ORDER).expect("entity fixture JSON");
    artifact["artifactId"] = json!(artifact_id);
    artifact["name"] = json!(artifact_id.rsplit('.').next().unwrap_or("entity"));
    artifact["payload"] = json!({"entityVersion": "2.0"});
    artifact["payload"]["objectType"] = object_type;
    decode(&artifact)
}

fn interface_artifact(artifact_id: &str, interface: Value) -> norn_ir::ArtifactEnvelope {
    let mut artifact: Value = serde_json::from_str(SALES_ORDER).expect("entity fixture JSON");
    artifact["artifactId"] = json!(artifact_id);
    artifact["name"] = json!(artifact_id.rsplit('.').next().unwrap_or("entity"));
    artifact["payload"] = json!({"entityVersion": "2.0"});
    artifact["payload"]["interface"] = interface;
    decode(&artifact)
}

fn invariant(id: &str, expression: &str, classification: Option<&str>) -> Value {
    let mut invariant = json!({
        "id": id,
        "expression": expression,
        "message": format!("{id} must hold")
    });
    if let Some(classification) = classification {
        invariant["classification"] = json!(classification);
    }
    invariant
}

fn inherited_parent_invariants(classification: &str) -> Vec<norn_ir::ArtifactEnvelope> {
    vec![
        object_type_artifact(
            "commerce.entity.base",
            json!({
                "name": "commerce.Base",
                "invariants": [invariant("parent-rule", "self.id != ''", Some(classification))]
            }),
        ),
        object_type_artifact(
            "commerce.entity.child",
            json!({"name": "commerce.Child", "extends": "commerce.Base"}),
        ),
    ]
}

fn inherited_interface_invariants(classification: &str) -> Vec<norn_ir::ArtifactEnvelope> {
    vec![
        interface_artifact(
            "commerce.entity.named",
            json!({
                "name": "commerce.Named",
                "invariants": [invariant("interface-rule", "self.id != ''", Some(classification))]
            }),
        ),
        object_type_artifact(
            "commerce.entity.base",
            json!({
                "name": "commerce.Base",
                "implements": ["commerce.Named"]
            }),
        ),
        object_type_artifact(
            "commerce.entity.child",
            json!({"name": "commerce.Child", "extends": "commerce.Base"}),
        ),
    ]
}

fn kinds(diff: &DefinitionDiff) -> Vec<&str> {
    diff.narrowing
        .iter()
        .map(|item| item.kind.as_str())
        .collect()
}

#[test]
fn identifies_removed_stored_members_and_lifecycle_state() {
    let previous: Value = serde_json::from_str(SALES_ORDER).expect("fixture JSON");
    let mut candidate = previous.clone();
    let payload = candidate["payload"]["objectType"].as_object_mut().unwrap();
    payload["properties"]
        .as_array_mut()
        .unwrap()
        .retain(|property| property["id"] != "order_date");
    payload["links"]
        .as_array_mut()
        .unwrap()
        .retain(|link| link["id"] != "counterparty");

    let lifecycle = &mut candidate["payload"]["objectType"]["lifecycles"][0];
    lifecycle["terminal"] = json!([]);
    lifecycle["transitions"]
        .as_array_mut()
        .unwrap()
        .retain(|transition| transition["id"] != "cancel");
    candidate["payload"]["objectType"]["properties"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|property| property["id"] == "status")
        .unwrap()["type"]["values"]
        .as_array_mut()
        .unwrap()
        .retain(|state| state["value"] != "cancelled");

    let before = decode(&previous);
    let after = decode(&candidate);
    let diff = diff_definition_sets(&[before], &[after]);

    assert!(kinds(&diff).contains(&"property_removed"));
    assert!(kinds(&diff).contains(&"link_removed"));
    assert!(kinds(&diff).contains(&"lifecycle_state_removed"));
    assert!(kinds(&diff).contains(&"lifecycle_transition_removed"));
    assert!(diff.narrowing.iter().any(|item| {
        item.kind == "lifecycle_state_removed"
            && item.object_type.as_deref() == Some("commerce.SalesOrder")
            && item.property.as_deref() == Some("status")
            && item.ids == vec!["cancelled".to_owned()]
    }));
}

fn series_identity(pattern: &str, component: &str) -> Value {
    json!({
        "name": "primary",
        "properties": [component],
        "namingSeries": {
            "pattern": pattern,
            "timezone": "UTC",
            "resetPolicy": "year",
            "gapPolicy": "gapless_within_commit"
        }
    })
}

#[test]
fn adding_changing_or_removing_a_series_key_fails_closed() {
    let numbered = |identity: Value| {
        object_type_artifact(
            "commerce.entity.numbered",
            json!({
                "name": "commerce.Numbered",
                "properties": [
                    ir::primitive_property("number", "text"),
                    ir::primitive_property("alternate", "text")
                ],
                "identity": [identity]
            }),
        )
    };
    let baseline = numbered(ir::object_type("primary", json!(["number"])));
    let first = numbered(series_identity("PO-{YYYY}-{#####}", "number"));
    let changed = numbered(series_identity("PO/{YYYY}/{#####}", "number"));
    let component_changed = numbered(series_identity("PO-{YYYY}-{#####}", "alternate"));

    for (name, previous, candidate) in [
        ("added", &baseline, &first),
        ("pattern changed", &first, &changed),
        ("component changed", &first, &component_changed),
        ("removed", &first, &baseline),
    ] {
        let diff = diff_definition_sets(
            std::slice::from_ref(previous),
            std::slice::from_ref(candidate),
        );
        assert!(
            diff.narrowing.iter().any(|item| {
                item.kind == "naming_series_contract_changed"
                    && (name != "added"
                        || (item.object_type.as_deref() == Some("commerce.Numbered")
                            && item.property.as_deref() == Some("number")
                            && item.ids == ["primary"]))
            }),
            "{name}: {diff:?}"
        );
    }
}

#[test]
fn inherited_invariant_class_changes_are_directional_for_parent_and_interface() {
    for (before_class, after_class, is_narrowing) in [
        ("quality", "integrity", true),
        ("integrity", "quality", false),
    ] {
        let parent_diff = diff_definition_sets(
            &inherited_parent_invariants(before_class),
            &inherited_parent_invariants(after_class),
        );
        assert_eq!(
            parent_diff.narrowing.iter().any(|item| {
                item.kind == "integrity_invariant_narrowed"
                    && item.object_type.as_deref() == Some("commerce.Child")
                    && item.ids == vec!["parent-rule".to_owned()]
            }),
            is_narrowing,
            "parent invariant class transition {before_class} -> {after_class}"
        );

        let interface_diff = diff_definition_sets(
            &inherited_interface_invariants(before_class),
            &inherited_interface_invariants(after_class),
        );
        assert_eq!(
            interface_diff.narrowing.iter().any(|item| {
                item.kind == "integrity_invariant_narrowed"
                    && item.object_type.as_deref() == Some("commerce.Child")
                    && item.ids == vec!["interface-rule".to_owned()]
            }),
            is_narrowing,
            "interface invariant class transition {before_class} -> {after_class}"
        );
    }
}
