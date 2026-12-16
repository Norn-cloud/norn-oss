#![doc = " Generic MCP boundary; catalogs are IR and execution remains backend-owned."]
use crate::refusal::Refusal;
use norn_ir::{McpTool, RuntimeObject, RuntimeValue};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use utoipa::ToSchema;
use utoipa::openapi::Type;
use utoipa::openapi::schema::{Object, ObjectBuilder, SchemaType};

#[doc = " The backend's unchanged payload and failure classification."]
pub struct CallOutput {
    #[doc = " Shared checker report, action receipt, or other existing backend output."]
    pub value: RuntimeValue,
    #[doc = " Whether the backend refused the task."]
    pub is_error: bool,
}
#[doc = " Implemented by the human operation's service, never by a permission evaluator in a client."]
pub trait Backend {
    #[doc = " Accept an authorized call for asynchronous completion on the host."]
    #[doc = " Returning true transfers responsibility for the reply to the backend."]
    fn defer(&mut self, _id: &RuntimeValue, _name: &str, _arguments: &RuntimeObject) -> bool {
        false
    }

    #[doc = " Dispatch through the same authorized implementation used by human callers."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " The backend's already-projected shared refusal. Metadata is untrusted"]
    #[doc = " request context (for example retry identity), never a disclosure grant."]
    fn call(
        &mut self,
        name: &str,
        arguments: RuntimeObject,
        metadata: RuntimeObject,
    ) -> Result<CallOutput, Refusal>;
}
#[doc = " MCP revisions this boundary speaks, newest first. `initialize` answers"]
#[doc = " with the client's revision when it is listed here, else the newest."]
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];

#[doc = " One connection over a fixed, authorized catalog snapshot."]
pub struct Session {
    tools: Vec<McpTool>,
    digest: String,
    initialized: bool,
    capabilities: RuntimeObject,
    instructions: Option<String>,
}
#[derive(Deserialize)]
struct Request {
    jsonrpc: String,
    #[doc = " Absent for notifications (`None`); present `\"id\": null` decodes as `Some(RuntimeValue::Null)`"]
    #[doc = " so `Session::handle` rejects it with `-32600` instead of silently treating it as a notification."]
    #[serde(default, deserialize_with = "deserialize_present_id")]
    id: Option<RuntimeValue>,
    method: String,
    #[serde(default = "empty_parameters")]
    params: RuntimeValue,
}
fn deserialize_present_id<'de, D>(deserializer: D) -> Result<Option<RuntimeValue>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    RuntimeValue::deserialize(deserializer).map(Some)
}
fn empty_parameters() -> RuntimeValue {
    RuntimeValue::Object(RuntimeObject::new())
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Parameters {
    name: Option<String>,
    #[serde(default)]
    arguments: RuntimeObject,
    #[serde(default, rename = "_meta")]
    metadata: RuntimeObject,
    #[serde(flatten)]
    page: CatalogPage,
    protocol_version: Option<String>,
}

#[derive(Default, Deserialize)]
struct CatalogPage {
    cursor: Option<String>,
    limit: Option<usize>,
}
#[derive(Serialize)]
struct TextContent {
    r#type: &'static str,
    text: String,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolOutput {
    content: Vec<TextContent>,
    structured_content: RuntimeValue,
    is_error: bool,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Page<'a> {
    tools: &'a [McpTool],
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
    catalog_digest: &'a str,
}
const MAX_SCHEMA_DEPTH: usize = 64;

fn compact_schema_object(schema: &mut norn_ir::JsonObject, depth: usize) {
    if depth >= MAX_SCHEMA_DEPTH {
        return;
    }
    schema.remove("$schema");
    for key in ["description", "title"] {
        if schema
            .get(key)
            .and_then(norn_ir::JsonValue::as_string)
            .is_some_and(|text| text.trim().is_empty())
        {
            schema.remove(key);
        }
    }
    if schema
        .get("required")
        .and_then(norn_ir::JsonValue::as_array)
        .is_some_and(<[_]>::is_empty)
    {
        schema.remove("required");
    }
    if matches!(
        schema.get("additionalProperties"),
        Some(norn_ir::JsonValue::Bool(true))
    ) {
        schema.remove("additionalProperties");
    }
    for value in schema.values_mut() {
        compact_schema_value(value, depth.saturating_add(1));
    }
}

fn compact_schema_value(value: &mut norn_ir::JsonValue, depth: usize) {
    if depth >= MAX_SCHEMA_DEPTH {
        return;
    }
    match value {
        norn_ir::JsonValue::Object(child) => compact_schema_object(child, depth),
        norn_ir::JsonValue::Array(items) => {
            for item in items {
                compact_schema_value(item, depth.saturating_add(1));
            }
        }
        norn_ir::JsonValue::Null
        | norn_ir::JsonValue::Bool(_)
        | norn_ir::JsonValue::Number(_)
        | norn_ir::JsonValue::String(_) => {}
    }
}

fn compact_tool(tool: &mut McpTool) {
    tool.display.title = tool
        .display
        .title
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned);
    if let Some(description) = tool.display.description.as_deref() {
        let trimmed = description.trim();
        if trimmed.len() != description.len() {
            tool.display.description = Some(trimmed.to_owned());
        }
    }
    if let Some(annotations) = tool.annotations.as_mut()
        && tool.display.title.is_some()
        && annotations.title == tool.display.title
    {
        annotations.title = None;
    }
    compact_schema_object(&mut tool.input_schema, 0);
    if let Some(output_schema) = tool.output_schema.as_mut() {
        compact_schema_object(output_schema, 0);
    }
}

fn tool_content_text(value: &RuntimeValue, is_error: bool) -> Result<String, Refusal> {
    if let RuntimeValue::Object(obj) = value {
        if is_error
            && let (Some(code), Some(explanation)) = (
                obj.get("code").and_then(RuntimeValue::as_str),
                obj.get("explanation").and_then(RuntimeValue::as_str),
            )
        {
            const PLAIN_REFUSAL_KEYS: [&str; 8] = [
                "category",
                "code",
                "diagnostics",
                "explanation",
                "format",
                "message",
                "reason",
                "retryable",
            ];
            let has_extra = obj
                .keys()
                .any(|key| !PLAIN_REFUSAL_KEYS.contains(&key.as_str()));
            let has_reason = obj
                .get("reason")
                .is_some_and(|val| !matches!(val, RuntimeValue::Null));
            let has_diags = obj
                .get("diagnostics")
                .is_some_and(|val| !matches!(val, RuntimeValue::Array(items) if items.is_empty()));
            if !has_extra && !has_reason && !has_diags {
                return Ok(format!("{code}: {explanation}"));
            }
        }
        if let Some(RuntimeValue::String(text)) = obj.get("text")
            && obj.keys().all(|key| matches!(key.as_str(), "ok" | "text"))
        {
            return Ok(text.clone());
        }
    }
    document(value)
}

fn encode(value: &impl Serialize) -> Result<RuntimeValue, Refusal> {
    norn_ir::runtime::encode(value).map_err(Refusal::host)
}
fn document(value: &RuntimeValue) -> Result<String, Refusal> {
    String::from_utf8(value.canonical_json().map_err(Refusal::host)?).map_err(Refusal::host)
}
fn response(id: RuntimeValue, field: &str, payload: RuntimeValue) -> Result<String, Refusal> {
    document(&RuntimeValue::Object(RuntimeObject::from([
        ("jsonrpc".into(), RuntimeValue::String("2.0".into())),
        ("id".into(), id),
        (field.into(), payload),
    ])))
}
fn protocol_error(id: RuntimeValue, code: i32, refusal: Refusal) -> Result<String, Refusal> {
    #[derive(Serialize)]
    struct Error {
        code: i32,
        message: String,
        data: Refusal,
    }
    response(
        id,
        "error",
        encode(&Error {
            code,
            message: refusal.message.clone(),
            data: refusal,
        })?,
    )
}
impl Session {
    #[doc = " Bind generated tool IR to the server's scope, actor and definition revision."]
    #[doc = " MCP-CATALOG-1: cursor reuse requires this entire binding and catalog to agree."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Duplicate/empty names, absent descriptions, or non-object input schemas."]
    pub fn new(mut tools: Vec<McpTool>, binding: &str) -> Result<Self, Refusal> {
        if binding.trim().is_empty() {
            return Err(Refusal::invalid(
                "catalog requires an explicit authority/revision binding",
            ));
        }
        let mut names = BTreeSet::new();
        for tool in &tools {
            if tool.name.is_empty()
                || !names.insert(tool.name.clone())
                || tool
                    .display
                    .description
                    .as_ref()
                    .is_none_or(|d| d.trim().is_empty())
                || tool
                    .input_schema
                    .get("type")
                    .and_then(norn_ir::JsonValue::as_string)
                    != Some("object")
            {
                return Err(Refusal::invalid(
                    "tool catalog requires unique names, descriptions and object schemas",
                ));
            }
        }
        for tool in &mut tools {
            compact_tool(tool);
        }
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        let bytes = encode(&(binding, &tools))?
            .canonical_json()
            .map_err(Refusal::host)?;
        let digest = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&bytes);
        Ok(Self {
            tools,
            digest,
            initialized: false,
            capabilities: RuntimeObject::new(),
            instructions: None,
        })
    }
    #[doc = " The catalog's tools, in name order."]
    #[must_use]
    pub fn tools(&self) -> &[McpTool] {
        &self.tools
    }
    #[doc = " MCP-CATALOG-1's digest of the binding and the catalog."]
    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }
    #[doc = " A stateless Streamable HTTP request: each POST is answered on its own"]
    #[doc = " over the catalog the server rebuilt for it, so no handshake state is"]
    #[doc = " carried between requests. The transport checks `MCP-Protocol-Version`."]
    #[must_use]
    pub fn stateless(mut self) -> Self {
        self.initialized = true;
        self
    }
    #[doc = " Capabilities the server declares beside `tools` (for example"]
    #[doc = " `resources`, or an `extensions` map); `tools` itself stays the catalog's."]
    #[must_use]
    pub fn with_capabilities(mut self, capabilities: RuntimeObject) -> Self {
        self.capabilities = capabilities;
        self.capabilities.remove("tools");
        self
    }
    #[doc = " Plain-language guidance `initialize` returns for the model."]
    #[must_use]
    pub fn with_instructions(mut self, instructions: impl Into<String>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }
    #[doc = " Handle one bounded JSON-RPC message without converting exact arguments through floats."]
    #[doc = " Notifications never execute a tool. No transport-side authorization is inferred."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Serialization failure; protocol and backend refusals otherwise stay on the wire."]
    pub fn handle(
        &mut self,
        source: &str,
        backend: &mut impl Backend,
    ) -> Result<Option<String>, Refusal> {
        let request = RuntimeValue::from_json_text(source)
            .map_err(Refusal::host)
            .and_then(|v| norn_ir::runtime::decode::<Request>(&v).map_err(Refusal::host));
        let Ok(request) = request else {
            return protocol_error(
                RuntimeValue::Null,
                -32600,
                Refusal::invalid("send one JSON-RPC 2.0 object"),
            )
            .map(Some);
        };
        let Some(id) = request.id else {
            return Ok(None);
        };
        if request.jsonrpc != "2.0"
            || !matches!(id, RuntimeValue::String(_) | RuntimeValue::Number(_))
        {
            return protocol_error(
                RuntimeValue::Null,
                -32600,
                Refusal::invalid("JSON-RPC 2.0 requires a string or number request id"),
            )
            .map(Some);
        }
        let params = match norn_ir::runtime::decode::<Parameters>(&request.params) {
            Ok(params) => params,
            Err(_parameter_error) => {
                return protocol_error(
                    id,
                    -32602,
                    Refusal::invalid("params are malformed; use the advertised object schema"),
                )
                .map(Some);
            }
        };
        if request.method == "ping" {
            return response(id, "result", empty_parameters()).map(Some);
        }
        if request.method == "initialize" {
            return self
                .initialize(id, params.protocol_version.as_deref())
                .map(Some);
        }
        if !self.initialized {
            return protocol_error(
                id,
                -32000,
                Refusal::invalid("initialize this connection before discovering or calling tools"),
            )
            .map(Some);
        }
        self.dispatch(id, &request.method, params, backend)
    }
    fn dispatch(
        &self,
        id: RuntimeValue,
        method: &str,
        params: Parameters,
        backend: &mut impl Backend,
    ) -> Result<Option<String>, Refusal> {
        if method == "tools/list" {
            return match self.catalog(params.page.cursor.as_deref(), params.page.limit) {
                Ok(page) => response(id, "result", page).map(Some),
                Err(error) => protocol_error(id, -32602, error).map(Some),
            };
        }
        if method != "tools/call" {
            return protocol_error(id, -32601, Refusal::invalid("use tools/list or tools/call"))
                .map(Some);
        }
        let name = params.name.as_deref().unwrap_or_default();
        if !self.tools.iter().any(|tool| tool.name == name) {
            return protocol_error(
                id,
                -32602,
                Refusal::invalid("unknown tool; discover this connection's tools/list catalog"),
            )
            .map(Some);
        }
        if backend.defer(&id, name, &params.arguments) {
            return Ok(None);
        }
        let mut result = match backend.call(name, params.arguments, params.metadata) {
            Ok(output) => output,
            Err(refusal) => CallOutput {
                value: encode(&refusal)?,
                is_error: true,
            },
        };
        if !matches!(&result.value, RuntimeValue::Object(_)) {
            result = CallOutput {
                value: encode(&Refusal::host("backend output must be an object"))?,
                is_error: true,
            };
        }
        let text = tool_content_text(&result.value, result.is_error)?;
        response(
            id,
            "result",
            encode(&ToolOutput {
                content: vec![TextContent {
                    r#type: "text",
                    text,
                }],
                structured_content: result.value,
                is_error: result.is_error,
            })?,
        )
        .map(Some)
    }
    fn initialize(&mut self, id: RuntimeValue, protocol: Option<&str>) -> Result<String, Refusal> {
        let Some(requested) = protocol.filter(|version| !version.trim().is_empty()) else {
            return protocol_error(
                id,
                -32602,
                Refusal::invalid("provide an MCP protocolVersion"),
            );
        };
        self.initialized = true;
        let version = PROTOCOL_VERSIONS
            .iter()
            .find(|supported| **supported == requested)
            .unwrap_or(&PROTOCOL_VERSIONS[0]);
        let mut capabilities = self.capabilities.clone();
        capabilities.insert(
            "tools".into(),
            RuntimeValue::Object(RuntimeObject::from([(
                "listChanged".into(),
                RuntimeValue::Bool(false),
            )])),
        );
        let mut result = RuntimeObject::from([
            (
                "protocolVersion".into(),
                RuntimeValue::String((*version).into()),
            ),
            ("capabilities".into(), RuntimeValue::Object(capabilities)),
            (
                "serverInfo".into(),
                RuntimeValue::Object(RuntimeObject::from([
                    ("name".into(), RuntimeValue::String("norn".into())),
                    (
                        "version".into(),
                        RuntimeValue::String(env!("CARGO_PKG_VERSION").into()),
                    ),
                ])),
            ),
        ]);
        if let Some(instructions) = &self.instructions {
            result.insert(
                "instructions".into(),
                RuntimeValue::String(instructions.clone()),
            );
        }
        response(id, "result", RuntimeValue::Object(result))
    }
    #[doc = " Read the same bounded catalog snapshot used by MCP discovery."]
    #[doc = " MCP-CATALOG-1: human services and MCP share tool IR, digests and cursors."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Invalid page bounds, malformed cursors, or a changed authority/revision binding."]
    pub fn catalog(
        &self,
        cursor: Option<&str>,
        limit: Option<usize>,
    ) -> Result<RuntimeValue, Refusal> {
        let limit = limit.unwrap_or(32);
        if !(1..=100).contains(&limit) {
            return Err(Refusal::invalid("limit must be between 1 and 100"));
        }
        let offset = match cursor {
            None => 0,
            Some(cursor) => {
                let (digest, index) = cursor
                    .split_once(':')
                    .ok_or_else(|| Refusal::invalid("invalid cursor; restart tools/list"))?;
                let offset = index.parse::<usize>().map_err(|_parse_error| {
                    Refusal::invalid("invalid cursor; restart tools/list")
                })?;
                if digest != self.digest || offset == 0 || offset >= self.tools.len() {
                    return Err(Refusal::invalid(
                        "catalog or authority changed; restart tools/list",
                    ));
                }
                offset
            }
        };
        let end = offset.saturating_add(limit).min(self.tools.len());
        encode(&Page {
            tools: self.tools.get(offset..end).unwrap_or_default(),
            next_cursor: (end < self.tools.len()).then(|| format!("{}:{end}", self.digest)),
            catalog_digest: &self.digest,
        })
    }
}

#[doc = " `POST /v1/mcp`: one JSON-RPC 2.0 message of the Model Context Protocol,"]
#[doc = " over its stateless Streamable HTTP transport. The tool catalog is not"]
#[doc = " listed here: `tools/list` returns it, projected from what the cell declares."]
#[derive(Debug, ToSchema)]
pub struct McpMessage {
    #[doc = " Always `2.0`."]
    pub jsonrpc: String,
    #[doc = " A string or number; absent for a notification, which is answered 202."]
    #[schema(schema_with = request_id_schema, required = false)]
    pub id: Option<RuntimeValue>,
    #[doc = " `initialize`, `ping`, `tools/list`, `tools/call` or a notification."]
    pub method: String,
    #[doc = " The method's parameters; `tools/call` takes `name`, `arguments` and `_meta`."]
    #[schema(schema_with = params_schema, required = false)]
    pub params: Option<RuntimeValue>,
}

fn request_id_schema() -> Object {
    ObjectBuilder::new()
        .schema_type(SchemaType::Array(vec![Type::String, Type::Number]))
        .description(Some("A string or number; absent for a notification."))
        .build()
}

fn params_schema() -> Object {
    crate::objects::free_form(
        "The method's parameters; `tools/call` takes `name`, `arguments` and `_meta`.",
        false,
    )
}

fn result_schema() -> Object {
    crate::objects::free_form(
        "The method's result. A tool's refusal is a result with `isError: true` whose \
         `structuredContent` is the route's own refusal.",
        false,
    )
}

#[doc = " The JSON-RPC 2.0 reply to one [`McpMessage`] that carried an id."]
#[derive(Debug, ToSchema)]
pub struct McpReply {
    #[doc = " Always `2.0`."]
    pub jsonrpc: String,
    #[doc = " The request's id."]
    #[schema(schema_with = request_id_schema)]
    pub id: RuntimeValue,
    #[doc = " The method's result. A tool's refusal is a result with `isError: true`"]
    #[doc = " whose `structuredContent` is the route's own refusal."]
    #[schema(schema_with = result_schema, required = false)]
    pub result: Option<RuntimeValue>,
    #[doc = " A protocol error: malformed message, unknown method or tool."]
    #[schema(required = false)]
    pub error: Option<McpError>,
}

#[doc = " A JSON-RPC protocol error, carrying the shared refusal as its data."]
#[derive(Debug, ToSchema)]
pub struct McpError {
    #[doc = " The JSON-RPC error code."]
    pub code: i32,
    #[doc = " The refusal's message."]
    pub message: String,
    #[doc = " The refusal."]
    pub data: Refusal,
}

#[doc = " `POST /v1/mcp`: one Model Context Protocol message (JSON-RPC 2.0) over"]
#[doc = " stateless Streamable HTTP; `tools/list` is the caller's tool catalog."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Serialization failure; protocol and backend refusals stay on the wire."]
#[utoipa::path(post, path = "/v1/mcp", params(crate::scope::ScopeQuery), request_body = McpMessage, responses((status = 200, description = "The JSON-RPC reply. `tools/list` is the catalog of the caller's tools; a tool call answers with the route's own document or refusal.", body = McpReply), (status = 202, description = "A notification was accepted; there is no body."), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 405, description = "The request was refused: the route takes POST.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn post_message(
    session: &mut Session,
    message: &str,
    backend: &mut impl Backend,
) -> Result<Option<String>, Refusal> {
    session.handle(message, backend)
}

#[doc = " Concise MCP session guidance advertising structured agent self-reporting."]
pub const ISSUE_MCP_INSTRUCTIONS: &str = "Use report_issue with a prior receiptId to flag silent tool breakage or dead-end refusals without free text.";

#[doc = " Structured runtime guidance entries for Agent Self-Reporting refusal codes."]
pub const ISSUE_RUNTIME_GUIDANCE: &[(&str, &str, &str)] = &[
    (
        crate::issue_routes::codes::RECEIPT_UNKNOWN,
        "The supplied receiptId does not match a persisted receipt bound to your scope and principal.",
        "Pass the exact opaque receipt handle returned by a prior call you executed in this workspace.",
    ),
    (
        crate::issue_routes::codes::RATE_LIMITED,
        "You exceeded the per-principal issue reporting rate limit for the current window.",
        "Do not retry in a tight loop; wait for the window to elapse before reporting another distinct issue.",
    ),
    (
        crate::issue_routes::codes::ISSUE_NOT_FOUND,
        "No visible issue matches that issueId in this workspace.",
        "List visible issues with GET /v1/issues first.",
    ),
];

#[doc = " Project the Agent Self-Reporting V1 `report_issue` MCP tool schema."]
#[doc = ""]
#[doc = " Strictly structured: `additionalProperties: false`, zero free-text fields,"]
#[doc = " server-side receipt binding over `POST /v1/issues/report`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Host serialization error if the static tool schema fails to decode."]
pub fn report_issue_tool() -> Result<McpTool, Refusal> {
    use crate::issue_routes::{
        MAX_ARTIFACT_ID_BYTES, MAX_CALLER_MODEL_BYTES, MAX_RECEIPT_ID_BYTES, MAX_TOOL_BYTES,
        REPORT_ISSUE_TOOL,
    };
    serde_json::from_value(serde_json::json!({
        "name": REPORT_ISSUE_TOOL,
        "title": "Report a governed tool or policy issue",
        "description": "Flag a silent tool failure, broken output, missing access, contradictory instruction, or dead-end refusal bound to a prior Norn receipt handle. Strictly structured: no free-text body is accepted; context (session, definitions version, model hash, refusal code) is resolved server-side from receiptId.",
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "required": ["category", "receiptId"],
            "properties": {
                "category": {
                    "type": "string",
                    "enum": [
                        "tool_garbage",
                        "missing_access",
                        "contradictory_instructions",
                        "unexpected_refusal",
                        "stale_or_missing_data",
                        "latency_or_timeout",
                        "other"
                    ],
                    "description": "Structured failure category."
                },
                "receiptId": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_RECEIPT_ID_BYTES,
                    "description": "Required opaque receipt correlation handle from the prior persisted Norn call."
                },
                "tool": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_TOOL_BYTES,
                    "description": "Optional tool identifier when not already pinned by the receipt."
                },
                "artifactId": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_ARTIFACT_ID_BYTES,
                    "description": "Optional Norn artifact identifier when not already pinned by the receipt."
                },
                "callerModel": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_CALLER_MODEL_BYTES,
                    "description": "Optional caller LLM identifier (stored strictly separately from Norn's server-resolved modelHash)."
                }
            }
        },
        "annotations": {
            "readOnlyHint": false,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false
        }
    }))
    .map_err(Refusal::host)
}
