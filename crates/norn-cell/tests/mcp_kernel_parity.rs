use crate::hegel_support::{TestCase, cases, draw};
use std::collections::BTreeSet;

use norn_ir::v2::core::CoreProgram;
use norn_ir::{ActionInputDerivation, ActionRoot, Decimal, JsonObject, JsonValue, RuntimeValue};
use norn_kernel::{ActionRefusal, actor_derived_fields, prepare_action_input_for_call};
use norn_projections::mcp::{action_tool, action_tool_with_server_filled};
use serde_json::{Value, json};

#[allow(clippy::unwrap_used, reason = "valid CoreProgram JSON builder")]
fn core_prog(lets: &Value, result: u32) -> CoreProgram {
    serde_json::from_value(json!({"params": [], "body": {"lets": lets, "result": result}})).unwrap()
}

fn schema_keys(schema: &JsonObject) -> (BTreeSet<String>, BTreeSet<String>) {
    let props = schema
        .get("properties")
        .and_then(JsonValue::as_object)
        .map_or_default(|m| m.keys().cloned().collect());
    let req = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .map_or_default(|a| {
            a.iter()
                .filter_map(JsonValue::as_string)
                .map(str::to_owned)
                .collect()
        });
    (props, req)
}

#[hegel::test(cases(8))]
fn mcp_projection_and_kernel_input_preparation_agree(tc: TestCase) {
    let tx = json!({"kind":"text","maxBytes":256});
    let actor_prog = core_prog(
        &json!([
            {"id":0,"ty":{"kind":"record","members":{"subjectId":tx}},"op":{"kind":"read","path":{"alias":"self","property":"actor"}}},
            {"id":1,"ty":tx,"op":{"kind":"field","record":0,"field":"subjectId"}}
        ]),
        1,
    );
    let trim_prog = core_prog(
        &json!([
            {"id":0,"ty":tx,"op":{"kind":"read","path":{"alias":"input","property":"note"}}},
            {"id":1,"ty":tx,"op":{"kind":"un","fun":"trim","arg":0}}
        ]),
        1,
    );
    let const_prog = core_prog(
        &json!([{"id":0,"ty":tx,"op":{"kind":"const","value":{"kind":"text","value":"fixed"}}}]),
        0,
    );
    let mut action: ActionRoot = serde_json::from_value(json!({
        "actionId": "mcp.parity.submit",
        "title": "Submit",
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": true,
        "ledgered": true,
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "note": {"type": "string"},
                "created_by": {"type": "string"},
                "tag": {"type": "string"},
                "amount": {"type": "string", "x-norn-decimal": {"scale": 2}}
            },
            "required": ["note", "created_by", "tag", "amount"]
        },
        "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
        "writes": []
    }))
    .unwrap();
    action.derive = vec![
        ActionInputDerivation {
            field: "created_by".into(),
            expression: actor_prog,
            input_required: false,
        },
        ActionInputDerivation {
            field: "note".into(),
            expression: trim_prog,
            input_required: true,
        },
        ActionInputDerivation {
            field: "tag".into(),
            expression: const_prog,
            input_required: false,
        },
    ];
    let actor_fields = actor_derived_fields(&action);
    assert!(actor_fields.contains("created_by"));
    assert!(!actor_fields.contains("note"));

    let tool = action_tool(&action).unwrap();
    let server_filled =
        action_tool_with_server_filled(&action, &BTreeSet::from(["tag".to_owned()])).unwrap();
    let (props, req) = schema_keys(&tool.input_schema);
    assert!(props.contains("note") && req.contains("note"));
    assert!(!req.contains("created_by"));
    let (_, req_sf) = schema_keys(&server_filled.input_schema);
    assert!(!req_sf.contains("tag"));

    let raw_note = format!("  n-{}  ", draw(&tc, 0u16..1000));
    let raw_amt = format!("{}.25", draw(&tc, 1u16..500));
    let input: norn_ir::RuntimeObject =
        serde_json::from_value(json!({"note": raw_note, "amount": raw_amt})).unwrap();
    let prepared = prepare_action_input_for_call::<()>(
        &action,
        &input,
        "mcp.parity.submit.action",
        "1.0.0",
        "actor:alice",
    )
    .unwrap();
    assert_eq!(
        prepared.effective_input().get("created_by"),
        Some(&RuntimeValue::from("actor:alice"))
    );
    assert_eq!(
        prepared.effective_input().get("tag"),
        Some(&RuntimeValue::from("fixed"))
    );
    assert_eq!(
        prepared.effective_input().get("note"),
        Some(&RuntimeValue::from(raw_note.trim()))
    );
    assert_eq!(
        prepared.effective_input().get("amount"),
        Some(&RuntimeValue::from(raw_amt.as_str()))
    );
    let mut bad_num = input;
    bad_num.insert(
        "amount".into(),
        RuntimeValue::Number(Decimal::parse_wire("12.34").unwrap()),
    );
    assert!(matches!(
        prepare_action_input_for_call::<()>(
            &action,
            &bad_num,
            "mcp.parity.submit.action",
            "1.0.0",
            "actor:alice"
        ),
        Err(ActionRefusal::InvalidInput { .. })
    ));
}
