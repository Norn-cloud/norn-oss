use std::path::Path;

use norn_api::explore::{ExploreManager, WorldId};
use norn_api::mcp::CallOutput;
use norn_api::refusal::Refusal;
use norn_ir::{McpTool, RuntimeObject, RuntimeValue};
use serde_json::json;

pub(crate) fn tools() -> Result<Vec<McpTool>, String> {
    let identity = json!({"type":"integer","minimum":0});
    let session = json!({"type":"integer","minimum":1});
    [
        ("explore_open", "Open an isolated in-memory exploration session over admitted packs.", json!({
            "source":{"type":"string"},"artifacts":{"type":"string"},
            "basePacks":{"type":"array","items":{"type":"string"}},
            "org":{"type":"string"},"env":{"type":"string"},"clockMs":identity,
            "principals":{"type":"array","items":{"type":"object"}}
        }), &[][..], false),
        ("explore_step", "Execute one scenario step from an existing world.", json!({
            "sessionId":session,"worldId":identity,"step":{"type":"object"}
        }), &["sessionId","step"][..], false),
        ("explore_inspect", "Inspect an exploration world's schema, evidence, diff, or test scenario.", json!({
            "sessionId":session,"worldId":identity,"compareWorldId":identity,
            "view":{"enum":["schema","frontier","diff","explain_allow","export_test"]}
        }), &["sessionId","view"][..], true),
        ("explore_search", "Probe for bounded witnesses or minimize a scenario trace.", json!({
            "sessionId":session,"worldId":identity,"mode":{"enum":["probe","search","explore","minimize"]},
            "seed":identity,"maxSteps":{"type":"integer","minimum":1,"maximum":200},
            "maxBranches":{"type":"integer","minimum":1,"maximum":32},
            "target":{"type":"object"},"preserve":{"enum":["same_outcome","action_allowed","refusal_code","invariant_violated"]},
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
