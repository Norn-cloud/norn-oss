#![allow(clippy::expect_used, reason = "integration tests")]
#![allow(clippy::indexing_slicing, missing_docs, reason = "integration tests")]
use norn_ir::{ActionCommand, ActionEffectProgram, ActionRoot, WriteChange};
use norn_projections::mcp::{McpProjectionError, action_tool};
use norn_testkit::hegel::{Hegel, Settings, generators as gs};
use serde_json::{Value, json};

const REORDER_JSON: &str = include_str!("../../../fixtures/ir/retail-reorder.action.json");
fn fixture_action() -> ActionRoot {
    let envelope: Value = serde_json::from_str(REORDER_JSON).expect("fixture should parse");
    serde_json::from_value(envelope["payload"].clone()).expect("payload should be an ActionRoot")
}
fn command(operation: &str) -> ActionCommand {
    let mut value =
        json!({"connector": "erpnext", "operation": operation, "doctype": "Purchase Request"});
    if operation != "create" {
        value["name"] = json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"read","path":{"alias":"input","property":"requestId"}}}],"result":0}});
    }
    serde_json::from_value(value).expect("command should decode")
}
fn program(kind: usize) -> Option<ActionEffectProgram> {
    let mutate = json!({"kind": "mutate_parent_with_rows", "objectIdField": "orderId", "objectKind": "commerce.SalesOrder", "entityArtifactId": "commerce.SalesOrder.entity", "entityArtifactVersion": "0.1.0", "parentValuesField": "parent", "rowOpsField": "rows", "parentVersionField": "version", "collections": []});
    let mut deleting = mutate.clone();
    deleting["parentDeleteField"] = json!("deleteParent");
    let create = json!({"kind": "upsert_input_object", "objectIdField": "requestId", "objectKind": "retail.PurchaseRequest", "entityArtifactId": "retail.PurchaseRequest.entity", "entityArtifactVersion": "0.1.0", "writeMode": {"kind": "create_only"}});
    let raw = [None, Some(create), Some(mutate), Some(deleting)][kind].clone();
    raw.map(|raw| serde_json::from_value(raw).expect("effect decodes"))
}
#[test]
fn destructive_hint_covers_deleted_writes_and_writes_alongside_create_only_effect() {
    use WriteChange::{Created, Deleted, Modified};
    Hegel::new(|tc| {
        let index = |max: usize| tc.draw(gs::integers::<usize>().max_value(max));
        let (mut action, effect) = (fixture_action(), index(3));
        let kind = ["object", "string", "boolean", "number", "integer", "array"][index(5)];
        let (ledgered, idempotent) = (tc.draw(gs::booleans()), tc.draw(gs::booleans()));
        let all = [Created, Modified, Deleted];
        let written: Vec<_> = (0..index(3)).map(|_| all[index(2)]).collect();
        let updates: Vec<bool> = (0..index(3)).map(|_| tc.draw(gs::booleans())).collect();
        action.writes = vec![action.writes[0].clone(); written.len()];
        let pairs = action.writes.iter_mut().zip(&written);
        pairs.for_each(|(write, change)| write.change = *change);
        let operation = |update: &bool| command(["create", "update"][usize::from(*update)]);
        action.commands = updates.iter().map(operation).collect();
        (action.ledgered, action.idempotent) = (ledgered.into(), idempotent);
        action.effect_program = program(effect);
        if kind != "object" {
            action.input_schema = serde_json::from_value(json!({"type": kind})).expect("schema");
            return assert_eq!(
                action_tool(&action),
                Err(McpProjectionError::InputSchemaNotObject)
            );
        }
        let read_only = !ledgered && effect == 0 && written.is_empty();
        let external = !updates.is_empty();
        let created = written.iter().all(|change| *change == Created);
        let additive = created && (effect == 1 || (effect == 0 && !written.is_empty()));
        let destructive =
            (!read_only && !additive) || written.contains(&Deleted) || updates.contains(&true);
        let hints = action_tool(&action)
            .expect("tool")
            .annotations
            .expect("hints");
        assert_eq!(hints.effects.read_only_hint, Some(read_only && !external));
        assert_eq!(hints.effects.destructive_hint, Some(destructive));
        assert_eq!(hints.effects.idempotent_hint, Some(idempotent));
        assert_eq!(hints.open_world_hint, Some(external));
    })
    .settings(Settings::new().test_cases(256))
    .run();
}
