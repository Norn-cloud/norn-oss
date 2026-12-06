//! Compact hosted MCP tools for dataset Iceberg/lake federation
//! (`norn_dataset`) and RFC 6962 receipt transparency proofs
//! (`norn_audit_proof`).

use norn_api::refusal::Refusal;
use norn_ir::McpTool;
use serde_json::{Value, json};

use super::{Routed, segment, tool};

pub(super) fn dataset_tool() -> Result<McpTool, Refusal> {
    tool(
        json!({
            "name": "norn_dataset",
            "title": "Dataset lake & Iceberg federation",
            "description": "Export a committed dataset as Apache Iceberg v2 metadata with DCAT interop context, or validate/import an external Iceberg v2 snapshot.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["op", "objectType"],
                "properties": {
                    "op": {"type": "string", "enum": ["iceberg_export", "iceberg_import"]},
                    "objectType": {"type": "string", "description": "Admitted object type name."},
                    "location": {"type": "string", "description": "Optional table location URI for iceberg_export."},
                    "metadata": {"type": "object", "description": "Required for iceberg_import: Iceberg v2 metadata.json object."},
                    "dataFiles": {"type": "array", "items": {"type": "object"}, "description": "Required for iceberg_import: Parquet or Vortex data file entries."},
                    "pinnedSnapshotId": {"type": "integer", "description": "Optional Iceberg snapshot ID to pin during import."},
                    "requestKey": {"type": "string", "description": "Optional idempotency key when commit is true."},
                    "commit": {"type": "boolean", "description": "When true, commit the validated single-file Iceberg manifest."}
                }
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false},
        }),
        None,
    )
}

pub(super) fn audit_proof_tool() -> Result<McpTool, Refusal> {
    tool(
        json!({
            "name": "norn_audit_proof",
            "title": "RFC 6962 receipt transparency proofs",
            "description": "Read the cell's RFC 6962 Merkle transparency checkpoint, receipt inclusion proof, or append-only consistency proof.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["op"],
                "properties": {
                    "op": {"type": "string", "enum": ["checkpoint", "inclusion", "consistency"]},
                    "index": {"type": "integer", "minimum": 0, "description": "Required for inclusion: zero-based receipt index."},
                    "oldSize": {"type": "integer", "minimum": 1, "description": "Required for consistency: previously retained nonempty tree size."}
                }
            },
            "annotations": {"readOnlyHint": true, "destructiveHint": false, "openWorldHint": false},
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
pub(super) enum DatasetOperation {
    IcebergExport {
        object_type: String,
        location: Option<String>,
    },
    IcebergImport {
        object_type: String,
        metadata: Value,
        data_files: Vec<Value>,
        pinned_snapshot_id: Option<i64>,
        request_key: Option<String>,
        #[serde(default)]
        commit: bool,
    },
}

impl DatasetOperation {
    pub(super) fn route(self, mut query: Vec<(&'static str, String)>) -> Result<Routed, Refusal> {
        match self {
            Self::IcebergExport {
                object_type,
                location,
            } => {
                if object_type.trim().is_empty() {
                    return Err(Refusal::invalid("objectType must not be empty"));
                }
                if let Some(location) = location {
                    query.push(("location", location));
                }
                Ok(Routed {
                    method: "GET",
                    path: format!("/v1/datasets/{}:iceberg", segment(&object_type)),
                    query,
                    body: String::new(),
                })
            }
            Self::IcebergImport {
                object_type,
                metadata,
                data_files,
                pinned_snapshot_id,
                request_key,
                commit,
            } => {
                let mut payload = serde_json::Map::new();
                payload.insert("objectType".to_owned(), Value::String(object_type));
                payload.insert("metadata".to_owned(), metadata);
                payload.insert("dataFiles".to_owned(), Value::Array(data_files));
                if let Some(id) = pinned_snapshot_id {
                    payload.insert("pinnedSnapshotId".to_owned(), json!(id));
                }
                if let Some(key) = request_key {
                    payload.insert("requestKey".to_owned(), Value::String(key));
                }
                payload.insert("commit".to_owned(), Value::Bool(commit));
                let body = serde_json::to_string(&Value::Object(payload)).map_err(Refusal::host)?;
                Ok(Routed {
                    method: "POST",
                    path: "/v1/datasets:import-iceberg".to_owned(),
                    query,
                    body,
                })
            }
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(
    tag = "op",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum AuditProofOperation {
    Checkpoint,
    Inclusion { index: u64 },
    Consistency { old_size: u64 },
}

impl AuditProofOperation {
    pub(super) fn route(self, mut query: Vec<(&'static str, String)>) -> Routed {
        let path = match self {
            Self::Checkpoint => "/v1/transparency/checkpoint",
            Self::Inclusion { index } => {
                query.push(("index", index.to_string()));
                "/v1/transparency/inclusion"
            }
            Self::Consistency { old_size } => {
                query.push(("oldSize", old_size.to_string()));
                "/v1/transparency/consistency"
            }
        };
        Routed {
            method: "GET",
            path: path.to_owned(),
            query,
            body: String::new(),
        }
    }
}
