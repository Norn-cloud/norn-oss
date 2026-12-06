#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

use norn_ir::{
    ActionCommand, ActionEffectProgram, ActionRoot, McpToolAnnotations, UpsertWriteMode,
    WriteChange,
};
use norn_projections::mcp::{McpProjectionError, action_tool};
use serde_json::{Value, json};

const REORDER_JSON: &str = include_str!("../../../fixtures/ir/retail-reorder.action.json");
fn action_from_fixture(source: &str) -> ActionRoot {
    let envelope: Value = serde_json::from_str(source).expect("fixture should parse");
    serde_json::from_value(envelope["payload"].clone()).expect("payload should be an ActionRoot")
}

fn fixture_action() -> ActionRoot {
    action_from_fixture(REORDER_JSON)
}

fn ann(action: &ActionRoot) -> McpToolAnnotations {
    action_tool(action)
        .expect("projects")
        .annotations
        .expect("ann")
}

fn set_schema(action: &mut ActionRoot, value: Value) {
    action.input_schema = serde_json::from_value(value).expect("schema decodes");
}

fn command(operation: &str) -> ActionCommand {
    let mut value =
        json!({"connector": "erpnext", "operation": operation, "doctype": "Purchase Request"});
    if operation != "create" {
        value["name"] = json!("input.requestId");
    }
    serde_json::from_value(value).expect("command should decode")
}

/// The destructive predicate from `origin/main` before outbound-command risks were projected.
fn legacy_destructive(action: &ActionRoot) -> bool {
    let read_only = !action.ledgered && action.effect_program.is_none() && action.writes.is_empty();
    let additive = action.effect_program.as_ref().map_or_else(
        || {
            !action.writes.is_empty()
                && action
                    .writes
                    .iter()
                    .all(|w| w.change == WriteChange::Created)
        },
        |p| !p.changes().contains(&WriteChange::Modified),
    );
    !read_only && !additive
}

#[test]
fn commands_drive_open_world_and_conservative_mutation_hints() {
    let mut create_only = fixture_action();
    create_only.ledgered = false;
    create_only.writes.clear();
    create_only.commands = vec![command("create")];
    let a = ann(&create_only);
    assert_eq!(
        (
            a.read_only_hint,
            a.destructive_hint,
            a.idempotent_hint,
            a.open_world_hint
        ),
        (Some(false), Some(false), Some(true), Some(true))
    );
    let mut update = fixture_action();
    update.commands = vec![command("update")];
    let b = ann(&update);
    assert_eq!(
        (b.read_only_hint, b.destructive_hint, b.open_world_hint),
        (Some(false), Some(true), Some(true))
    );
}

fn upsert_create_only() -> ActionEffectProgram {
    ActionEffectProgram::UpsertInputObject {
        object_id_field: "requestId".into(),
        object_kind: "retail.PurchaseRequest".into(),
        entity_artifact_id: "retail.PurchaseRequest.entity".into(),
        entity_artifact_version: "0.1.0".into(),
        write_mode: UpsertWriteMode::CreateOnly,
    }
}

#[test]
fn non_object_input_schema_does_not_project() {
    let mut action = fixture_action();
    set_schema(&mut action, json!({ "type": "string" }));
    assert_eq!(
        action_tool(&action),
        Err(McpProjectionError::InputSchemaNotObject)
    );
}

#[test]
fn destructive_hint_covers_deleted_writes_and_writes_alongside_create_only_effect() {
    let mut parent_delete = fixture_action();
    parent_delete.writes.clear();
    parent_delete.effect_program = Some(ActionEffectProgram::MutateParentWithRows {
        object_id_field: "orderId".into(),
        object_kind: "commerce.SalesOrder".into(),
        entity_artifact_id: "commerce.SalesOrder.entity".into(),
        entity_artifact_version: "0.1.0".into(),
        parent_values_field: "parent".into(),
        row_ops_field: "rows".into(),
        parent_version_field: "version".into(),
        parent_delete_field: Some("deleteParent".into()),
        collections: Vec::new(),
    });
    assert_eq!(ann(&parent_delete).destructive_hint, Some(true));
    for change in [WriteChange::Modified, WriteChange::Deleted] {
        let mut act = fixture_action();
        act.writes[0].change = change;
        act.effect_program = Some(upsert_create_only());
        assert_eq!(ann(&act).destructive_hint, Some(true), "{change:?}");
    }
}
