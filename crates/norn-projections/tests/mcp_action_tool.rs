#![allow(clippy::expect_used, reason = "integration tests")]
#![allow(clippy::indexing_slicing, missing_docs, reason = "integration tests")]
use norn_ir::{
    ActionCommand, ActionEffectProgram, ActionRoot, McpToolAnnotations, UpsertWriteMode,
    WriteChange,
};
use norn_projections::mcp::{McpProjectionError, action_tool};
use serde_json::{Value, json};

const REORDER_JSON: &str = include_str!("../../../fixtures/ir/retail-reorder.action.json");
fn fixture_action() -> ActionRoot {
    let envelope: Value = serde_json::from_str(REORDER_JSON).expect("fixture should parse");
    serde_json::from_value(envelope["payload"].clone()).expect("payload should be an ActionRoot")
}
fn ann(action: &ActionRoot) -> McpToolAnnotations {
    action_tool(action)
        .expect("projects")
        .annotations
        .expect("ann")
}
fn command(operation: &str) -> ActionCommand {
    let mut value =
        json!({"connector": "erpnext", "operation": operation, "doctype": "Purchase Request"});
    if operation != "create" {
        value["name"] = json!("input.requestId");
    }
    serde_json::from_value(value).expect("command should decode")
}
#[test]
fn commands_drive_open_world_and_conservative_mutation_hints() {
    let mut create_only = fixture_action();
    create_only.ledgered = norn_ir::action::ActionLedgerEffect::NoEvent;
    create_only.writes.clear();
    create_only.commands = vec![command("create")];
    let read = ann(&create_only);
    assert_eq!(read.effects.read_only_hint, Some(false));
    assert_eq!(read.effects.destructive_hint, Some(false));
    assert_eq!(read.effects.idempotent_hint, Some(true));
    assert_eq!(read.open_world_hint, Some(true));
    let mut update = fixture_action();
    update.commands = vec![command("update")];
    let write = ann(&update);
    assert_eq!(write.effects.read_only_hint, Some(false));
    assert_eq!(write.effects.destructive_hint, Some(true));
    assert_eq!(write.open_world_hint, Some(true));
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
    action.input_schema = serde_json::from_value(json!({"type": "string"})).expect("schema");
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
    assert_eq!(ann(&parent_delete).effects.destructive_hint, Some(true));
    for change in [WriteChange::Modified, WriteChange::Deleted] {
        let mut act = fixture_action();
        act.writes[0].change = change;
        act.effect_program = Some(upsert_create_only());
        assert_eq!(ann(&act).effects.destructive_hint, Some(true), "{change:?}");
    }
}
