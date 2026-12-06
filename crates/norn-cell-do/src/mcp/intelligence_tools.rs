//! Compact, fork-aware hosted MCP tools for Ring-0 intelligence compilers
//! (`norn_analyze`), data science / lifecycle / lineage (`norn_science`),
//! and entity resolution (`norn_resolve_entities`).

use norn_api::refusal::Refusal;
use norn_ir::McpTool;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Routed, scenario_segment, segment, tool};

pub(super) fn analyze_tool() -> Result<McpTool, Refusal> {
    tool(
        json!({
            "name": "norn_analyze",
            "title": "Run deterministic intelligence compiler",
            "description": "Execute a Ring-0 ontology intelligence compiler (optimize, hierarchical, survival, reconcile, stochastic, digital_twin, ocel, anomaly, blast_radius, causal, compliance, variance) and return a SHA-256 committed receipt. Pass scenarioId to run inside a scenario fork.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["compiler", "input"],
                "properties": {
                    "compiler": {
                        "type": "string",
                        "enum": [
                            "optimize",
                            "hierarchical",
                            "survival",
                            "reconcile",
                            "stochastic",
                            "digital_twin",
                            "ocel",
                            "anomaly",
                            "blast_radius",
                            "causal",
                            "compliance",
                            "variance"
                        ]
                    },
                    "input": {
                        "type": "object",
                        "description": "Compiler-specific typed input object."
                    },
                    "snapshot": {
                        "type": "object",
                        "description": "Optional explicit snapshot provenance ({ sequence, definitionSha256 })."
                    },
                    "scenarioId": {
                        "type": "string",
                        "description": "Optional scenario fork ID to evaluate within."
                    }
                }
            },
            "annotations": {"readOnlyHint": true, "destructiveHint": false, "openWorldHint": false},
        }),
        None,
    )
}

pub(super) fn science_tool() -> Result<McpTool, Refusal> {
    tool(
        json!({
            "name": "norn_science",
            "title": "Run Ring-0 data science, lifecycle, or lineage operation",
            "description": "Execute a deterministic Ring-0 data science, lifecycle diagram, or causal lineage projection (forecast, survival, conformal, drift, audit, lifecycle, lineage). Pass scenarioId to run inside a scenario fork.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["op", "input"],
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": ["forecast", "survival", "conformal", "drift", "audit", "lifecycle", "lineage"]
                    },
                    "input": {
                        "type": "object",
                        "description": "Operation-specific typed input object."
                    },
                    "scenarioId": {
                        "type": "string",
                        "description": "Optional scenario fork ID to evaluate within."
                    }
                }
            },
            "annotations": {"readOnlyHint": true, "destructiveHint": false, "openWorldHint": false},
        }),
        None,
    )
}

pub(super) fn resolve_entities_tool() -> Result<McpTool, Refusal> {
    tool(
        json!({
            "name": "norn_resolve_entities",
            "title": "Resolve and cluster entities",
            "description": "Run Ring-0 blocking, Fellegi-Sunter EM scoring, Union-Find proposal clustering, and optional VP-Tree vector ANN search. Pass scenarioId to run inside a scenario fork.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "records": {
                        "type": "array",
                        "items": {"type": "object"},
                        "description": "Source records ({ id, fields })."
                    },
                    "blockingRules": {
                        "type": "array",
                        "items": {"type": "object"},
                        "description": "Optional blocking rules ({ field, strategy, prefixChars })."
                    },
                    "comparisonRules": {
                        "type": "array",
                        "items": {"type": "object"},
                        "description": "Field comparison rules ({ field, comparator, threshold })."
                    },
                    "config": {
                        "type": "object",
                        "description": "Optional Fellegi-Sunter EM config ({ minProbability, maxIterations, convergenceTol })."
                    },
                    "vectorSearch": {
                        "type": "object",
                        "description": "Optional VP-Tree vector ANN query ({ entries, query, k, metric, quantization, maxVisits })."
                    },
                    "scenarioId": {
                        "type": "string",
                        "description": "Optional scenario fork ID to evaluate within."
                    }
                }
            },
            "annotations": {"readOnlyHint": true, "destructiveHint": false, "openWorldHint": false},
        }),
        None,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct AnalyzeArgs {
    compiler: String,
    input: Value,
    #[serde(default)]
    snapshot: Option<Value>,
    #[serde(default)]
    scenario_id: Option<String>,
}

impl AnalyzeArgs {
    pub(super) fn route(self, query: Vec<(&'static str, String)>) -> Result<Routed, Refusal> {
        if self.compiler.trim().is_empty() {
            return Err(Refusal::invalid("compiler must not be empty"));
        }
        let mut payload = serde_json::Map::new();
        payload.insert("input".to_owned(), self.input);
        if let Some(snapshot) = self.snapshot {
            payload.insert("snapshot".to_owned(), snapshot);
        }
        let body = serde_json::to_string(&Value::Object(payload)).map_err(Refusal::host)?;
        let compiler = segment(&self.compiler);
        let path = match self.scenario_id {
            Some(scenario_id) => format!(
                "/v1/scenarios/{}/intelligence/{compiler}",
                scenario_segment(&scenario_id)?
            ),
            None => format!("/v1/intelligence/{compiler}"),
        };
        Ok(Routed {
            method: "POST",
            path,
            query,
            body,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ScienceArgs {
    op: String,
    input: Value,
    #[serde(default)]
    scenario_id: Option<String>,
}

impl ScienceArgs {
    pub(super) fn route(self, query: Vec<(&'static str, String)>) -> Result<Routed, Refusal> {
        if self.op.trim().is_empty() {
            return Err(Refusal::invalid("op must not be empty"));
        }
        let body = serde_json::to_string(&json!({ "input": self.input })).map_err(Refusal::host)?;
        let op = segment(&self.op);
        let path = match self.scenario_id {
            Some(scenario_id) => format!(
                "/v1/scenarios/{}/science/{op}",
                scenario_segment(&scenario_id)?
            ),
            None => format!("/v1/science/{op}"),
        };
        Ok(Routed {
            method: "POST",
            path,
            query,
            body,
        })
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ResolveExtras {
    #[serde(default)]
    config: Option<Value>,
    #[serde(default)]
    vector_search: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ResolveEntitiesArgs {
    #[serde(default)]
    records: Vec<Value>,
    #[serde(default)]
    blocking_rules: Vec<Value>,
    #[serde(default)]
    comparison_rules: Vec<Value>,
    #[serde(flatten)]
    extras: ResolveExtras,
    #[serde(default)]
    scenario_id: Option<String>,
}

impl ResolveEntitiesArgs {
    pub(super) fn route(self, query: Vec<(&'static str, String)>) -> Result<Routed, Refusal> {
        let mut payload = serde_json::Map::new();
        payload.insert("records".to_owned(), Value::Array(self.records));
        payload.insert(
            "blockingRules".to_owned(),
            Value::Array(self.blocking_rules),
        );
        payload.insert(
            "comparisonRules".to_owned(),
            Value::Array(self.comparison_rules),
        );
        if let Some(config) = self.extras.config {
            payload.insert("config".to_owned(), config);
        }
        if let Some(vector_search) = self.extras.vector_search {
            payload.insert("vectorSearch".to_owned(), vector_search);
        }
        let body = serde_json::to_string(&Value::Object(payload)).map_err(Refusal::host)?;
        let path = match self.scenario_id {
            Some(scenario_id) => format!(
                "/v1/scenarios/{}/entities:resolve",
                scenario_segment(&scenario_id)?
            ),
            None => "/v1/entities:resolve".to_owned(),
        };
        Ok(Routed {
            method: "POST",
            path,
            query,
            body,
        })
    }
}
