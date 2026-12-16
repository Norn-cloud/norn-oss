use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{JsonObject, JsonValue, McpTool, McpToolAnnotations};

pub const TOOL_EXTENSION: &str = "x-norn-tool";

pub const DOMAIN_KEY: &str = "x-norn-domain";

pub const SCOPE_PARAMETERS: [&str; 2] = ["orgId", "environmentId"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolMethod {
    Get,
    Post,
}

impl ToolMethod {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offered {
    Always,
    ToDefinitionWriters,
    WithQuestions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    Path,
    Query,
    Body,
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Text,
    Value,
    Object,
    Array,
    Number,
    Bucket,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolArgument {
    pub name: String,
    pub location: Location,
    pub encoding: Encoding,
    pub required: bool,
    pub refusal: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RouteTool {
    pub operation_id: String,
    pub method: ToolMethod,
    pub path: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub input_schema: JsonObject,
    pub annotations: McpToolAnnotations,
    pub view: Option<String>,
    pub offered: Offered,
    pub arguments: Vec<ToolArgument>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Domain {
    ObjectType,
    Question,
}

impl Domain {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "objectType" => Some(Self::ObjectType),
            "question" => Some(Self::Question),
            _ => None,
        }
    }

    fn schema(self, values: &[String]) -> JsonValue {
        let string = |text: &str| JsonValue::String(text.to_owned());
        let open = match self {
            Self::ObjectType => "Object type from norn_catalog.",
            Self::Question => "Question from norn_question_catalog.",
        };
        let mut schema = JsonObject::from([("type".to_owned(), string("string"))]);
        if values.is_empty() {
            schema.insert("description".to_owned(), string(open));
        } else {
            schema.insert(
                "enum".to_owned(),
                JsonValue::Array(values.iter().map(|value| string(value)).collect()),
            );
        }
        JsonValue::Object(schema)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Domains<'a> {
    pub object_types: &'a [String],
    pub questions: &'a [String],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError {
    pub operation: String,
    pub reason: String,
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.operation, self.reason)
    }
}

impl std::error::Error for ManifestError {}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ToolManifest {
    tools: Vec<RouteTool>,
    by_name: BTreeMap<String, usize>,
}

impl ToolManifest {
    pub fn from_openapi_paths(paths: &JsonValue) -> Result<Self, ManifestError> {
        let refused = |operation: String, reason: &str| ManifestError {
            operation,
            reason: reason.to_owned(),
        };
        let paths = paths
            .as_object()
            .ok_or_else(|| refused("paths".to_owned(), "is not an object"))?;
        let mut tools = Vec::new();
        let mut by_name = BTreeMap::new();
        for (path, item) in paths {
            let Some(item) = item.as_object() else {
                return Err(refused(path.clone(), "is not a path item"));
            };
            for (method, operation) in item {
                let Some(declared) = operation.as_object().and_then(|op| op.get(TOOL_EXTENSION))
                else {
                    continue;
                };
                let at = format!("{} {path}", method.to_uppercase());
                let method = match method.as_str() {
                    "get" => ToolMethod::Get,
                    "post" => ToolMethod::Post,
                    _ => return Err(refused(at, "a tool's route is a GET or a POST")),
                };
                let tool = route(method, path, operation, declared)
                    .map_err(|reason| refused(at.clone(), &reason))?;
                if by_name.contains_key(&tool.name) {
                    return Err(refused(at, "repeats another operation's tool name"));
                }
                let idx = tools.len();
                by_name.insert(tool.name.clone(), idx);
                tools.push(tool);
            }
        }
        Ok(Self { tools, by_name })
    }

    #[must_use]
    pub fn tools(&self) -> &[RouteTool] {
        &self.tools
    }

    #[must_use]
    pub fn tool(&self, name: &str) -> Option<&RouteTool> {
        self.by_name.get(name).and_then(|&idx| self.tools.get(idx))
    }
}

fn text<'a>(object: &'a JsonObject, key: &str) -> Result<&'a str, String> {
    object
        .get(key)
        .and_then(JsonValue::as_string)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("{TOOL_EXTENSION}.{key} must be a non-empty string"))
}

const MAX_SCHEMA_DEPTH: usize = 64;

fn template_segments(path: &str) -> Result<BTreeSet<&str>, String> {
    let mut segments = BTreeSet::new();
    let mut rest = path;
    while let Some((before, tail)) = rest.split_once('{') {
        if before.contains('}') {
            return Err(format!(
                "the path template has an unmatched closing brace: {path}"
            ));
        }
        let (name, after) = tail
            .split_once('}')
            .filter(|(name, _)| !name.is_empty() && !name.contains('{'))
            .ok_or_else(|| {
                format!("the path template has an unclosed or unnamed segment: {path}")
            })?;
        segments.insert(name);
        rest = after;
    }
    if rest.contains('}') {
        return Err(format!(
            "the path template has an unmatched closing brace: {path}"
        ));
    }
    Ok(segments)
}

fn parameters(operation: &JsonObject) -> BTreeSet<(&str, &str)> {
    operation
        .get("parameters")
        .and_then(JsonValue::as_array)
        .into_iter()
        .flatten()
        .filter_map(|parameter| {
            let parameter = parameter.as_object()?;
            Some((
                parameter.get("in")?.as_string()?,
                parameter.get("name")?.as_string()?,
            ))
        })
        .collect()
}

fn route(
    method: ToolMethod,
    path: &str,
    operation: &JsonValue,
    declared: &JsonValue,
) -> Result<RouteTool, String> {
    let operation = operation
        .as_object()
        .ok_or("the operation is not an object")?;
    let declared = declared
        .as_object()
        .ok_or_else(|| format!("{TOOL_EXTENSION} must be an object"))?;
    let operation_id = operation
        .get("operationId")
        .and_then(JsonValue::as_string)
        .ok_or("the operation has no operationId")?;
    let input_schema_ref = declared
        .get("inputSchema")
        .and_then(JsonValue::as_object)
        .filter(|schema| schema.get("type").and_then(JsonValue::as_string) == Some("object"))
        .ok_or("inputSchema must be an object schema (type: \"object\")")?;
    check_domains_object(input_schema_ref, 0)?;
    let input_schema = input_schema_ref.clone();
    let annotations: McpToolAnnotations = declared
        .get("annotations")
        .ok_or("annotations are required")?
        .decode()
        .map_err(|error| format!("annotations: {error}"))?;
    let offered = match text(declared, "offered")? {
        "always" => Offered::Always,
        "definitionWriters" => Offered::ToDefinitionWriters,
        "withQuestions" => Offered::WithQuestions,
        other => {
            return Err(format!(
                "offered {other} is not always, definitionWriters or withQuestions"
            ));
        }
    };
    let view = match declared.get("view") {
        None => None,
        Some(view) => Some(
            view.as_string()
                .ok_or("view must be a view name")?
                .to_owned(),
        ),
    };
    let arguments = arguments(method, path, operation, declared, &input_schema)?;
    Ok(RouteTool {
        operation_id: operation_id.to_owned(),
        method,
        path: path.to_owned(),
        name: text(declared, "name")?.to_owned(),
        title: text(declared, "title")?.to_owned(),
        description: text(declared, "description")?.to_owned(),
        input_schema,
        annotations,
        view,
        offered,
        arguments,
    })
}

fn check_domains_object(object: &JsonObject, depth: usize) -> Result<(), String> {
    if depth >= MAX_SCHEMA_DEPTH {
        return Err(format!(
            "inputSchema exceeds maximum nesting depth ({MAX_SCHEMA_DEPTH})"
        ));
    }
    if let Some(domain) = object.get(DOMAIN_KEY) {
        let known = domain.as_string().and_then(Domain::parse).is_some();
        if !known || object.len() != 1 {
            return Err(format!(
                "{DOMAIN_KEY} must be the placeholder's only key and name objectType or question"
            ));
        }
    }
    for value in object.values() {
        check_domains(value, depth.saturating_add(1))?;
    }
    Ok(())
}

fn check_domains(schema: &JsonValue, depth: usize) -> Result<(), String> {
    if depth >= MAX_SCHEMA_DEPTH {
        return Err(format!(
            "inputSchema exceeds maximum nesting depth ({MAX_SCHEMA_DEPTH})"
        ));
    }
    if let Some(object) = schema.as_object() {
        check_domains_object(object, depth)?;
    } else if let Some(items) = schema.as_array() {
        for item in items {
            check_domains(item, depth.saturating_add(1))?;
        }
    }
    Ok(())
}

struct Binds<'a> {
    method: ToolMethod,
    segments: BTreeSet<&'a str>,
    parameters: BTreeSet<(&'a str, &'a str)>,
    body: bool,
}

fn argument(
    binds: &Binds<'_>,
    argument: &JsonValue,
    required: bool,
) -> Result<ToolArgument, String> {
    let argument = argument
        .as_object()
        .ok_or("each argument must be an object")?;
    let name = text(argument, "name")?;
    let location = match text(argument, "in")? {
        "path" => Location::Path,
        "query" => Location::Query,
        "body" => Location::Body,
        "local" => Location::Local,
        other => {
            return Err(format!(
                "argument {name}: in {other} is not path, query, body or local"
            ));
        }
    };
    if location == Location::Query && SCOPE_PARAMETERS.contains(&name) {
        return Err(format!(
            "argument {name}: the scope parameters ({}) are the caller's, never a tool's",
            SCOPE_PARAMETERS.join(", ")
        ));
    }
    let encoding = match argument.get("encoding").map(JsonValue::as_string) {
        None | Some(Some("text")) => Encoding::Text,
        Some(Some("value")) => Encoding::Value,
        Some(Some("object")) => Encoding::Object,
        Some(Some("array")) => Encoding::Array,
        Some(Some("number")) => Encoding::Number,
        Some(Some("bucket")) => Encoding::Bucket,
        Some(_) => return Err(format!("argument {name}: unknown encoding")),
    };
    let fits = match location {
        Location::Path => {
            encoding == Encoding::Text
                && required
                && binds.segments.contains(name)
                && binds.parameters.contains(&("path", name))
        }
        Location::Query => {
            matches!(
                encoding,
                Encoding::Text | Encoding::Object | Encoding::Bucket
            ) && binds.parameters.contains(&("query", name))
        }
        Location::Body => binds.method == ToolMethod::Post && binds.body,
        Location::Local => argument.get("encoding").is_none(),
    };
    if !fits {
        return Err(format!(
            "argument {name} does not fit the operation: a path argument is a required text segment of the template, a query argument a declared query parameter, a body argument a field of a POST body"
        ));
    }
    let refusal = match argument.get("refusal") {
        None => None,
        Some(refusal) => Some(
            refusal
                .as_string()
                .ok_or_else(|| format!("argument {name}: refusal must be a string"))?
                .to_owned(),
        ),
    };
    Ok(ToolArgument {
        name: name.to_owned(),
        location,
        encoding,
        required,
        refusal,
    })
}

fn arguments(
    method: ToolMethod,
    path: &str,
    operation: &JsonObject,
    declared: &JsonObject,
    input_schema: &JsonObject,
) -> Result<Vec<ToolArgument>, String> {
    let binds = Binds {
        method,
        segments: template_segments(path)?,
        parameters: parameters(operation),
        body: operation.contains_key("requestBody"),
    };
    let properties: BTreeSet<&str> = input_schema
        .get("properties")
        .and_then(JsonValue::as_object)
        .map_or_default(|properties| properties.keys().map(String::as_str).collect());
    let mut required: BTreeSet<&str> = BTreeSet::new();
    if let Some(required_value) = input_schema.get("required") {
        let items = required_value
            .as_array()
            .ok_or("inputSchema.required must be an array of property names")?;
        for item in items {
            let name = item
                .as_string()
                .ok_or("inputSchema.required entries must be strings")?;
            if !properties.contains(name) {
                return Err(format!(
                    "inputSchema.required field {name} is not declared in inputSchema.properties"
                ));
            }
            required.insert(name);
        }
    }
    let mut arguments: Vec<ToolArgument> = Vec::new();
    for declared in declared
        .get("arguments")
        .and_then(JsonValue::as_array)
        .ok_or("arguments must be an array")?
    {
        let name = declared
            .as_object()
            .and_then(|declared| declared.get("name"))
            .and_then(JsonValue::as_string)
            .unwrap_or_default();
        let parsed = argument(&binds, declared, required.contains(name))?;
        if !properties.contains(name) || arguments.iter().any(|bound| bound.name == name) {
            return Err(format!(
                "argument {name} must be a property of inputSchema, bound once"
            ));
        }
        arguments.push(parsed);
    }
    let bound = |name: &str, path: bool| {
        arguments
            .iter()
            .any(|argument| argument.name == name && (!path || argument.location == Location::Path))
    };
    if let Some(unbound) = properties.iter().find(|name| !bound(name, false)) {
        return Err(format!("inputSchema property {unbound} has no argument"));
    }
    if let Some(unbound) = binds.segments.iter().find(|name| !bound(name, true)) {
        return Err(format!(
            "path segment {unbound} has no argument in the path"
        ));
    }
    Ok(arguments)
}

fn bind_domains(schema: &mut JsonValue, domains: &Domains<'_>, depth: usize) {
    if depth >= MAX_SCHEMA_DEPTH {
        return;
    }
    if let JsonValue::Object(object) = schema {
        if let Some(domain) = object
            .get(DOMAIN_KEY)
            .and_then(JsonValue::as_string)
            .and_then(Domain::parse)
        {
            *schema = domain.schema(match domain {
                Domain::ObjectType => domains.object_types,
                Domain::Question => domains.questions,
            });
            return;
        }
        for value in object.values_mut() {
            bind_domains(value, domains, depth.saturating_add(1));
        }
    } else if let JsonValue::Array(items) = schema {
        for item in items {
            bind_domains(item, domains, depth.saturating_add(1));
        }
    }
}

#[must_use]
pub fn route_tool(tool: &RouteTool, domains: &Domains<'_>) -> McpTool {
    let mut input_schema = JsonValue::Object(tool.input_schema.clone());
    bind_domains(&mut input_schema, domains, 0);
    let mut input_schema = match input_schema {
        JsonValue::Object(schema) => schema,
        JsonValue::Null
        | JsonValue::Bool(_)
        | JsonValue::Number(_)
        | JsonValue::String(_)
        | JsonValue::Array(_) => tool.input_schema.clone(),
    };
    crate::mcp::compact_schema_object(&mut input_schema, false, 0);
    let mut annotations = tool.annotations.clone();
    if annotations.title.as_deref() == Some(tool.title.as_str()) {
        annotations.title = None;
    }
    McpTool {
        name: tool.name.clone(),
        display: norn_ir::action::ToolDisplay {
            title: Some(tool.title.clone()),
            description: Some(tool.description.clone()),
        },
        input_schema,
        output_schema: None,
        annotations: Some(annotations),
        meta: None,
    }
}
