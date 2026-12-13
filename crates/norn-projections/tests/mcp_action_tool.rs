#![allow(clippy::expect_used, reason = "integration tests")]
#![allow(clippy::indexing_slicing, missing_docs, reason = "integration tests")]
use norn_ir::{ActionCommand, ActionEffectProgram, ActionRoot, McpToolAnnotations, WriteChange};
use norn_projections::mcp::{McpProjectionError, action_tool};
use serde_json::{Value, json};

const REORDER_JSON: &str = include_str!("../../../fixtures/ir/retail-reorder.action.json");
fn fixture_action() -> ActionRoot {
    let envelope: Value = serde_json::from_str(REORDER_JSON).expect("fixture should parse");
    serde_json::from_value(envelope["payload"].clone()).expect("payload should be an ActionRoot")
}
fn ann(action: &ActionRoot) -> McpToolAnnotations {
    let tool = action_tool(action).expect("projects");
    tool.annotations.expect("ann")
}
fn command(operation: &str) -> ActionCommand {
    let mut value =
        json!({"connector": "erpnext", "operation": operation, "doctype": "Purchase Request"});
    if operation != "create" {
        value["name"] = json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"read","path":{"alias":"input","property":"requestId"}}}],"result":0}});
    }
    serde_json::from_value(value).expect("command should decode")
}
#[test]
fn commands_drive_open_world_and_conservative_mutation_hints() {
    crate::check_property(1..=4, |count| {
        let mut create_only = fixture_action();
        create_only.ledgered = norn_ir::action::ActionLedgerEffect::NoEvent;
        create_only.writes.clear();
        create_only.commands = (0..count).map(|_| command("create")).collect();
        let read = ann(&create_only);
        assert_eq!(read.effects.read_only_hint, Some(false));
        assert_eq!(read.effects.destructive_hint, Some(false));
        assert_eq!(read.effects.idempotent_hint, Some(true));
        assert_eq!(read.open_world_hint, Some(true));
        let mut update = fixture_action();
        update.commands = (0..count).map(|_| command("update")).collect();
        let write = ann(&update);
        assert_eq!(write.effects.read_only_hint, Some(false));
        assert_eq!(write.effects.destructive_hint, Some(true));
        assert_eq!(write.open_world_hint, Some(true));
    });
}
fn effect(raw: Value) -> ActionEffectProgram {
    serde_json::from_value(raw).expect("effect decodes")
}
#[test]
fn non_object_input_schema_does_not_project() {
    crate::check_property(["string", "boolean", "number", "integer"], |kind| {
        let mut action = fixture_action();
        action.input_schema = serde_json::from_value(json!({"type": kind})).expect("schema");
        let err = Err(McpProjectionError::InputSchemaNotObject);
        assert_eq!(action_tool(&action), err);
    });
}
#[test]
fn destructive_hint_covers_deleted_writes_and_writes_alongside_create_only_effect() {
    let mut parent_delete = fixture_action();
    parent_delete.writes.clear();
    let raw = json!({"kind": "mutate_parent_with_rows", "objectIdField": "orderId", "objectKind": "commerce.SalesOrder", "entityArtifactId": "commerce.SalesOrder.entity", "entityArtifactVersion": "0.1.0", "parentValuesField": "parent", "rowOpsField": "rows", "parentVersionField": "version", "parentDeleteField": "deleteParent", "collections": []});
    parent_delete.effect_program = Some(effect(raw));
    assert_eq!(ann(&parent_delete).effects.destructive_hint, Some(true));
    let raw = json!({"kind": "upsert_input_object", "objectIdField": "requestId", "objectKind": "retail.PurchaseRequest", "entityArtifactId": "retail.PurchaseRequest.entity", "entityArtifactVersion": "0.1.0", "writeMode": {"kind": "create_only"}});
    let create = effect(raw);
    crate::check_property([WriteChange::Modified, WriteChange::Deleted], |change| {
        let mut act = fixture_action();
        act.writes[0].change = change;
        act.effect_program = Some(create.clone());
        assert_eq!(ann(&act).effects.destructive_hint, Some(true), "{change:?}");
    });
}
