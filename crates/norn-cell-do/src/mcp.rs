//! `POST /v1/mcp`: the cell's tools over MCP's stateless Streamable HTTP
//! transport, for the chat assistants a person already uses.
//!
//! The catalog is projected from what the cell declares, never written per
//! screen: the route-backed tools of the server's manifest (TOOL-MANIFEST-1,
//! [`norn_api::tool_catalog`], read by
//! [`norn_projections::tool_manifest`]), plus one tool per action the caller
//! may call ([`norn_api::action_catalog::callable_actions`], projected by
//! [`norn_projections::mcp::action_tool`]). Every tool call is a loopback
//! through [`crate::server::handle_all`] with the caller's own
//! `Authorization` header and scope: the same routes, principal, policy and
//! refusals a direct HTTP caller gets. `norn_explain` reads the checker's code
//! registry directly.
//!
//! The protocol itself is [`norn_api::mcp::Session`]. Each POST is answered
//! on its own over the catalog rebuilt for its caller; tools that render in a
//! chat carry the MCP Apps `ui.resourceUri` key (and its Apps SDK alias),
//! whose static templates the edge serves.

mod discovery;
mod intelligence_tools;
mod lake_audit_tools;
mod scenario_tools;

pub use scenario_tools::needs_scenario_exchange;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use http::StatusCode;
use norn_api::action_catalog::callable_actions;
use norn_api::actions::ActionQuery;
use norn_api::definition_routes::DefinitionKinds;
use norn_api::host::DevHost;
use norn_api::mcp::{Backend, CallOutput, Session};
use norn_api::question_routes::AdHocQuestions;
use norn_api::refusal::Refusal;
use norn_cell::engine::SqlEngine;
use norn_ir::{JsonObject, JsonValue, McpTool, RuntimeObject, RuntimeValue};
use norn_projections::tool_manifest::{
    Domains, Encoding, Location, Offered, RouteTool, ToolArgument, ToolManifest, ToolMethod,
    route_tool,
};
use serde_json::json;

use crate::principal::{PrincipalResolver, RequestScope};
use crate::server::{Request, Response, handle_all};
use discovery::{CatalogArgs, DiscoveryFilter, titled_metrics};
use intelligence_tools::{
    AnalyzeArgs, ResolveEntitiesArgs, ScienceArgs, analyze_tool, resolve_entities_tool,
    science_tool,
};
use lake_audit_tools::{AuditProofOperation, DatasetOperation, audit_proof_tool, dataset_tool};
use scenario_tools::{ScenarioOperation, scenario_tool};

/// The MCP endpoint's path.
pub const MCP_PATH: &str = "/v1/mcp";

/// The MCP Apps extension identifier a server declares in `initialize`.
pub const UI_EXTENSION: &str = "io.modelcontextprotocol/ui";

/// The MIME type of an MCP Apps template resource.
pub const UI_MIME_TYPE: &str = "text/html;profile=mcp-app";

/// Longest accepted tool name; both assistants refuse longer function names.
const MAX_TOOL_NAME: usize = 64;

/// Digest characters that disambiguate a colliding or overlong tool name.
const SUFFIX: usize = 10;

/// The views a widget renders, each a static `ui://` template the edge serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// An answer card with its chart and freshness.
    Answer,
    /// A lineage trace from a value to its source records.
    Lineage,
    /// A proposed dashboard or question definition and its checker verdict.
    Dashboard,
    /// An action's receipt: accepted with its effects, or refused with why.
    Receipt,
    /// A page of records of one type, as a table.
    Records,
    /// Held-back records and the findings that hold them: law, values, remedy.
    Findings,
    /// A planned definitions change: what it adds, replaces and finds.
    Plan,
    /// The caller's work queue: held-back groups, decisions, failing sources.
    Inbox,
}

impl View {
    /// The template's `ui://` URI.
    #[must_use]
    pub const fn uri(self) -> &'static str {
        match self {
            Self::Answer => "ui://norn/answer.html",
            Self::Lineage => "ui://norn/lineage.html",
            Self::Dashboard => "ui://norn/dashboard.html",
            Self::Receipt => "ui://norn/receipt.html",
            Self::Records => "ui://norn/records.html",
            Self::Findings => "ui://norn/findings.html",
            Self::Plan => "ui://norn/plan.html",
            Self::Inbox => "ui://norn/inbox.html",
        }
    }

    /// The view a tool declaration names (`x-norn-tool.view`).
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "answer" => Some(Self::Answer),
            "lineage" => Some(Self::Lineage),
            "dashboard" => Some(Self::Dashboard),
            "receipt" => Some(Self::Receipt),
            "records" => Some(Self::Records),
            "findings" => Some(Self::Findings),
            "plan" => Some(Self::Plan),
            "inbox" => Some(Self::Inbox),
            _ => None,
        }
    }

    /// Every view, in a fixed order.
    pub const ALL: [Self; 8] = [
        Self::Answer,
        Self::Lineage,
        Self::Dashboard,
        Self::Receipt,
        Self::Records,
        Self::Findings,
        Self::Plan,
        Self::Inbox,
    ];
}

/// What the model is told about this server in `initialize`.
const INSTRUCTIONS: &str = "Norn is the system of record for this workspace. \
Read it only through these tools: norn_catalog summarizes its object types, laws, actions and questions; \
norn_inbox lists what needs the caller's attention (held-back records with their fixes, decisions, failing sources); \
norn_query_objects, norn_get_object and norn_profile_type read records the caller may see; norn_list_held \
lists the records Norn holds back and norn_get_findings says why (the law, the values it compared and the \
action tools that fix it); norn_answer answers an admitted question with its freshness, and \
norn_question_catalog says what else can be asked; norn_trace_answer, norn_trace_evaluated and \
norn_trace_object trace a value to its source records; norn_explain turns any refusal or diagnostic code \
into guidance. Actions change state only through their own tools (or norn_call_action with an action id, for one installed during the conversation): each call is decided by the workspace's \
laws and policy and comes back accepted with a receipt or refused with the reason; a refusal is an answer, \
so read it, fix the input and call again rather than guessing. Decimal values travel as exact strings; \
never round them. Use norn_scenario to fork and compare work before proposing a change. norn_compose_questions runs read-only SQL over governed input rows pinned to their receipts.";

/// Serve one MCP POST. Notifications answer 202 with no body.
pub fn serve<E: SqlEngine>(
    host: &DevHost<E>,
    principals: &dyn PrincipalResolver,
    questions: Option<&dyn AdHocQuestions<E>>,
    kinds: &DefinitionKinds,
    request: &Request<'_>,
) -> Response {
    match session(host, principals, questions, kinds, request) {
        Ok(Some(body)) => Response {
            status: StatusCode::OK.as_u16(),
            body,
        },
        Ok(None) => Response {
            status: StatusCode::ACCEPTED.as_u16(),
            body: String::new(),
        },
        Err(refused) => crate::incident::respond_at(refused, request.now),
    }
}

/// Answer a caller that the tenant gate refused before touching the cell.
pub(crate) fn outside(method: &str) -> Result<String, Refusal> {
    if method != "POST" {
        return Err(method_not_allowed());
    }
    Err(norn_api::authz::read_denied())
}

fn method_not_allowed() -> Refusal {
    Refusal::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "route.method_not_allowed",
        "the route does not accept this method",
        "MCP messages are sent with POST; this server opens no event stream",
    )
}

fn session<E: SqlEngine>(
    host: &DevHost<E>,
    principals: &dyn PrincipalResolver,
    questions: Option<&dyn AdHocQuestions<E>>,
    kinds: &DefinitionKinds,
    request: &Request<'_>,
) -> Result<Option<String>, Refusal> {
    if request.method != "POST" {
        return Err(method_not_allowed());
    }
    let scope = scope_query(request.query)?;
    let catalog = {
        let _request = RequestScope::new(principals);
        let actor = principals.resolve(request.authorization, request.now);
        let admitted = host
            .scope()
            .admit(Some(&scope.org_id), Some(&scope.environment_id));
        let (Some(actor), Ok(())) = (actor.as_deref(), admitted) else {
            return Err(norn_api::authz::read_denied());
        };
        Catalog::build(host, questions, manifest()?, &scope, actor)?
    };
    let mut session = Session::new(catalog.tools, &catalog.binding)?
        .stateless()
        .with_capabilities(capabilities())
        .with_instructions(INSTRUCTIONS);
    let mut backend = Loopback {
        host,
        principals,
        questions,
        kinds,
        request,
        scope,
        manifest: manifest()?,
        actions: catalog.actions,
        remedies: catalog.remedies,
        question_names: catalog.question_names,
        version: catalog.version,
    };
    norn_api::mcp::post_message(&mut session, request.body, &mut backend)
}

/// Scope from the query string: exactly `orgId` and `environmentId`.
#[derive(Debug, Clone)]
struct ScopeQuery {
    org_id: String,
    environment_id: String,
}

impl ScopeQuery {
    fn pairs(&self) -> Vec<(&'static str, String)> {
        vec![
            ("orgId", self.org_id.clone()),
            ("environmentId", self.environment_id.clone()),
        ]
    }
}

fn scope_query(query: &str) -> Result<ScopeQuery, Refusal> {
    let mut org_id = None;
    let mut environment_id = None;
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        let slot = match key.as_ref() {
            "orgId" => &mut org_id,
            "environmentId" => &mut environment_id,
            _ => return Err(Refusal::invalid(format!("unknown query parameter {key}"))),
        };
        if slot.replace(value.into_owned()).is_some() {
            return Err(Refusal::invalid(format!("repeated query parameter {key}")));
        }
    }
    match (org_id, environment_id) {
        (Some(org_id), Some(environment_id)) => Ok(ScopeQuery {
            org_id,
            environment_id,
        }),
        _ => Err(norn_api::authz::read_denied()),
    }
}

fn capabilities() -> RuntimeObject {
    RuntimeObject::from([
        (
            "resources".into(),
            RuntimeValue::Object(RuntimeObject::from([(
                "listChanged".into(),
                RuntimeValue::Bool(false),
            )])),
        ),
        (
            "extensions".into(),
            RuntimeValue::Object(RuntimeObject::from([(
                UI_EXTENSION.into(),
                RuntimeValue::Object(RuntimeObject::from([(
                    "mimeTypes".into(),
                    RuntimeValue::Array(vec![RuntimeValue::String(UI_MIME_TYPE.into())]),
                )])),
            )])),
        ),
    ])
}

/// One caller's catalog: tools, the action each action tool calls, and the
/// binding its cursor digest covers (scope, actor, definitions version).
struct Catalog {
    tools: Vec<McpTool>,
    actions: BTreeMap<String, String>,
    /// For each object type, the action tools that write it: a finding's remedies.
    remedies: BTreeMap<String, Vec<String>>,
    question_names: Vec<String>,
    version: u64,
    binding: String,
}

impl Catalog {
    fn build<E: SqlEngine>(
        host: &DevHost<E>,
        questions: Option<&dyn AdHocQuestions<E>>,
        manifest: &ToolManifest,
        scope: &ScopeQuery,
        actor: &str,
    ) -> Result<Self, Refusal> {
        let question_names = if let Some(runtime) = questions {
            runtime.question_names()
        } else {
            Vec::new()
        };
        let writer = norn_api::definition_routes::authorize(
            host,
            &norn_api::scope::ScopeQuery {
                org_id: Some(scope.org_id.clone()),
                environment_id: Some(scope.environment_id.clone()),
            },
            Some(actor),
            norn_api::authz::Operation::WriteDefinitions,
        )
        .is_ok();
        let mut tools = route_tools(manifest, |offered| match offered {
            Offered::Always => true,
            Offered::ToDefinitionWriters => writer,
            Offered::WithQuestions => questions.is_some(),
        })?;
        tools.push(explain_tool()?);
        tools.push(scenario_tool()?);
        tools.push(dataset_tool()?);
        tools.push(audit_proof_tool()?);
        tools.push(analyze_tool()?);
        tools.push(science_tool()?);
        tools.push(resolve_entities_tool()?);
        if questions.is_some() {
            tools.push(call_action_tool()?);
        }
        let query = ActionQuery {
            org_id: Some(scope.org_id.clone()),
            environment_id: Some(scope.environment_id.clone()),
            version: None,
        };
        let callable = callable_actions(host, &query, Some(actor)).ok();
        let version = callable.as_ref().map_or(0, |callable| callable.version);
        let mut actions = BTreeMap::new();
        let mut remedies: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if questions.is_some() {
            for (_, action) in callable.map_or_default(|callable| callable.actions) {
                let actor_fields = norn_kernel::actor_derived_fields(&action);
                let Ok(mut tool) =
                    norn_projections::mcp::action_tool_with_server_filled(&action, &actor_fields)
                else {
                    continue;
                };
                let name = tool_name(&action.action_id, &actions, &tools);
                let meta = tool.meta.get_or_insert_with(JsonObject::new);
                meta.insert(
                    "norn/actionId".into(),
                    JsonValue::String(action.action_id.clone()),
                );
                with_view(meta, View::Receipt);
                tool.name.clone_from(&name);
                let description = &mut tool.display.description;
                if description
                    .as_deref()
                    .is_none_or(|text| text.trim().is_empty())
                {
                    *description = Some(format!(
                        "Call the governed action {}. The workspace's laws and policy decide it: \
                         the answer is a receipt or a refusal with its reason.",
                        action.action_id
                    ));
                }
                for write in &action.writes {
                    let tools = remedies.entry(write.entity_kind.clone()).or_default();
                    if !tools.contains(&name) {
                        tools.push(name.clone());
                    }
                }
                actions.insert(name, action.action_id);
                tools.push(tool);
            }
        }
        let binding = format!(
            "{}/{}|{actor}|defs@{version}",
            scope.org_id, scope.environment_id
        );
        Ok(Self {
            tools,
            actions,
            remedies,
            question_names,
            version,
            binding,
        })
    }
}

/// A function name both assistants accept (`[A-Za-z0-9_-]{1,64}`), unique in
/// the catalog: `act_` and the action id with every other character as `_`,
/// suffixed by a digest of the id when that collides or is too long.
fn tool_name(action_id: &str, taken: &BTreeMap<String, String>, tools: &[McpTool]) -> String {
    let plain: String = std::iter::once("act_")
        .flat_map(str::chars)
        .chain(action_id.chars())
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let used = |name: &str| taken.contains_key(name) || tools.iter().any(|tool| tool.name == name);
    if plain.len() <= MAX_TOOL_NAME && !used(&plain) {
        return plain;
    }
    let digest = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(action_id.as_bytes());
    let suffix: String = digest
        .rsplit(':')
        .next()
        .unwrap_or_default()
        .chars()
        .take(SUFFIX)
        .collect();
    let head: String = plain
        .chars()
        .take(MAX_TOOL_NAME.saturating_sub(SUFFIX.saturating_add(1)))
        .collect();
    format!("{head}_{suffix}")
}

/// Mark a tool as rendering `view`: the MCP Apps key and the Apps SDK keys.
fn with_view(meta: &mut JsonObject, view: View) {
    let uri = JsonValue::String(view.uri().into());
    meta.insert(
        "ui".into(),
        JsonValue::Object(JsonObject::from([("resourceUri".into(), uri.clone())])),
    );
    meta.insert("openai/outputTemplate".into(), uri);
}

fn tool(value: serde_json::Value, view: Option<View>) -> Result<McpTool, Refusal> {
    let mut tool: McpTool = serde_json::from_value(value).map_err(Refusal::host)?;
    if let Some(view) = view {
        with_view(tool.meta.get_or_insert_with(JsonObject::new), view);
    }
    Ok(tool)
}

fn read_only() -> serde_json::Value {
    json!({"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false})
}

/// TOOL-MANIFEST-1: the route-backed tools, read once from the routes' own
/// `OpenAPI` operations ([`norn_api::tool_catalog::tool_operations`]).
fn manifest() -> Result<&'static ToolManifest, Refusal> {
    static MANIFEST: OnceLock<Result<ToolManifest, String>> = OnceLock::new();
    MANIFEST
        .get_or_init(|| {
            let operations =
                norn_api::tool_catalog::tool_operations().map_err(|error| error.to_string())?;
            let operations: JsonValue =
                serde_json::from_value(operations).map_err(|error| error.to_string())?;
            ToolManifest::from_openapi_paths(&operations).map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(Refusal::host)
}

/// The manifest's tools this caller is offered, marked with their views.
fn route_tools(
    manifest: &ToolManifest,
    offered: impl Fn(Offered) -> bool,
) -> Result<Vec<McpTool>, Refusal> {
    let domains = Domains {
        object_types: &[],
        questions: &[],
    };
    let mut tools = Vec::new();
    for declared in manifest.tools() {
        if !offered(declared.offered) {
            continue;
        }
        let mut tool = route_tool(declared, &domains);
        if let Some(name) = &declared.view {
            let view = View::named(name).ok_or_else(|| {
                Refusal::host(format!(
                    "{} declares the unknown view {name}",
                    declared.name
                ))
            })?;
            with_view(tool.meta.get_or_insert_with(JsonObject::new), view);
        }
        tools.push(tool);
    }
    Ok(tools)
}

/// `norn_explain`: guidance for a refusal or diagnostic code, from the
/// checker's registry. It has no route; it reads nothing of the cell.
fn explain_tool() -> Result<McpTool, Refusal> {
    tool(
        json!({
            "name": "norn_explain",
            "title": "Explain a code",
            "description": "Guidance for a refusal or checker diagnostic code (for example core.laws.violated, authz.denied, defs.refused): what it means and what to do next.",
            "inputSchema": {"type": "object", "additionalProperties": false, "required": ["code"], "properties": {
                "code": {"type": "string", "description": "The code field of a refusal or diagnostic."}
            }},
            "annotations": read_only(),
        }),
        None,
    )
}

/// `norn_call_action`: any action the caller may call, by id, through
/// `/v1/actions/{actionId}` (an action installed during a conversation is
/// callable before its own tool appears).
fn call_action_tool() -> Result<McpTool, Refusal> {
    tool(
        json!({
            "name": "norn_call_action",
            "title": "Call an action by id",
            "description": "Call any governed action you may call, by its action id (norn_catalog lists them; an action installed during this conversation is callable here before its own tool appears). The input is the action's input object; fields the server fills (the actor, the clock) are not yours to send. The workspace's laws and policy decide it: the answer is a receipt or a refusal with its reason.",
            "inputSchema": {"type": "object", "additionalProperties": false, "required": ["action", "input"], "properties": {
                "action": {"type": "string", "description": "An action id, for example lab.batch.record."},
                "input": {"type": "object", "description": "The action's input; decimals as exact strings."},
                "scenarioId": {"type": "string", "description": "Run in this scenario instead of live."},
                "trace": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["traceId"],
                    "description": "Optional provenance trace context persisted on the action receipt (no raw transcript text; sessionDigest is sha256:<64 hex>).",
                    "properties": {
                        "traceId": {"type": "string", "minLength": 1, "maxLength": 256},
                        "intentRef": {"type": "string", "minLength": 1, "maxLength": 512},
                        "sessionDigest": {"type": "string", "pattern": "^sha256:[0-9a-f]{64}$"}
                    }
                }
            }},
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false},
        }),
        Some(View::Receipt),
    )
}

/// Tool calls re-enter the cell's own routes as the same caller.
struct Loopback<'a, E: SqlEngine> {
    host: &'a DevHost<E>,
    principals: &'a dyn PrincipalResolver,
    questions: Option<&'a dyn AdHocQuestions<E>>,
    kinds: &'a DefinitionKinds,
    request: &'a Request<'a>,
    scope: ScopeQuery,
    manifest: &'static ToolManifest,
    actions: BTreeMap<String, String>,
    remedies: BTreeMap<String, Vec<String>>,
    question_names: Vec<String>,
    version: u64,
}

/// One routed call: method, path, query pairs and body.
struct Routed {
    method: &'static str,
    path: String,
    query: Vec<(&'static str, String)>,
    body: String,
}

fn text(arguments: &RuntimeObject, name: &str) -> Result<Option<String>, Refusal> {
    match arguments.get(name) {
        None | Some(RuntimeValue::Null) => Ok(None),
        Some(RuntimeValue::String(value)) => Ok(Some(value.clone())),
        Some(RuntimeValue::Number(number)) => Ok(Some(number.to_string())),
        Some(RuntimeValue::Bool(_) | RuntimeValue::Array(_) | RuntimeValue::Object(_)) => {
            Err(Refusal::invalid(format!("{name} must be a string")))
        }
    }
}

fn required(arguments: &RuntimeObject, name: &str) -> Result<String, Refusal> {
    text(arguments, name)?.ok_or_else(|| Refusal::invalid(format!("{name} is required")))
}

fn typed<T: serde::de::DeserializeOwned>(arguments: RuntimeObject) -> Result<T, Refusal> {
    norn_ir::runtime::decode(&RuntimeValue::Object(arguments)).map_err(Refusal::invalid)
}

fn optional_string<'a>(
    arguments: &'a RuntimeObject,
    name: &str,
) -> Result<Option<&'a str>, Refusal> {
    match arguments.get(name) {
        None => Ok(None),
        Some(RuntimeValue::String(value)) => Ok(Some(value)),
        Some(_) => Err(Refusal::invalid(format!("{name} must be a string"))),
    }
}

fn json_text(value: &RuntimeValue) -> Result<String, Refusal> {
    String::from_utf8(value.canonical_json().map_err(Refusal::host)?).map_err(Refusal::host)
}

/// Bytes a path segment escapes: those that would end or restructure it.
/// Question names are matched undecoded, so `.` and `_` stay as they are.
const SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b'?')
    .add(b'<')
    .add(b'>')
    .add(b'`')
    .add(b'{')
    .add(b'}');

fn segment(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, SEGMENT).to_string()
}

fn scenario_segment(value: &str) -> Result<&str, Refusal> {
    if value.is_empty()
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(Refusal::invalid("scenarioId must be a scenario identifier"));
    }
    Ok(value)
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum RecordSection {
    Links,
    Findings,
    Lineage,
}

impl RecordSection {
    fn included(arguments: &RuntimeObject) -> Result<BTreeSet<Self>, Refusal> {
        let Some(value) = arguments.get("include") else {
            return Ok(BTreeSet::new());
        };
        let sections: Vec<Self> = norn_ir::runtime::decode(value)
            .map_err(|error| Refusal::invalid(format!("invalid include: {error}")))?;
        let count = sections.len();
        let unique: BTreeSet<_> = sections.into_iter().collect();
        if count != unique.len() {
            return Err(Refusal::invalid("include sections must be unique"));
        }
        Ok(unique)
    }

    const fn path_leaf(self) -> &'static str {
        match self {
            Self::Links => "links",
            Self::Findings => "findings",
            Self::Lineage => "lineage",
        }
    }
}

fn in_scenario(mut routed: Routed, scenario: &str) -> Result<Routed, Refusal> {
    let id = scenario_segment(scenario)?;
    let rest = routed
        .path
        .strip_prefix("/v1/")
        .ok_or_else(|| Refusal::host("expected a cell route"))?;
    routed.path = format!("/v1/scenarios/{id}/{rest}");
    Ok(routed)
}

fn object(fields: Vec<(&str, RuntimeValue)>) -> RuntimeValue {
    RuntimeValue::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

impl<E: SqlEngine> Loopback<'_, E> {
    fn route(
        &self,
        name: &str,
        arguments: &RuntimeObject,
        metadata: &RuntimeObject,
    ) -> Result<Routed, Refusal> {
        if let Some(tool) = self.manifest.tool(name) {
            return self.bind(tool, arguments);
        }
        if name != "norn_call_action" {
            let action = self
                .actions
                .get(name)
                .ok_or_else(|| Refusal::invalid("unknown tool"))?;
            return self.action_call(action, arguments, None, metadata, None);
        }
        if let Some(unknown) = arguments
            .keys()
            .find(|key| !matches!(key.as_str(), "action" | "input" | "trace" | "scenarioId"))
        {
            return Err(Refusal::invalid(format!(
                "norn_call_action does not accept unexpected argument `{unknown}`; allowed arguments are action, input, trace, and scenarioId"
            )));
        }
        let action = required(arguments, "action")?;
        let scenario = optional_string(arguments, "scenarioId")?;
        if scenario.is_none() && !self.actions.values().any(|callable| *callable == action) {
            let mut callable: Vec<&str> = self.actions.values().map(String::as_str).collect();
            callable.sort_unstable();
            return Err(Refusal::invalid(format!(
                "{action} is not an action you may call here; you may call: {}",
                if callable.is_empty() {
                    "none".to_owned()
                } else {
                    callable.join(", ")
                }
            )));
        }
        let Some(RuntimeValue::Object(input)) = arguments.get("input") else {
            return Err(Refusal::invalid("input must be the action's input object"));
        };
        let arg_trace = arguments.get("trace").map(parse_trace).transpose()?;
        self.action_call(&action, input, arg_trace.as_ref(), metadata, scenario)
    }
}

impl<E: SqlEngine> Loopback<'_, E> {
    /// A route-backed tool's call as its route's own request: each argument
    /// where the tool's declaration puts it, under the caller's scope.
    fn bind(&self, tool: &'static RouteTool, arguments: &RuntimeObject) -> Result<Routed, Refusal> {
        let mut query = self.scope.pairs();
        let mut segments = BTreeMap::new();
        let mut body = RuntimeObject::new();
        for argument in &tool.arguments {
            let name = argument.name.as_str();
            match argument.location {
                Location::Local => {}
                Location::Path => {
                    segments.insert(name, segment(&required(arguments, name)?));
                }
                Location::Query => {
                    if let Some(value) = query_value(argument, arguments)? {
                        query.push((name, value));
                    }
                }
                Location::Body => {
                    if let Some(value) = body_value(argument, arguments)? {
                        body.insert(argument.name.clone(), value);
                    }
                }
            }
        }
        let routed = Routed {
            method: tool.method.as_str(),
            path: fill(&tool.path, &segments)?,
            query,
            body: match tool.method {
                ToolMethod::Get => String::new(),
                ToolMethod::Post => json_text(&RuntimeValue::Object(body))?,
            },
        };
        if let Some(scenario) = optional_string(arguments, "scenarioId")? {
            if !tool.arguments.iter().any(|arg| arg.name == "scenarioId") {
                return Err(Refusal::invalid("this tool does not accept scenarioId"));
            }
            return in_scenario(routed, scenario);
        }
        Ok(routed)
    }

    /// The route of the manifest's tool `name`, called with `arguments`.
    fn routed(&self, name: &str, arguments: &RuntimeObject) -> Result<Routed, Refusal> {
        let tool = self
            .manifest
            .tool(name)
            .ok_or_else(|| Refusal::host(format!("the tool manifest has no {name}")))?;
        self.bind(tool, arguments)
    }
}

/// `template` with each `{name}` replaced by its encoded segment.
fn fill(template: &str, segments: &BTreeMap<&str, String>) -> Result<String, Refusal> {
    let mut path = String::new();
    let mut rest = template;
    while let Some((head, tail)) = rest.split_once('{') {
        let (name, after) = tail
            .split_once('}')
            .ok_or_else(|| Refusal::host(format!("{template} has an open segment")))?;
        let value = segments
            .get(name)
            .ok_or_else(|| Refusal::host(format!("{template}: {name} is unbound")))?;
        path.push_str(head);
        path.push_str(value);
        rest = after;
    }
    path.push_str(rest);
    Ok(path)
}

/// The refusal of a missing or malformed argument: the declaration's own
/// explanation, or that it must be `kind`.
fn malformed(argument: &ToolArgument, kind: &str) -> Refusal {
    Refusal::invalid(
        argument
            .refusal
            .clone()
            .unwrap_or_else(|| format!("{} must be {kind}", argument.name)),
    )
}

/// A query argument's text, `None` when absent.
fn query_value(
    argument: &ToolArgument,
    arguments: &RuntimeObject,
) -> Result<Option<String>, Refusal> {
    let name = argument.name.as_str();
    match argument.encoding {
        Encoding::Object => match arguments.get(name) {
            None | Some(RuntimeValue::Null) => Ok(None),
            Some(value @ RuntimeValue::Object(_)) => json_text(value).map(Some),
            Some(
                RuntimeValue::Bool(_)
                | RuntimeValue::Number(_)
                | RuntimeValue::String(_)
                | RuntimeValue::Array(_),
            ) => Err(malformed(argument, "an object")),
        },
        Encoding::Bucket => Ok(text(arguments, name)?.map(|bucket| bucket_key(&bucket))),
        Encoding::Text | Encoding::Value | Encoding::Array | Encoding::Number => {
            text(arguments, name)
        }
    }
}

/// A body argument that must hold one kind of value: itself, or `None` when
/// it is optional and absent.
fn shaped(
    argument: &ToolArgument,
    given: Option<&RuntimeValue>,
    fits: fn(&RuntimeValue) -> bool,
    kind: &str,
) -> Result<Option<RuntimeValue>, Refusal> {
    match given {
        None | Some(RuntimeValue::Null) if !argument.required => Ok(None),
        Some(value) if fits(value) => Ok(Some(value.clone())),
        None | Some(_) => Err(malformed(argument, kind)),
    }
}

/// A body argument's value, `None` when it is optional and absent.
fn body_value(
    argument: &ToolArgument,
    arguments: &RuntimeObject,
) -> Result<Option<RuntimeValue>, Refusal> {
    let name = argument.name.as_str();
    let given = arguments.get(name);
    match argument.encoding {
        Encoding::Value => Ok(Some(given.cloned().unwrap_or_default())),
        Encoding::Text | Encoding::Bucket => {
            let value = if argument.required {
                Some(required(arguments, name)?)
            } else {
                text(arguments, name)?
            };
            Ok(value.map(|value| {
                RuntimeValue::String(if argument.encoding == Encoding::Bucket {
                    bucket_key(&value)
                } else {
                    value
                })
            }))
        }
        Encoding::Array => shaped(
            argument,
            given,
            |value| matches!(value, RuntimeValue::Array(_)),
            "an array",
        ),
        Encoding::Number => shaped(
            argument,
            given,
            |value| matches!(value, RuntimeValue::Number(_)),
            "a number",
        ),
        Encoding::Object => shaped(
            argument,
            given,
            |value| matches!(value, RuntimeValue::Object(_)),
            "an object",
        ),
    }
}

fn parse_trace(value: &RuntimeValue) -> Result<norn_ir::TraceContext, Refusal> {
    let trace: norn_ir::TraceContext = norn_ir::runtime::decode(value)
        .map_err(|error| Refusal::invalid(format!("trace is malformed: {error}")))?;
    trace
        .validate()
        .map_err(|error| Refusal::invalid(error.to_string()))?;
    Ok(trace)
}

impl<E: SqlEngine> Loopback<'_, E> {
    /// One governed action call through `/v1/actions/{action}`, pinned to the
    /// definitions version this catalog was built from.
    fn action_call(
        &self,
        action: &str,
        input: &RuntimeObject,
        arg_trace: Option<&norn_ir::TraceContext>,
        metadata: &RuntimeObject,
        scenario: Option<&str>,
    ) -> Result<Routed, Refusal> {
        let meta_trace = metadata.get("norn/trace").map(parse_trace).transpose()?;
        let trace = match (arg_trace, meta_trace) {
            (Some(left), Some(right)) if *left != right => {
                return Err(Refusal::invalid(
                    "conflicting trace context in arguments and _meta",
                ));
            }
            (Some(trace), _) => Some(trace.clone()),
            (None, meta) => meta,
        };
        let key = if let Some(RuntimeValue::String(key)) = metadata.get("norn/idempotencyKey") {
            key.clone()
        } else {
            idempotency_key(action, input, trace.as_ref(), scenario)?
        };
        let mut scoped = self.scope.pairs();
        if scenario.is_none() {
            scoped.push(("version", self.version.to_string()));
        }
        let mut fields = vec![
            ("input", RuntimeValue::Object(input.clone())),
            ("idempotencyKey", RuntimeValue::String(key)),
        ];
        if let Some(trace) = &trace {
            fields.push(("trace", trace.to_runtime_value()));
        }
        let routed = Routed {
            method: "POST",
            path: format!("/v1/actions/{}", segment(action)),
            query: scoped,
            body: json_text(&object(fields))?,
        };
        if let Some(id) = scenario {
            return in_scenario(routed, id);
        }
        Ok(routed)
    }
}

/// Without a caller-supplied key, a call's retry identity is its content: the
/// same action with the same input (and trace, when present) is one call, and
/// a host's automatic retry returns the original receipt instead of committing twice.
fn idempotency_key(
    action: &str,
    arguments: &RuntimeObject,
    trace: Option<&norn_ir::TraceContext>,
    scenario: Option<&str>,
) -> Result<String, Refusal> {
    let mut fields = vec![
        ("action", RuntimeValue::String(action.to_owned())),
        ("input", RuntimeValue::Object(arguments.clone())),
    ];
    if let Some(trace) = trace {
        fields.push(("trace", trace.to_runtime_value()));
    }
    if let Some(id) = scenario {
        fields.push(("scenarioId", string(id)));
    }
    let content = json_text(&object(fields))?;
    let digest = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(content.as_bytes());
    Ok(format!("mcp:{digest}"))
}

/// A bucket as the answer keys it: the canonical JSON of its grouping value.
/// A plain value an agent copied from a label (`USD`) is read as that string.
fn bucket_key(bucket: &str) -> String {
    if serde_json::from_str::<serde_json::Value>(bucket).is_ok() {
        bucket.to_owned()
    } else {
        serde_json::Value::String(bucket.to_owned()).to_string()
    }
}

fn string(value: &str) -> RuntimeValue {
    RuntimeValue::String(value.to_owned())
}

fn field<'a>(value: &'a RuntimeValue, key: &str) -> Option<&'a str> {
    value.get(key).and_then(RuntimeValue::as_str)
}

/// Guidance for runtime refusal codes, which the checker's registry does not
/// carry (it holds authoring diagnostics).
const RUNTIME_GUIDANCE: &[(&str, &str, &str)] = &[
    (
        "core.laws.violated",
        "A law of the workspace refused the change: the record would break it.",
        "Read the refusal's reason (the law and the values it compared); correct the input so the law holds and call again. norn_get_findings shows the law and values for a held record.",
    ),
    (
        "authz.denied",
        "Your role may not do this here, or the request names a scope you are not in.",
        "Do not retry. Ask an owner or admin of the workspace; the policy decides who may call each action.",
    ),
    (
        "action.invalid_input",
        "The input does not match the action's declared schema.",
        "Read the path in the explanation, fix that field (decimals are exact strings like \"72.00\") and call again; do not send fields the schema does not list.",
    ),
    (
        "object.not_found",
        "No record of that type and id is readable by you.",
        "Check the type and id. A record a law holds back is not returned by norn_get_object; look for it with norn_list_held.",
    ),
    (
        "question.not_found",
        "No admitted question has that name.",
        "Pick a name from norn_question_catalog, or ask a new question with norn_evaluate.",
    ),
    (
        "request.invalid",
        "The request is malformed: a required field is missing or has the wrong type.",
        "Read the explanation for the field, supply it and call again.",
    ),
    (
        "core.projection.lineage_incomplete",
        "The trace cannot be computed for that lineageRef and bucket.",
        "Pass the lineageRef from the answer you are tracing and a bucket key that answer returned.",
    ),
    (
        "action.receipts_unconfigured",
        "The cell cannot commit governed actions now: its host has no receipt key.",
        "Retry later; the operator must configure the host.",
    ),
    (
        "defs.refused",
        "The checker refused the definitions change; nothing was written.",
        "Fix each diagnostic in the refusal (norn_explain explains each code), recompile and plan again.",
    ),
    (
        "defs.live_data_refused",
        "Stored records would break the new laws, so the change is held back.",
        "Correct those records first (each finding names the object and law), or change the law, then plan again.",
    ),
    (
        "defs.live_data_unbounded",
        "Too many stored records to check the new laws in one plan.",
        "Split the change so fewer types' laws change at once.",
    ),
    (
        "defs.not_installed",
        "The workspace has no active definitions to change.",
        "Install the workspace's first definitions from Norn Studio.",
    ),
];

/// `norn_explain`: a code's meaning and next step, from the checker's
/// diagnostic registry or the runtime refusals above.
fn explain(code: &str) -> RuntimeValue {
    if let Some(entry) = norn_checker::codes::lookup(code) {
        let mut fields = vec![
            ("code", string(entry.code)),
            ("known", RuntimeValue::Bool(true)),
            ("source", string("checker")),
            ("tier", string(entry.tier.as_str())),
            (
                "severity",
                string(norn_checker::codes::severity_str(&entry.severity)),
            ),
            ("meaning", string(entry.message)),
        ];
        if let Some(fix) = entry.fix {
            fields.push(("fix", string(fix)));
        }
        if let Some(no_fix) = entry.no_fix {
            fields.push(("noFix", string(no_fix)));
        }
        return object(fields);
    }
    if let Some((code, meaning, fix)) = RUNTIME_GUIDANCE.iter().find(|(known, ..)| *known == code) {
        return object(vec![
            ("code", string(code)),
            ("known", RuntimeValue::Bool(true)),
            ("source", string("runtime")),
            ("meaning", string(meaning)),
            ("fix", string(fix)),
        ]);
    }
    object(vec![
        ("code", string(code)),
        ("known", RuntimeValue::Bool(false)),
        (
            "fix",
            string(
                "No guidance is recorded for this code; the refusal's message and explanation say what was refused.",
            ),
        ),
    ])
}

/// Held records listed in one answer, each with its findings' summary.
const HELD_SUMMARIES: usize = 25;

impl<E: SqlEngine> Loopback<'_, E> {
    /// One loopback call through the cell's own routes, as this caller.
    fn send(&self, routed: &Routed) -> Result<(bool, RuntimeValue), Refusal> {
        let query = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(
                routed
                    .query
                    .iter()
                    .map(|(key, value)| (*key, value.as_str())),
            )
            .finish();
        let response = handle_all(
            self.host,
            self.principals,
            self.questions,
            self.kinds,
            &Request {
                method: routed.method,
                path: &routed.path,
                query: &query,
                authorization: self.request.authorization,
                now: self.request.now,
                body: &routed.body,
            },
        );
        let value = RuntimeValue::from_json_text(&response.body).map_err(Refusal::host)?;
        Ok(((200..300).contains(&response.status), value))
    }

    fn investigate(
        &self,
        arguments: &RuntimeObject,
        routed: &Routed,
    ) -> Result<CallOutput, Refusal> {
        let sections = RecordSection::included(arguments)?;
        let (mut ok, mut value) = self.send(routed)?;
        if ok && let Some(record) = value.as_object_mut() {
            for section in sections {
                let key = section.path_leaf();
                let (section_ok, document) = self.send(&Routed {
                    method: "GET",
                    path: format!("{}/{key}", routed.path),
                    query: routed.query.clone(),
                    body: String::new(),
                })?;
                ok &= section_ok;
                record.insert(key.to_owned(), document);
            }
        }
        Ok(CallOutput {
            value,
            is_error: !ok,
        })
    }

    /// The held records with a one-line summary of each one's open findings.
    fn held(
        &self,
        arguments: &RuntimeObject,
        mut listed: RuntimeValue,
    ) -> Result<RuntimeValue, Refusal> {
        let kind = required(arguments, "type")?;
        let Some(RuntimeValue::Array(items)) = listed
            .as_object_mut()
            .and_then(|root| root.get_mut("items"))
        else {
            return Ok(listed);
        };
        for item in items.iter_mut().take(HELD_SUMMARIES) {
            let Some(id) = field(item, "id").map(str::to_owned) else {
                continue;
            };
            let target = RuntimeObject::from([
                ("type".to_owned(), string(&kind)),
                ("id".to_owned(), RuntimeValue::String(id)),
            ]);
            let (ok, findings) = self.send(&self.routed("norn_get_findings", &target)?)?;
            if !ok {
                continue;
            }
            let summaries: Vec<RuntimeValue> = findings
                .get("findings")
                .and_then(RuntimeValue::as_array)
                .into_iter()
                .flatten()
                .filter(|finding| field(finding, "status") != Some("resolved"))
                .map(|finding| {
                    object(vec![
                        (
                            "law",
                            finding
                                .pointer("/ruleRef/lawId")
                                .cloned()
                                .unwrap_or_default(),
                        ),
                        (
                            "message",
                            finding.get("message").cloned().unwrap_or_default(),
                        ),
                        ("values", finding.get("values").cloned().unwrap_or_default()),
                    ])
                })
                .collect();
            if let Some(entry) = item.as_object_mut() {
                entry.insert("findings".into(), RuntimeValue::Array(summaries));
            }
        }
        if let Some(root) = listed.as_object_mut() {
            root.insert("remedies".into(), self.remedies_for(&kind));
        }
        Ok(listed)
    }

    fn remedies_for(&self, kind: &str) -> RuntimeValue {
        RuntimeValue::Array(
            self.remedies
                .get(kind)
                .into_iter()
                .flatten()
                .map(|tool| string(tool))
                .collect(),
        )
    }

    /// A record's findings with the action tools that may correct it.
    fn findings(
        &self,
        arguments: &RuntimeObject,
        mut found: RuntimeValue,
    ) -> Result<RuntimeValue, Refusal> {
        let kind = required(arguments, "type")?;
        if let Some(root) = found.as_object_mut() {
            root.insert("remedies".into(), self.remedies_for(&kind));
            root.insert(
                "next".into(),
                string("To fix it, call a remedy tool with corrected values (copy evidence ids from the finding); the laws decide again and answer with a receipt or the refusal's reason. norn_explain explains any code."),
            );
        }
        Ok(found)
    }
}

impl<E: SqlEngine> Backend for Loopback<'_, E> {
    fn call(
        &mut self,
        name: &str,
        arguments: RuntimeObject,
        metadata: RuntimeObject,
    ) -> Result<CallOutput, Refusal> {
        if name == "norn_explain" {
            return Ok(CallOutput {
                value: explain(&required(&arguments, "code")?),
                is_error: false,
            });
        }
        if name == "norn_scenario" {
            let routed = typed::<ScenarioOperation>(arguments)?.route(self.scope.pairs())?;
            let (ok, value) = self.send(&routed)?;
            return Ok(CallOutput {
                value,
                is_error: !ok,
            });
        }
        if name == "norn_dataset" {
            let routed = typed::<DatasetOperation>(arguments)?.route(self.scope.pairs())?;
            let (ok, value) = self.send(&routed)?;
            return Ok(CallOutput {
                value,
                is_error: !ok,
            });
        }
        if name == "norn_audit_proof" {
            let routed = typed::<AuditProofOperation>(arguments)?.route(self.scope.pairs());
            let (ok, value) = self.send(&routed)?;
            return Ok(CallOutput {
                value,
                is_error: !ok,
            });
        }
        if name == "norn_analyze" {
            let routed = typed::<AnalyzeArgs>(arguments)?.route(self.scope.pairs())?;
            let (ok, value) = self.send(&routed)?;
            return Ok(CallOutput {
                value,
                is_error: !ok,
            });
        }
        if name == "norn_science" {
            let routed = typed::<ScienceArgs>(arguments)?.route(self.scope.pairs())?;
            let (ok, value) = self.send(&routed)?;
            return Ok(CallOutput {
                value,
                is_error: !ok,
            });
        }
        if name == "norn_resolve_entities" {
            let routed = typed::<ResolveEntitiesArgs>(arguments)?.route(self.scope.pairs())?;
            let (ok, value) = self.send(&routed)?;
            return Ok(CallOutput {
                value,
                is_error: !ok,
            });
        }
        let routed = self.route(name, &arguments, &metadata)?;
        if name == "norn_get_object" {
            return self.investigate(&arguments, &routed);
        }
        let (ok, value) = self.send(&routed)?;
        if !ok {
            return Ok(CallOutput {
                value,
                is_error: true,
            });
        }
        let value = match name {
            "norn_catalog" => {
                let filter = DiscoveryFilter::from_args(&arguments)?;
                typed::<CatalogArgs>(arguments)?.project(
                    value,
                    &self.question_names,
                    &self.actions,
                    &filter,
                )?
            }
            "norn_question_catalog" => DiscoveryFilter::from_args(&arguments)?
                .apply(titled_metrics(value), &["metrics", "objectTypes"]),
            "norn_list_metrics" => titled_metrics(value),
            "norn_list_held" => self.held(&arguments, value)?,
            "norn_get_findings" => self.findings(&arguments, value)?,
            _ => value,
        };
        Ok(CallOutput {
            value,
            is_error: false,
        })
    }
}
