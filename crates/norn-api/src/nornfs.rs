//! NORNFS-1: a caller-scoped, read-only tree of typed `TypeScript` stubs and
//! skills that a codemode agent discovers with ordinary file reads, in place
//! of an eager tool catalog in its prompt.
//!
//! The tree holds only what the caller may invoke: the actions
//! [`callable_actions`](crate::action_catalog::callable_actions) admits for them, the views whose object type they may
//! read (the gate `GET /v1/views/{viewId}` applies), and the tools of
//! caller-scoped external MCP catalogs ([`Session`](crate::mcp::Session)). It grants nothing: each
//! stub calls a bridge the codemode runner injects (`runtime.d.ts`), which
//! sends the call over the authenticated route the stub names, where scope,
//! policy, laws, approvals and receipts decide it again.
//!
//! The tree is a pure function of its [`Catalog`](crate::nornfs::Catalog). `manifest.json` pins it to
//! the model hash (the admission receipt of the active definitions) and
//! records each file's SHA-256. Its `cacheKey` is the SHA-256 of the tenant,
//! the hash of the caller's roles, the model hash, the MCP catalog digest and
//! the skills, so a change to any of them names a new tree.

use std::collections::btree_map::Entry as Slot;
use std::collections::{BTreeMap, BTreeSet};

use norn_cell::engine::SqlEngine;
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::ViewIrV2;
use norn_ir::{ActionRoot, McpTool};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::action_catalog::{callable_actions, caller_input_schema, target_kind};
use crate::actions::ActionQuery;
use crate::host::DevHost;
use crate::mcp::Session;
use crate::object_routes::ObjectAccess;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

/// The tree's format; a generator change is a new format, so a new cache key.
pub const FORMAT: &str = "nornfs/1";
/// The manifest's path in the tree.
pub const MANIFEST: &str = "manifest.json";
/// The path of the bridge declarations every stub calls.
pub const RUNTIME: &str = "runtime.d.ts";

const MAX_SEGMENT_BYTES: usize = 96;
const MAX_TYPE_DEPTH: u8 = 12;
const CACHE_DOMAIN: &[u8] = b"norn.nornfs.cache/1\0";
const ROLES_DOMAIN: &[u8] = b"norn.nornfs.roles/1\0";
const MCP_DOMAIN: &[u8] = b"norn.nornfs.mcp/1\0";

const RUNTIME_DECLARATIONS: &str = "/**
 * The governed bridge a codemode runner injects into its sandbox. Each call
 * travels over the authenticated route its stub names and is decided there
 * again: scope, policy, laws, approvals and receipts. This tree grants nothing.
 */
declare global {
  function __nornInvokeAction(actionId: string, input: unknown): Promise<unknown>;
  function __nornQueryView(viewId: string, input: unknown): Promise<unknown>;
  function __nornInvokeMcp(server: string, tool: string, input: unknown): Promise<unknown>;
}
export {};
";

const GUIDE_SKILL: &str = "---
name: nornfs
description: Find and call the Norn actions, views and MCP tools this agent may use by reading files instead of a tool catalog.
---

# Using this tree

- `manifest.json` lists every stub with the route it calls, pinned to `modelHash`.
- `actions/<domain>/<action>.ts` change records, `views/<domain>/<view>.ts` read rows and `mcp/<server>/<tool>.ts` call external tools.
- Read a stub for its `Input` and `Output` types and its notes (preconditions, writes), then await its default export with a typed input.
- The server decides every call again. A refusal is an answer: read it, fix the input and call again.
- Decimal values travel as exact strings; never round them.
";

/// What a stub invokes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// A governed action, called over `POST /v1/actions/{actionId}`.
    Action,
    /// A declared view, read over `GET /v1/views/{viewId}`.
    View,
    /// A tool of an external MCP server, called with `tools/call`.
    Mcp,
}

impl Kind {
    const fn directory(self) -> &'static str {
        match self {
            Self::Action => "actions",
            Self::View => "views",
            Self::Mcp => "mcp",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Action => "action",
            Self::View => "view",
            Self::Mcp => "mcp",
        }
    }

    const fn call(self) -> &'static str {
        match self {
            Self::Action => "__nornInvokeAction(id, input)",
            Self::View => "__nornQueryView(id, input)",
            Self::Mcp => "__nornInvokeMcp(server, id, input)",
        }
    }
}

/// One thing the caller may invoke, as its stub needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Callable {
    /// What it is, and so the bridge its stub calls.
    pub kind: Kind,
    /// The directory under the kind: the domain of an action or view, or the MCP server.
    pub namespace: String,
    /// The stub's file stem.
    pub name: String,
    /// What the bridge is called with: the action id, view id or tool name.
    pub id: String,
    /// Its description, or its title.
    pub summary: Option<String>,
    /// The JSON Schema of its input.
    pub input: Value,
    /// The JSON Schema of its output, when declared.
    pub output: Option<Value>,
    /// Notes for the stub's documentation: preconditions, writes, bounds.
    pub notes: Vec<String>,
}

/// A skill: its directory name and the text of its `SKILL.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// The directory name under `skills/`.
    pub name: String,
    /// The `SKILL.md` text.
    pub body: String,
}

/// What one caller may invoke in the active definitions, by the gates the calls apply.
#[derive(Debug, Clone, PartialEq)]
pub struct Grants {
    /// The active definitions version.
    pub definitions_version: u64,
    /// The admission receipt of that version.
    pub model_hash: String,
    /// The callable actions, then the readable views.
    pub callables: Vec<Callable>,
}

/// The caller-scoped catalog one tree projects.
#[derive(Debug, Clone, PartialEq)]
pub struct Catalog {
    /// The tenant the caller acts in.
    pub tenant_id: String,
    /// The caller's roles; only their hash is recorded.
    pub roles: Vec<String>,
    /// The admission receipt of the definitions the stubs were read from.
    pub model_hash: String,
    /// The active definitions version.
    pub definitions_version: u64,
    /// The digest of the external MCP catalogs ([`mcp_catalog`]).
    pub mcp_catalog_digest: String,
    /// Everything the caller may invoke.
    pub callables: Vec<Callable>,
    /// Workspace skills, projected beside the stubs.
    pub skills: Vec<Skill>,
}

impl Catalog {
    /// The catalog of `grants` for a caller in `tenant_id` holding `roles`,
    /// without external MCP tools or skills.
    #[must_use]
    pub fn of(tenant_id: impl Into<String>, roles: Vec<String>, grants: Grants) -> Self {
        Self {
            tenant_id: tenant_id.into(),
            roles,
            model_hash: grants.model_hash,
            definitions_version: grants.definitions_version,
            mcp_catalog_digest: String::new(),
            callables: grants.callables,
            skills: Vec::new(),
        }
    }
}

/// A projected tree: its cache key and every file, by relative path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tree {
    /// The SHA-256 the tree is cached under.
    pub cache_key: String,
    /// Each file's text, by its `/`-separated relative path.
    pub files: BTreeMap<String, String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CacheKey<'a> {
    format: &'static str,
    tenant_id: &'a str,
    principal_role_hash: &'a str,
    model_hash: &'a str,
    mcp_catalog_digest: &'a str,
    skills: BTreeMap<&'a str, &'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    kind: Kind,
    id: String,
    route: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PrincipalScope<'a> {
    tenant_id: &'a str,
    role_hash: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Manifest<'a> {
    format: &'static str,
    cache_key: &'a str,
    model_hash: &'a str,
    definitions_version: u64,
    principal_scope: PrincipalScope<'a>,
    mcp_catalog_digest: &'a str,
    entries: &'a BTreeMap<String, Listed>,
    files: &'a BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listing {
    format: String,
    cache_key: String,
    files: BTreeMap<String, String>,
}

/// `name` as one path segment of the tree.
///
/// # Errors
/// `request.invalid` for an empty or overlong name, one that starts or ends
/// with `.` (so never `.` or `..`), or one holding a character outside
/// `[A-Za-z0-9_.-]` (so never a separator, a drive prefix or a control byte).
pub fn segment(name: &str) -> Result<&str, Refusal> {
    let safe = !name.is_empty()
        && name.len() <= MAX_SEGMENT_BYTES
        && !name.starts_with('.')
        && !name.ends_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'));
    if safe {
        Ok(name)
    } else {
        Err(Refusal::invalid(format!(
            "{name:?} is not a safe nornfs path segment"
        )))
    }
}

/// `path` when every `/`-separated segment of it is a [`segment`].
///
/// # Errors
/// `request.invalid` for an absolute path or an unsafe segment.
pub fn relative_path(path: &str) -> Result<&str, Refusal> {
    for part in path.split('/') {
        segment(part)?;
    }
    Ok(path)
}

/// The files a materialized tree's manifest lists, each a [`relative_path`].
///
/// # Errors
/// `request.invalid` for a manifest that is not a [`FORMAT`] tree's (another
/// format or no cache key), or an unsafe path.
pub fn manifest_files(text: &str) -> Result<Vec<String>, Refusal> {
    let listing: Listing = serde_json::from_str(text)
        .map_err(|error| Refusal::invalid(format!("{MANIFEST}: {error}")))?;
    if listing.format != FORMAT || listing.cache_key.is_empty() {
        return Err(Refusal::invalid(format!(
            "{MANIFEST}: not a {FORMAT} tree with a cache key"
        )));
    }
    let mut paths = Vec::with_capacity(listing.files.len());
    for path in listing.files.into_keys() {
        relative_path(&path)?;
        paths.push(path);
    }
    Ok(paths)
}

/// What `actor` may invoke: the actions [`callable_actions`] admits and the
/// views whose object type they may read, each decided by its call's own gate.
///
/// # Errors
/// The refusal the action catalog gives the caller, or a host failure.
pub fn grants<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
) -> Result<Grants, Refusal> {
    let query = ActionQuery {
        org_id: scope.org_id.clone(),
        environment_id: scope.environment_id.clone(),
        version: None,
    };
    let callable = callable_actions(host, &query, actor)?;
    let views = crate::view_routes::readable_views(host, (scope, actor), access)?;
    let mut callables = Vec::with_capacity(callable.actions.len().saturating_add(views.len()));
    for (_, action) in &callable.actions {
        callables.push(action_callable(action)?);
    }
    callables.extend(views.iter().map(view_callable));
    Ok(Grants {
        definitions_version: callable.version,
        model_hash: callable.receipt,
        callables,
    })
}

/// The tools of caller-scoped external MCP catalogs, by server, and the
/// digest over every server's catalog digest.
///
/// # Errors
/// A tool schema that does not encode, or a hashing failure.
pub fn mcp_catalog(
    servers: &BTreeMap<String, Session>,
) -> Result<(Vec<Callable>, String), Refusal> {
    let mut callables = Vec::new();
    let mut digests = BTreeMap::new();
    for (server, session) in servers {
        digests.insert(server.as_str(), session.digest());
        for tool in session.tools() {
            callables.push(mcp_callable(server, tool)?);
        }
    }
    let digest =
        norn_ir::canonical::domain_hash_hex(MCP_DOMAIN, &digests).map_err(Refusal::host)?;
    Ok((callables, digest))
}

/// The key a tree of `catalog` is cached under.
///
/// # Errors
/// A hashing failure.
pub fn cache_key(catalog: &Catalog) -> Result<String, Refusal> {
    let role_hash = role_hash(&catalog.roles)?;
    let key = CacheKey {
        format: FORMAT,
        tenant_id: &catalog.tenant_id,
        principal_role_hash: &role_hash,
        model_hash: &catalog.model_hash,
        mcp_catalog_digest: &catalog.mcp_catalog_digest,
        skills: catalog
            .skills
            .iter()
            .map(|skill| (skill.name.as_str(), skill.body.as_str()))
            .collect(),
    };
    norn_ir::canonical::domain_hash_hex(CACHE_DOMAIN, &key).map_err(Refusal::host)
}

/// The tree of `catalog`: one stub per callable, the skills, the bridge
/// declarations and the manifest.
///
/// # Errors
/// `request.invalid` for a name that is not a safe [`segment`] or two entries
/// at one path; a hashing failure.
pub fn project(catalog: &Catalog) -> Result<Tree, Refusal> {
    let mut files = BTreeMap::new();
    let mut entries = BTreeMap::new();
    for callable in &catalog.callables {
        let path = format!(
            "{}/{}/{}.ts",
            callable.kind.directory(),
            segment(&callable.namespace)?,
            segment(&callable.name)?
        );
        let route = route(callable);
        insert(
            &mut files,
            path.clone(),
            stub(callable, &route, &catalog.model_hash),
        )?;
        let id = callable.id.clone();
        let kind = callable.kind;
        entries.insert(path, Listed { kind, id, route });
    }
    insert(
        &mut files,
        "skills/nornfs/SKILL.md".to_owned(),
        GUIDE_SKILL.to_owned(),
    )?;
    for skill in &catalog.skills {
        let path = format!("skills/{}/SKILL.md", segment(&skill.name)?);
        insert(&mut files, path, skill.body.clone())?;
    }
    insert(
        &mut files,
        RUNTIME.to_owned(),
        RUNTIME_DECLARATIONS.to_owned(),
    )?;
    let cache_key = cache_key(catalog)?;
    let manifest = manifest(catalog, &cache_key, &entries, &files)?;
    insert(&mut files, MANIFEST.to_owned(), manifest)?;
    Ok(Tree { cache_key, files })
}

fn role_hash(roles: &[String]) -> Result<String, Refusal> {
    let roles: BTreeSet<&str> = roles.iter().map(String::as_str).collect();
    norn_ir::canonical::domain_hash_hex(ROLES_DOMAIN, &roles).map_err(Refusal::host)
}

fn manifest(
    catalog: &Catalog,
    cache_key: &str,
    entries: &BTreeMap<String, Listed>,
    files: &BTreeMap<String, String>,
) -> Result<String, Refusal> {
    let role_hash = role_hash(&catalog.roles)?;
    let digests: BTreeMap<String, String> = files
        .iter()
        .map(|(path, text)| (path.clone(), crate::uploads::sha256_hex(text.as_bytes())))
        .collect();
    let manifest = Manifest {
        format: FORMAT,
        cache_key,
        model_hash: &catalog.model_hash,
        definitions_version: catalog.definitions_version,
        principal_scope: PrincipalScope {
            tenant_id: &catalog.tenant_id,
            role_hash: &role_hash,
        },
        mcp_catalog_digest: &catalog.mcp_catalog_digest,
        entries,
        files: &digests,
    };
    let mut text = serde_json::to_string_pretty(&manifest).map_err(Refusal::host)?;
    text.push('\n');
    Ok(text)
}

fn insert(files: &mut BTreeMap<String, String>, path: String, text: String) -> Result<(), Refusal> {
    match files.entry(path) {
        Slot::Vacant(slot) => {
            slot.insert(text);
            Ok(())
        }
        Slot::Occupied(slot) => Err(Refusal::invalid(format!(
            "two nornfs entries project to {}",
            slot.key()
        ))),
    }
}

fn split_id(id: &str) -> (String, String) {
    id.split_once('.').map_or_else(
        || ("workspace".to_owned(), id.to_owned()),
        |(domain, rest)| (domain.to_owned(), rest.to_owned()),
    )
}

fn action_callable(action: &ActionRoot) -> Result<Callable, Refusal> {
    let (namespace, name) = split_id(&action.action_id);
    let mut notes: Vec<String> = action
        .preconditions
        .iter()
        .map(|precondition| {
            let digest =
                norn_ir::canonical::domain_hash_hex(b"norn.core-program.v1\0", precondition)
                    .unwrap_or_default();
            let short = digest.get(..12).unwrap_or(digest.as_str());
            format!("@precondition core:{short}")
        })
        .collect();
    if let Some(kind) = target_kind(action) {
        notes.push(format!("@writes {kind}"));
    }
    if action.idempotent {
        notes.push("@idempotent".to_owned());
    }
    Ok(Callable {
        kind: Kind::Action,
        namespace,
        name,
        id: action.action_id.clone(),
        summary: action.description.clone().or_else(|| action.title.clone()),
        input: caller_input_schema(action)?,
        output: Some(serde_json::to_value(&action.output_schema).map_err(Refusal::host)?),
        notes,
    })
}

fn view_callable(view: &ViewIrV2) -> Callable {
    let (namespace, name) = split_id(&view.view_id);
    let columns: Map<String, Value> = view
        .select
        .iter()
        .map(|column| (column.name.clone(), core_schema(&column.ty)))
        .collect();
    let required: Vec<&str> = view
        .select
        .iter()
        .map(|column| column.name.as_str())
        .collect();
    let row = json!({"type": "object", "additionalProperties": false, "required": required, "properties": columns});
    Callable {
        kind: Kind::View,
        namespace,
        name,
        id: view.view_id.clone(),
        summary: None,
        input: json!({"type": "object", "additionalProperties": false, "properties": {"limit": {"type": "integer", "minimum": 1, "maximum": view.max_limit}}}),
        output: Some(
            json!({"type": "object", "required": ["viewId", "limit", "rows", "snapshotVersion"], "properties": {"viewId": {"type": "string"}, "limit": {"type": "integer"}, "rows": {"type": "array", "items": row}, "snapshotVersion": {"type": "integer"}}}),
        ),
        notes: vec![
            format!("@reads {}", view.from.0),
            format!(
                "@limit {} by default, at most {}",
                view.default_limit, view.max_limit
            ),
        ],
    }
}

fn core_schema(ty: &CoreType) -> Value {
    match ty {
        CoreType::Bool => json!({"type": "boolean"}),
        CoreType::Int(_) => json!({"type": "integer"}),
        CoreType::Decimal(_) | CoreType::Quantity(_) => {
            json!({"type": "string", "nornType": "decimal"})
        }
        CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration => json!({"type": "string"}),
        CoreType::Enum { values } => json!({ "enum": values }),
        CoreType::Option { inner } => json!({"anyOf": [core_schema(inner), {"type": "null"}]}),
        CoreType::List { elem, .. } => json!({"type": "array", "items": core_schema(elem)}),
        CoreType::Record { members } => {
            let properties: Map<String, Value> = members
                .iter()
                .map(|(name, member)| (name.clone(), core_schema(member)))
                .collect();
            let required: Vec<&String> = members.keys().collect();
            json!({"type": "object", "additionalProperties": false, "required": required, "properties": properties})
        }
        CoreType::JsonExt => json!({}),
    }
}

fn mcp_callable(server: &str, tool: &McpTool) -> Result<Callable, Refusal> {
    Ok(Callable {
        kind: Kind::Mcp,
        namespace: server.to_owned(),
        name: tool.name.clone(),
        id: tool.name.clone(),
        summary: tool
            .display
            .description
            .clone()
            .or_else(|| tool.display.title.clone()),
        input: serde_json::to_value(&tool.input_schema).map_err(Refusal::host)?,
        output: tool
            .output_schema
            .as_ref()
            .map(serde_json::to_value)
            .transpose()
            .map_err(Refusal::host)?,
        notes: Vec::new(),
    })
}

fn route(callable: &Callable) -> String {
    let id = crate::uploads::encode(&callable.id, false);
    match callable.kind {
        Kind::Action => format!("POST /v1/actions/{id}"),
        Kind::View => format!("GET /v1/views/{id}"),
        Kind::Mcp => format!("MCP tools/call {} on {}", callable.id, callable.namespace),
    }
}

fn jsdoc(text: &str) -> String {
    text.replace("*/", "*\\/").replace(['\n', '\r'], " ")
}

fn string_literal(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

fn stub(callable: &Callable, route: &str, model_hash: &str) -> String {
    let summary = callable
        .summary
        .as_deref()
        .map_or_else(String::new, |text| format!(" * {}\n *\n", jsdoc(text)));
    let notes: Vec<String> = callable
        .notes
        .iter()
        .map(|note| format!(" * {}\n", jsdoc(note)))
        .collect();
    let server = match callable.kind {
        Kind::Mcp => format!(
            "export const server = {};\n",
            string_literal(&callable.namespace)
        ),
        Kind::Action | Kind::View => String::new(),
    };
    let input = ts_type(&callable.input, 0);
    let output = callable
        .output
        .as_ref()
        .map_or_else(|| "unknown".to_owned(), |schema| ts_type(schema, 0));
    format!(
        "/**\n{summary} * @norn {} {}\n{} * @route {}\n * @model {}\n */\nexport const id = {};\n{server}export type Input = {input};\nexport type Output = {output};\nexport default function call(input: Input): Promise<Output> {{\n  return {} as Promise<Output>;\n}}\n",
        callable.kind.label(),
        jsdoc(&callable.id),
        notes.concat(),
        jsdoc(route),
        jsdoc(model_hash),
        string_literal(&callable.id),
        callable.kind.call(),
    )
}

fn ts_type(schema: &Value, depth: u8) -> String {
    let Some(object) = schema.as_object().filter(|_| depth < MAX_TYPE_DEPTH) else {
        return "unknown".to_owned();
    };
    let next = depth.saturating_add(1);
    if let Some(values) = object.get("enum").and_then(Value::as_array) {
        return union(values.iter().map(literal_type).collect());
    }
    if let Some(value) = object.get("const") {
        return literal_type(value);
    }
    if let Some(options) = object
        .get("anyOf")
        .or_else(|| object.get("oneOf"))
        .and_then(Value::as_array)
    {
        return union(options.iter().map(|option| ts_type(option, next)).collect());
    }
    match object.get("type") {
        Some(Value::String(name)) => named_type(name, object, next),
        Some(Value::Array(names)) => union(
            names
                .iter()
                .filter_map(Value::as_str)
                .map(|name| named_type(name, object, next))
                .collect(),
        ),
        Some(Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_)) | None => {
            if object.contains_key("properties") {
                object_type(object, next)
            } else {
                "unknown".to_owned()
            }
        }
    }
}

fn named_type(name: &str, object: &Map<String, Value>, depth: u8) -> String {
    match name {
        "string" => "string".to_owned(),
        "integer" | "number" if object.contains_key("nornType") => "string".to_owned(),
        "integer" | "number" => "number".to_owned(),
        "boolean" => "boolean".to_owned(),
        "null" => "null".to_owned(),
        "array" => format!(
            "Array<{}>",
            object
                .get("items")
                .map_or_else(|| "unknown".to_owned(), |items| ts_type(items, depth))
        ),
        "object" => object_type(object, depth),
        _ => "unknown".to_owned(),
    }
}

fn object_type(object: &Map<String, Value>, depth: u8) -> String {
    let closed = object.get("additionalProperties") == Some(&Value::Bool(false));
    let required: BTreeSet<&str> = object
        .get("required")
        .and_then(Value::as_array)
        .map_or_default(|names| names.iter().filter_map(Value::as_str).collect());
    let properties: BTreeMap<&String, &Value> = object
        .get("properties")
        .and_then(Value::as_object)
        .map_or_default(|properties| properties.iter().collect());
    let fields: Vec<String> = properties
        .into_iter()
        .map(|(name, schema)| {
            let optional = if BTreeSet::contains(&required, name.as_str()) {
                ""
            } else {
                "?"
            };
            format!(
                "{}{optional}: {}",
                property_key(name),
                ts_type(schema, depth)
            )
        })
        .collect();
    match (fields.is_empty(), closed) {
        (false, _) => format!("{{ {} }}", fields.join("; ")),
        (true, true) => "Record<string, never>".to_owned(),
        (true, false) => "Record<string, unknown>".to_owned(),
    }
}

fn property_key(name: &str) -> String {
    let mut chars = name.chars();
    let identifier = chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || matches!(first, '_' | '$'))
        && chars.all(|rest| rest.is_ascii_alphanumeric() || matches!(rest, '_' | '$'));
    if identifier {
        name.to_owned()
    } else {
        string_literal(name)
    }
}

fn literal_type(value: &Value) -> String {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => value.to_string(),
        Value::Array(_) | Value::Object(_) => "unknown".to_owned(),
    }
}

fn union(mut members: Vec<String>) -> String {
    members.sort();
    members.dedup();
    if members.is_empty() {
        "never".to_owned()
    } else {
        members.join(" | ")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "projection fixtures")]
mod tests {
    use super::*;

    fn catalog(model: &str, roles: &str, skill: &str) -> Catalog {
        let action = json!({"type": "object", "additionalProperties": false, "required": ["id"], "properties": {"id": {"type": "string"}, "qty": {"type": "number", "nornType": "decimal"}, "tier": {"enum": ["b", "a"]}}});
        let lookup = json!({"type": "object", "properties": {"q-x": {"type": ["string", "null"]}}});
        let kinds = [Kind::Action, Kind::View, Kind::Mcp];
        let rows = kinds
            .into_iter()
            .zip(["demo.item.upsert", "demo.items", "crm.lookup"]);
        let inputs = [action, json!({}), lookup];
        let callables = rows.zip(inputs).map(|((kind, id), input)| {
            let (namespace, name) = split_id(id);
            let (summary, notes) = (Some("Do it */ now".into()), vec!["@writes x".into()]);
            let id = id.to_owned();
            let output = None;
            Callable {
                kind,
                namespace,
                name,
                id,
                summary,
                input,
                output,
                notes,
            }
        });
        let grants = Grants {
            definitions_version: 1,
            model_hash: model.into(),
            callables: callables.collect(),
        };
        let skills = vec![Skill {
            name: "triage".into(),
            body: skill.into(),
        }];
        let roles = roles.split(',').map(str::to_owned).collect();
        Catalog {
            skills,
            ..Catalog::of("org_demo", roles, grants)
        }
    }

    #[test]
    fn oracle_a_tree_is_deterministic_typed_and_keyed_by_its_model_roles_and_skills() {
        let tree = project(&catalog("m1", "b,a", "x")).unwrap();
        assert_eq!(tree, project(&catalog("m1", "a,b,a", "x")).unwrap());
        let paths: Vec<&str> = tree.files.keys().map(String::as_str).collect();
        assert_eq!(
            paths.join(" "),
            "actions/demo/item.upsert.ts manifest.json mcp/crm/lookup.ts runtime.d.ts skills/nornfs/SKILL.md skills/triage/SKILL.md views/demo/items.ts"
        );
        let stub = &tree.files["actions/demo/item.upsert.ts"];
        let parts = "Input = { id: string; qty?: string; tier?: \"a\" | \"b\" };|__nornInvokeAction(id, input)| * Do it *\\/ now|@route POST /v1/actions/demo.item.upsert|@model m1";
        for part in parts.split('|') {
            assert!(stub.contains(part), "{part} in {stub}");
        }
        assert!(tree.files["mcp/crm/lookup.ts"].contains("Input = { \"q-x\"?: null | string };"));
        assert!(tree.files[MANIFEST].contains("\"modelHash\": \"m1\""));
        assert_eq!(manifest_files(&tree.files[MANIFEST]).unwrap().len(), 6);
        for (model, roles, skill) in [("m2", "a,b", "x"), ("m1", "a", "x"), ("m1", "a,b", "y")] {
            let other = project(&catalog(model, roles, skill)).unwrap();
            assert_ne!(other.cache_key, tree.cache_key);
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(6))]
        #[test]
        fn unsafe_names_never_become_paths(generated in 97_usize..256) {
            let long = "a".repeat(generated);
            let names = "|.|..|../x|a/b|a\\b|.hidden|x.|a\0b|é".split('|');
            for name in names.chain([long.as_str()]) {
                let mut unsafe_names = catalog("m", "a", "x");
                unsafe_names.callables[0].namespace = name.into();
                assert!(segment(name).is_err() && project(&unsafe_names).is_err());
            }
            assert!(relative_path("actions/demo/x.ts").is_ok());
            for path in ["../etc/passwd", "/abs", "a//b", "x/./y"] {
                assert!(relative_path(path).is_err(), "{path}");
            }
            let unsafe_listing = r#"{"format": "nornfs/1", "cacheKey": "k", "files": {"../x": "0"}}"#;
            for listing in [unsafe_listing, r#"{"files": {"main.js": "0"}}"#] {
                assert!(manifest_files(listing).is_err(), "{listing}");
            }
        }
    }
}
