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

fn entity(artifact_id: &str, slot: &str, member: Value) -> norn_ir::ArtifactEnvelope {
    let mut artifact: Value = serde_json::from_str(SALES_ORDER).expect("entity fixture JSON");
    artifact["artifactId"] = json!(artifact_id);
    artifact["name"] = json!(artifact_id.rsplit('.').next().unwrap_or("entity"));
    artifact["payload"] = json!({"entityVersion": "2.0"});
    artifact["payload"][slot] = member;
    decode(&artifact)
}

fn inherited(classification: &str, interface: bool) -> Vec<norn_ir::ArtifactEnvelope> {
    let rule = |id: &str| json!([{"id": id, "expression": "self.id != ''", "message": format!("{id} must hold"), "classification": classification}]);
    let (mut base, mut set) = (json!({"name": "commerce.Base"}), Vec::new());
    if interface {
        let named = json!({"name": "commerce.Named", "invariants": rule("interface-rule")});
        set.push(entity("commerce.entity.named", "interface", named));
        base["implements"] = json!(["commerce.Named"]);
    } else {
        base["invariants"] = rule("parent-rule");
    }
    set.push(entity("commerce.entity.base", "objectType", base));
    let child = json!({"name": "commerce.Child", "extends": "commerce.Base"});
    set.push(entity("commerce.entity.child", "objectType", child));
    set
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
        entity(
            "commerce.entity.numbered",
            "objectType",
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
    for (before, after, narrowing) in [
        ("quality", "integrity", true),
        ("integrity", "quality", false),
    ] {
        for (interface, rule) in [(false, "parent-rule"), (true, "interface-rule")] {
            let diff =
                diff_definition_sets(&inherited(before, interface), &inherited(after, interface));
            let found = diff.narrowing.iter().any(|item| {
                item.kind == "integrity_invariant_narrowed"
                    && item.object_type.as_deref() == Some("commerce.Child")
                    && item.ids == [rule]
            });
            assert_eq!(found, narrowing, "{rule}: {before} -> {after}");
        }
    }
}
