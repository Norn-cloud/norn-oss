use std::path::Path;

use norn_api::explore::{ExploreManager, WorldId};
use norn_api::mcp::CallOutput;
use norn_api::refusal::Refusal;
use norn_ir::{McpTool, RuntimeObject, RuntimeValue};
use serde_json::{Value, json};

fn actor_schema() -> Value {
    json!({
        "type": "object",
        "description": "Authenticated scenario actor.",
        "additionalProperties": false,
        "required": ["userId", "roles"],
        "properties": {
            "userId": { "type": "string", "description": "Non-empty actor subject identifier." },
            "roles": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Explicit roles conferred on the actor."
            },
            "represents": {
                "type": "object",
                "description": "Optional ontology object identity represented by this actor.",
                "additionalProperties": false,
                "required": ["objectType", "key"],
                "properties": {
                    "objectType": { "type": "string" },
                    "key": { "type": "string" }
                }
            }
        }
    })
}

fn pack_step_schema(op: &str, extra_version: bool, actor: &Value) -> Value {
    let mut properties = json!({
        "op": { "const": op },
        "source": { "type": "string", "description": "Authoring .ts file or directory." },
        "artifacts": { "type": "string", "description": "Compiled artifact JSON file or directory." },
        "actor": actor,
        "org": { "type": "string" },
        "env": { "type": "string" }
    });
    if extra_version && let Some(fields) = properties.as_object_mut() {
        fields.insert(
            "expectedVersion".to_owned(),
            json!({ "type": "integer", "minimum": 0 }),
        );
    }
    json!({
        "title": op,
        "type": "object",
        "additionalProperties": false,
        "required": ["op"],
        "oneOf": [{ "required": ["source"] }, { "required": ["artifacts"] }],
        "properties": properties
    })
}

fn step_schema() -> Value {
    let actor = actor_schema();
    let non_neg = json!({ "type": "integer", "minimum": 0 });
    let raw_debug = json!({
        "type": "boolean",
        "description": "Include raw committed state alongside actor-scoped output."
    });
    json!({
        "type": "object",
        "description": "Scenario step to execute against the selected exploration world.",
        "oneOf": [
            {
                "title": "action",
                "type": "object",
                "additionalProperties": false,
                "required": ["op", "actionId", "idempotencyKey", "input"],
                "properties": {
                    "op": { "const": "action" },
                    "actionId": { "type": "string", "description": "Qualified action ID to invoke." },
                    "idempotencyKey": { "type": "string", "description": "Caller idempotency key." },
                    "input": { "description": "Action input JSON value." },
                    "actor": actor, "org": { "type": "string" }, "env": { "type": "string" },
                    "version": non_neg
                }
            },
            {
                "title": "get_object",
                "type": "object",
                "additionalProperties": false,
                "required": ["op", "type", "id"],
                "properties": {
                    "op": { "enum": ["get_object", "get"] },
                    "type": { "type": "string", "description": "Qualified object type name." },
                    "id": { "type": "string", "description": "Object primary key." },
                    "actor": actor, "org": { "type": "string" }, "env": { "type": "string" },
                    "rawDebug": raw_debug
                }
            },
            {
                "title": "list_objects",
                "type": "object",
                "additionalProperties": false,
                "required": ["op", "type"],
                "properties": {
                    "op": { "enum": ["list_objects", "list"] },
                    "type": { "type": "string", "description": "Qualified object type name." },
                    "actor": actor, "org": { "type": "string" }, "env": { "type": "string" },
                    "limit": { "type": ["integer", "string"] },
                    "sort": { "type": "string" },
                    "filter": { "type": ["string", "object"] },
                    "rawDebug": raw_debug
                }
            },
            {
                "title": "advance_clock",
                "type": "object",
                "additionalProperties": false,
                "required": ["op", "ms"],
                "properties": {
                    "op": { "const": "advance_clock" },
                    "ms": { "type": "integer", "minimum": 0, "description": "Milliseconds to advance the deterministic clock." }
                }
            },
            pack_step_schema("plan", false, &actor),
            pack_step_schema("apply", true, &actor)
        ]
    })
}

fn target_schema() -> Value {
    json!({
        "type": "object",
        "description": "Bounded exploration search objective.",
        "oneOf": [
            {
                "title": "maximize_coverage",
                "type": "object",
                "additionalProperties": false,
                "required": ["kind"],
                "properties": { "kind": { "const": "maximize_coverage" } }
            },
            {
                "title": "reach_state",
                "type": "object",
                "additionalProperties": false,
                "required": ["kind", "objectType", "state"],
                "properties": {
                    "kind": { "const": "reach_state" },
                    "objectType": { "type": "string", "description": "Qualified object type name." },
                    "state": { "type": "string", "description": "Target lifecycle state." }
                }
            },
            {
                "title": "trigger_action",
                "type": "object",
                "additionalProperties": false,
                "required": ["kind", "actionId"],
                "properties": {
                    "kind": { "const": "trigger_action" },
                    "actionId": { "type": "string", "description": "Qualified action ID to trigger." },
                    "role": { "type": "string", "description": "Optional actor role required for the witness." }
                }
            },
            {
                "title": "check_invariant",
                "type": "object",
                "additionalProperties": false,
                "required": ["kind", "expr"],
                "properties": {
                    "kind": { "const": "check_invariant" },
                    "expr": { "type": "string", "description": "Candidate invariant expression evaluated against committed rows." },
                    "objectType": { "type": "string", "description": "Optional qualified object type filter." }
                }
            }
        ]
    })
}

pub(crate) fn tools() -> Result<Vec<McpTool>, String> {
    let identity = json!({"type":"integer","minimum":0});
    let session = json!({"type":"integer","minimum":1});
    [
        ("explore_open", "Open an isolated in-memory exploration session over admitted packs.", json!({
            "source":{"type":"string"},"artifacts":{"type":"string"},
            "basePacks":{"type":"array","items":{"type":"string"}},
            "org":{"type":"string"},"env":{"type":"string"},"clockMs":identity,
            "principals":{"type":"array","items":actor_schema()}
        }), &[][..], false),
        ("explore_step", "Execute one scenario step from an existing world.", json!({
            "sessionId":session,"worldId":identity,"step":step_schema()
        }), &["sessionId","step"][..], false),
        ("explore_inspect", "Inspect an exploration world's schema, evidence, diff, or test scenario.", json!({
            "sessionId":session,"worldId":identity,"compareWorldId":identity,
            "view":{"enum":["schema","frontier","diff","explain_allow","export_test"]}
        }), &["sessionId","view"][..], true),
        ("explore_search", "Probe for bounded witnesses or minimize a scenario trace.", json!({
            "sessionId":session,"worldId":identity,"mode":{"enum":["probe","search","explore","minimize"]},
            "seed":identity,"maxSteps":{"type":"integer","minimum":1,"maximum":200},
            "maxBranches":{"type":"integer","minimum":1,"maximum":32},
            "target":target_schema(),"preserve":{"enum":["same_outcome","action_allowed","refusal_code","invariant_violated"]},
            "refusalCode":{"type":"string"},"actionId":{"type":"string"},
            "expr":{"type":"string"},"objectType":{"type":"string"}
        }), &["sessionId","mode"][..], false),
    ].into_iter().map(|(name,description,properties,required,read_only)| {
        serde_json::from_value(json!({"name":format!("norn.{name}"),"description":description,
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
            "annotations":{"readOnlyHint":read_only,"destructiveHint":false,"openWorldHint":false}}))
            .map_err(|error| error.to_string())
    }).collect()
}

fn integer(arguments: &RuntimeValue, key: &str) -> Result<Option<u64>, Refusal> {
    arguments
        .get(key)
        .map(norn_ir::runtime::decode)
        .transpose()
        .map_err(Refusal::invalid)
}

pub(crate) fn call(
    manager: &mut ExploreManager,
    name: &str,
    arguments: RuntimeObject,
    root: &Path,
) -> Result<CallOutput, Refusal> {
    let args = RuntimeValue::Object(arguments);
    let result = if name == "norn.explore_open" {
        let decoded = serde_json::to_value(&args).map_err(Refusal::host)?;
        let session = crate::local::explore::open(root, &decoded)?;
        let id = manager.open(session)?;
        norn_ir::runtime::encode(&manager.session(id)?.root_info(id)?).map_err(Refusal::host)?
    } else {
        let id = integer(&args, "sessionId")?
            .ok_or_else(|| Refusal::invalid("sessionId is required"))?;
        let world_id = integer(&args, "worldId")?.map(WorldId);
        let session = manager.session(id)?;
        match name {
            "norn.explore_step" => {
                let step = args
                    .get("step")
                    .cloned()
                    .ok_or_else(|| Refusal::invalid("step is required"))?;
                session.step(world_id, step)?
            }
            "norn.explore_inspect" => {
                let view = args
                    .get("view")
                    .and_then(RuntimeValue::as_str)
                    .ok_or_else(|| Refusal::invalid("view is required"))?;
                let compare = integer(&args, "compareWorldId")?.map(WorldId);
                session.inspect(world_id, view, compare)?
            }
            "norn.explore_search" => {
                let request = serde_json::to_value(&args).map_err(Refusal::host)?;
                session.search(world_id, &request)?
            }
            _ => return Err(Refusal::invalid("unknown explore tool")),
        }
    };
    Ok(CallOutput {
        value: result,
        is_error: false,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn explore_step_and_search_schemas_describe_variants() {
        let catalog = super::tools().unwrap();
        let joined = |name: &str, ptr: &str| {
            let tool = catalog.iter().find(|t| t.name == name).unwrap();
            let val = serde_json::to_value(&tool.input_schema).unwrap();
            let list = val.pointer(ptr).unwrap().as_array().unwrap();
            let names: Vec<_> = list.iter().filter_map(|v| v["title"].as_str()).collect();
            names.join(",")
        };
        let step_ops = joined("norn.explore_step", "/properties/step/oneOf");
        let target_kinds = joined("norn.explore_search", "/properties/target/oneOf");
        assert_eq!(
            step_ops,
            "action,get_object,list_objects,advance_clock,plan,apply"
        );
        assert_eq!(
            target_kinds,
            "maximize_coverage,reach_state,trigger_action,check_invariant"
        );
    }
}
