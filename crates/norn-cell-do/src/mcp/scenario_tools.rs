use norn_api::refusal::Refusal;
use norn_api::scenarios::MAX_SCENARIO_NAME_CHARS;
use norn_api::scenarios::diff::MAX_DIFF_QUESTIONS;
use norn_ir::{McpTool, RuntimeValue};
use serde_json::json;

use super::{Routed, json_text, object, scenario_segment, tool};

pub(super) fn scenario_tool() -> Result<McpTool, Refusal> {
    tool(
        json!({
            "name": "norn_scenario",
            "title": "Work with a scenario",
            "description": "Fork, list, inspect, diff, propose, or discard a scenario. Pass its id as scenarioId to record, question, optimization and action tools. Propose submits governed calls for approval.",
            "inputSchema": {"type": "object", "additionalProperties": false, "required": ["op"], "properties": {
                "op": {"type": "string", "enum": ["fork", "list", "get", "diff", "propose", "discard"]},
                "scenarioId": {"type": "string", "description": "Required for get, diff, propose, and discard."},
                "name": {"type": "string", "minLength": 1, "maxLength": MAX_SCENARIO_NAME_CHARS, "description": "Name for a new fork."},
                "against": {"type": "string", "description": "Diff against live (default) or another scenario ID."},
                "questions": {"type": "array", "maxItems": MAX_DIFF_QUESTIONS, "items": {"type": "string"}, "description": "Admitted question names to compare in a diff."}
            }},
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "openWorldHint": false},
        }),
        None,
    )
}

#[derive(serde::Deserialize)]
#[serde(
    tag = "op",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum ScenarioOperation {
    Fork {
        name: String,
    },
    List,
    Get {
        scenario_id: String,
    },
    Diff {
        scenario_id: String,
        against: Option<String>,
        #[serde(default)]
        questions: Vec<String>,
    },
    Propose {
        scenario_id: String,
    },
    Discard {
        scenario_id: String,
    },
}

impl ScenarioOperation {
    pub(super) fn route(self, mut query: Vec<(&'static str, String)>) -> Result<Routed, Refusal> {
        let (method, path, body) = match self {
            Self::Fork { name } => (
                "POST",
                "/v1/scenarios:fork".into(),
                json_text(&object(vec![("name", RuntimeValue::String(name))]))?,
            ),
            Self::List => ("GET", "/v1/scenarios".into(), String::new()),
            Self::Get { scenario_id } => (
                "GET",
                format!("/v1/scenarios/{}", scenario_segment(&scenario_id)?),
                String::new(),
            ),
            Self::Diff {
                scenario_id,
                against,
                questions,
            } => {
                query.extend(against.map(|against| ("against", against)));
                query.extend(questions.into_iter().map(|question| ("question", question)));
                (
                    "GET",
                    format!("/v1/scenarios/{}:diff", scenario_segment(&scenario_id)?),
                    String::new(),
                )
            }
            Self::Propose { scenario_id } => (
                "POST",
                format!("/v1/scenarios/{}:propose", scenario_segment(&scenario_id)?),
                String::new(),
            ),
            Self::Discard { scenario_id } => (
                "POST",
                format!("/v1/scenarios/{}:discard", scenario_segment(&scenario_id)?),
                String::new(),
            ),
        };
        Ok(Routed {
            method,
            path,
            query,
            body,
        })
    }
}

/// Whether an MCP request can need the host's asynchronous scenario exchange.
/// The loopback still validates the request and applies the caller's authority.
#[must_use]
pub fn needs_scenario_exchange(body: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Message {
        method: String,
        params: Params,
    }
    #[derive(serde::Deserialize)]
    struct Params {
        name: String,
        arguments: Arguments,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Arguments {
        op: Option<String>,
        scenario_id: Option<String>,
    }
    let Ok(Message { method, params }) = serde_json::from_str(body) else {
        return false;
    };
    method == "tools/call"
        && match params.name.as_str() {
            "norn_scenario" => matches!(
                params.arguments.op.as_deref(),
                Some("fork" | "diff" | "discard")
            ),
            "norn_call_action" | "norn_query_objects" | "norn_get_object" | "norn_answer"
            | "norn_evaluate" | "norn_optimize" => params.arguments.scenario_id.is_some(),
            _ => false,
        }
}
