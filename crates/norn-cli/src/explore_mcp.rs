use std::path::Path;

use norn_api::explore::{ExploreManager, ExportMode, WorldId};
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
    let actor = json!({ "$ref": "#/$defs/actor" });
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
            {
                "title": "fork",
                "type": "object",
                "additionalProperties": false,
                "required": ["op", "world", "steps"],
                "properties": {
                    "op": { "const": "fork" },
                    "world": { "type": "string", "description": "Isolated fork world identifier." },
                    "atCommit": non_neg,
                    "steps": { "type": "array", "minItems": 1, "items": { "type": "object" } }
                }
            },
            pack_step_schema("plan", false, &actor),
            pack_step_schema("apply", true, &actor)
        ]
    })
}

pub(crate) fn predicate_schema() -> Value {
    json!({
        "type":"object","description":"Total Boolean Core program over direct self snapshot reads.",
        "required":["params","body"], "additionalProperties":false,
        "properties":{"params":{"type":"array","maxItems":0},"tables":{"type":"array"},"body":{"type":"object","required":["lets","result"]}}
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
                "required": ["kind", "program"],
                "properties": {
                    "kind": { "const": "check_invariant" },
                    "program": predicate_schema(),
                    "objectType": { "type": "string", "description": "Optional qualified object type filter." }
                }
            },
            {
                "title": "sod_loophole",
                "type": "object",
                "additionalProperties": false,
                "required": ["kind", "creatorActionId", "approverActionId"],
                "properties": {
                    "kind": { "const": "sod_loophole" },
                    "creatorActionId": { "type": "string", "description": "Action creating or submitting the object." },
                    "approverActionId": { "type": "string", "description": "Action approving the object that must reject self-approval." }
                }
            },
            {
                "title": "serial_race",
                "type": "object",
                "additionalProperties": false,
                "required": ["kind", "actionA", "actionB"],
                "properties": {
                    "kind": { "const": "serial_race" },
                    "actionA": { "type": "string", "description": "First competing action ID." },
                    "actionB": { "type": "string", "description": "Second competing action ID." },
                    "objectType": { "type": "string", "description": "Optional object type filter for divergence check." }
                }
            },
            {
                "title": "sla_dead_end",
                "type": "object",
                "additionalProperties": false,
                "required": ["kind", "objectType"],
                "properties": {
                    "kind": { "const": "sla_dead_end" },
                    "objectType": { "type": "string", "description": "Object type checked for stuck non-terminal lifecycle states." },
                    "deadlineMs": { "type": "integer", "minimum": 1, "description": "Optional SLA deadline override in milliseconds." }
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
            "basePacks":{"type":"array","items":{"type":"string"},"description":"Base pack paths or \"std\"/\"foundation\"."},
            "org":{"type":"string"},"env":{"type":"string"},"clockMs":identity,
            "principals":{"type":"array","items":actor_schema()}
        }), &[][..], false, None),
        ("explore_step", "Execute one scenario step from an existing world.", json!({
            "sessionId":session,"worldId":identity,"step":step_schema()
        }), &["sessionId","step"][..], false, Some(json!({ "actor": actor_schema() }))),
        ("explore_inspect", "Inspect an exploration world's schema, evidence, diff, or test scenario.", json!({
            "sessionId":session,"worldId":identity,"compareWorldId":identity,
            "view":{"enum":["schema","frontier","diff","explain_allow","export_test"]},
            "mode":{"enum":["repro","regression"]}
        }), &["sessionId","view"][..], true, None),
        ("explore_search", "Probe for bounded witnesses or minimize a scenario trace.", json!({
            "sessionId":session,"worldId":identity,"mode":{"enum":["probe","search","explore","minimize"]},
            "exportMode":{"enum":["repro","regression"]},
            "seed":identity,"maxSteps":{"type":"integer","minimum":1,"maximum":200},
            "maxBranches":{"type":"integer","minimum":1,"maximum":32},
            "target":target_schema(),
            "preserve":{"enum":["same_outcome","action_allowed","refusal_code","invariant_violated","sod_loophole","sla_dead_end"]},
            "refusalCode":{"type":"string"},"actionId":{"type":"string"},
            "creatorActionId":{"type":"string"},"approverActionId":{"type":"string"},
            "deadlineMs":{"type":"integer","minimum":1},
            "program":predicate_schema(),"objectType":{"type":"string"}
        }), &["sessionId","mode"][..], false, None),
    ].into_iter().map(|(name,description,properties,required,read_only,defs)| {
        let mut input_schema = json!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
        if let (Some(defs), Some(obj)) = (defs, input_schema.as_object_mut()) {
            obj.insert("$defs".to_owned(), defs);
        }
        serde_json::from_value(json!({"name":format!("norn.{name}"),"description":description,
            "inputSchema":input_schema,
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
                let export_mode = args
                    .get("mode")
                    .and_then(RuntimeValue::as_str)
                    .map(ExportMode::parse)
                    .transpose()?
                    .unwrap_or(ExportMode::Repro);
                session.inspect_with_mode(world_id, view, compare, export_mode)?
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
