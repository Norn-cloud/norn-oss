use std::collections::BTreeSet;

use norn_ir::{
    ActionCommandOperation, ActionEffectProgram, ActionRoot, ActionUiEffect, JsonObject, JsonValue,
    McpTool, McpToolAnnotations, WriteChange,
};

pub const TRANSITION_META_KEY: &str = "norn/transition";

pub const INPUT_DERIVATIONS_META_KEY: &str = "norn/inputDerivations";

/// Canonical MCP tool name for the pre-flight epistemic answerability grader.
pub const CHECK_ANSWERABLE_TOOL_NAME: &str = "norn_check_answerable";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpProjectionError {
    InputSchemaNotObject,
}

impl std::fmt::Display for McpProjectionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InputSchemaNotObject => {
                formatter.write_str("MCP tools require an object inputSchema (type: \"object\")")
            }
        }
    }
}

impl std::error::Error for McpProjectionError {}

pub fn action_tool(action: &ActionRoot) -> Result<McpTool, McpProjectionError> {
    action_tool_with_server_filled(action, &BTreeSet::new())
}

pub fn action_tool_with_server_filled(
    action: &ActionRoot,
    extra_server_filled: &BTreeSet<String>,
) -> Result<McpTool, McpProjectionError> {
    if action
        .input_schema
        .get("type")
        .and_then(JsonValue::as_string)
        != Some("object")
    {
        return Err(McpProjectionError::InputSchemaNotObject);
    }
    let effects = action.effective_ui_effects();
    let external = effects.contains(&ActionUiEffect::External);
    let irreversible = effects.contains(&ActionUiEffect::Irreversible);
    let explicitly_destructive = effects.contains(&ActionUiEffect::Destructive);
    let has_money_effect = effects
        .iter()
        .any(|effect| matches!(effect, ActionUiEffect::Money { .. }));
    let read_only = !action.ledgered.appends_event()
        && action.effect_program.is_none()
        && action.writes.is_empty()
        && !external
        && !irreversible
        && !explicitly_destructive
        && !has_money_effect;
    let legacy_read_only = !action.ledgered.appends_event()
        && action.effect_program.is_none()
        && action.writes.is_empty();
    let writes_additive = action
        .writes
        .iter()
        .all(|write| is_additive_write(write.change));
    let legacy_additive = match action.effect_program.as_ref() {
        None => !action.writes.is_empty() && writes_additive,
        Some(program) => {
            writes_additive && program.changes().iter().copied().all(is_additive_write)
        }
    };
    let legacy_destructive = !legacy_read_only && !legacy_additive;
    let has_non_create_command = action
        .commands
        .iter()
        .any(|command| command.operation != ActionCommandOperation::Create);
    let destructive =
        legacy_destructive || explicitly_destructive || irreversible || has_non_create_command;

    let title = non_empty(action.title.as_deref());
    let description = non_empty(action.description.as_deref());
    Ok(McpTool {
        name: action.action_id.clone(),
        display: norn_ir::action::ToolDisplay { title, description },
        input_schema: caller_input_schema(action, extra_server_filled),
        output_schema: compact_output_schema(&action.output_schema),
        annotations: Some(McpToolAnnotations {
            title: None,
            effects: norn_ir::action::ToolEffectHints {
                read_only_hint: Some(read_only),
                destructive_hint: Some(destructive),
                idempotent_hint: Some(effects.contains(&ActionUiEffect::Idempotent)),
            },
            open_world_hint: Some(external),
        }),
        meta: action_meta(action),
    })
}

fn non_empty(text: Option<&str>) -> Option<String> {
    text.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn compact_output_schema(schema: &JsonObject) -> Option<JsonObject> {
    let mut compacted = schema.clone();
    compact_schema_object(&mut compacted, true, 0);
    let empty_props = compacted
        .get("properties")
        .and_then(JsonValue::as_object)
        .is_none_or(JsonObject::is_empty);
    let is_empty_object = compacted.get("type").and_then(JsonValue::as_string) == Some("object")
        && empty_props
        && !compacted.contains_key("anyOf")
        && !compacted.contains_key("oneOf")
        && !compacted.contains_key("allOf")
        && !compacted.contains_key("$ref");
    (!is_empty_object).then_some(compacted)
}

pub(crate) fn compact_schema_object(schema: &mut JsonObject, drop_closed: bool, depth: usize) {
    if depth >= MAX_SCHEMA_DEPTH {
        return;
    }
    schema.remove("$schema");
    for key in ["description", "title"] {
        if schema
            .get(key)
            .and_then(JsonValue::as_string)
            .is_some_and(|text| text.trim().is_empty())
        {
            schema.remove(key);
        }
    }
    if schema
        .get("required")
        .and_then(JsonValue::as_array)
        .is_some_and(<[_]>::is_empty)
    {
        schema.remove("required");
    }
    if matches!(
        schema.get("additionalProperties"),
        Some(JsonValue::Bool(flag)) if *flag || drop_closed
    ) {
        schema.remove("additionalProperties");
    }
    for value in schema.values_mut() {
        compact_schema_value(value, drop_closed, depth.saturating_add(1));
    }
}

fn compact_schema_value(value: &mut JsonValue, drop_closed: bool, depth: usize) {
    if depth >= MAX_SCHEMA_DEPTH {
        return;
    }
    match value {
        JsonValue::Object(child) => compact_schema_object(child, drop_closed, depth),
        JsonValue::Array(items) => {
            for item in items {
                compact_schema_value(item, drop_closed, depth.saturating_add(1));
            }
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
    }
}

const fn is_additive_write(change: WriteChange) -> bool {
    match change {
        WriteChange::Created => true,
        WriteChange::Modified | WriteChange::Deleted => false,
    }
}

const MAX_SCHEMA_DEPTH: usize = 64;
const DECIMAL_WIRE_DESCRIPTION: &str = "Decimal string (dot separator, not number).";

fn decimal_wire_schema(schema: &mut JsonObject) {
    decimal_wire_object(schema, 0);
}

fn decimal_wire_object(schema: &mut JsonObject, depth: usize) {
    if depth >= MAX_SCHEMA_DEPTH {
        return;
    }
    let is_decimal = schema
        .get("nornType")
        .and_then(JsonValue::as_object)
        .and_then(|site| site.get("kind"))
        .and_then(JsonValue::as_string)
        == Some("decimal");
    let mut rewrote_decimal = false;
    if is_decimal && let Some(kind) = schema.get_mut("type") {
        match kind {
            JsonValue::String(text) if text == "number" => {
                "string".clone_into(text);
                rewrote_decimal = true;
            }
            JsonValue::Array(items) => {
                for item in items {
                    if let JsonValue::String(text) = item
                        && text == "number"
                    {
                        "string".clone_into(text);
                        rewrote_decimal = true;
                    }
                }
            }
            JsonValue::Null
            | JsonValue::Bool(_)
            | JsonValue::Number(_)
            | JsonValue::String(_)
            | JsonValue::Object(_) => {}
        }
    }
    if rewrote_decimal {
        schema
            .entry("description".to_owned())
            .or_insert_with(|| JsonValue::String(DECIMAL_WIRE_DESCRIPTION.to_owned()));
    } else {
        for value in schema.values_mut() {
            decimal_wire_value(value, depth.saturating_add(1));
        }
    }
}

fn decimal_wire_value(value: &mut JsonValue, depth: usize) {
    if depth >= MAX_SCHEMA_DEPTH {
        return;
    }
    match value {
        JsonValue::Object(child) => decimal_wire_object(child, depth),
        JsonValue::Array(items) => {
            for item in items {
                decimal_wire_value(item, depth.saturating_add(1));
            }
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
    }
}

fn schema_allows_null(schema: &JsonValue) -> bool {
    let Some(object) = schema.as_object() else {
        return false;
    };
    if let Some(kind) = object.get("type") {
        if kind.as_string() == Some("null") {
            return true;
        }
        if kind
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item.as_string() == Some("null")))
        {
            return true;
        }
    }
    for combiner in ["anyOf", "oneOf"] {
        if object
            .get(combiner)
            .and_then(JsonValue::as_array)
            .is_some_and(|branches| {
                branches.iter().any(|branch| {
                    branch
                        .as_object()
                        .and_then(|b| b.get("type"))
                        .and_then(JsonValue::as_string)
                        == Some("null")
                })
            })
        {
            return true;
        }
    }
    false
}

fn caller_input_schema(action: &ActionRoot, extra_server_filled: &BTreeSet<String>) -> JsonObject {
    let mut input_schema = action.input_schema.clone();
    decimal_wire_schema(&mut input_schema);
    let filled = server_filled(action, extra_server_filled);
    let required_derived: BTreeSet<&str> = action
        .derive
        .iter()
        .filter(|step| step.input_required && !filled.contains(step.field.as_str()))
        .map(|step| step.field.as_str())
        .collect();
    let optional_only_derived: BTreeSet<&str> = action
        .derive
        .iter()
        .filter(|step| {
            !step.input_required
                && !filled.contains(step.field.as_str())
                && !required_derived.contains(step.field.as_str())
        })
        .map(|step| step.field.as_str())
        .collect();
    if !required_derived.is_empty() {
        let required = input_schema
            .entry("required".to_owned())
            .or_insert_with(|| JsonValue::Array(Vec::new()));
        if let JsonValue::Array(required) = required {
            for step in action
                .derive
                .iter()
                .filter(|step| required_derived.contains(step.field.as_str()))
            {
                if !required
                    .iter()
                    .any(|field| field.as_string() == Some(step.field.as_str()))
                {
                    required.push(JsonValue::String(step.field.clone()));
                }
            }
        }
    }
    if let Some(JsonValue::Array(required)) = input_schema.get_mut("required") {
        required.retain(|field| {
            field.as_string().is_some_and(|field| {
                !filled.contains(field) && !optional_only_derived.contains(field)
            })
        });
    }
    if let Some(JsonValue::Object(properties)) = input_schema.get_mut("properties") {
        properties.retain(|field, _| !filled.contains(field.as_str()));
        let mut projected = BTreeSet::new();
        for derivation in action
            .derive
            .iter()
            .filter(|step| optional_only_derived.contains(step.field.as_str()))
        {
            if let Some(schema) = properties.get_mut(&derivation.field)
                && projected.insert(&derivation.field)
                && !schema_allows_null(schema)
            {
                make_nullable(schema);
            }
        }
    }
    compact_schema_object(&mut input_schema, false, 0);
    input_schema
}

fn make_nullable(schema: &mut JsonValue) {
    if let JsonValue::Object(object) = schema
        && !object.contains_key("enum")
        && !object.contains_key("const")
        && !object.contains_key("anyOf")
        && !object.contains_key("oneOf")
        && !object.contains_key("allOf")
        && let Some(JsonValue::String(kind)) = object.get("type")
    {
        let kind = kind.clone();
        object.insert(
            "type".to_owned(),
            JsonValue::Array(vec![
                JsonValue::String(kind),
                JsonValue::String("null".to_owned()),
            ]),
        );
        return;
    }
    *schema = JsonValue::Object(JsonObject::from([(
        "anyOf".to_owned(),
        JsonValue::Array(vec![
            schema.clone(),
            JsonValue::Object(JsonObject::from([(
                "type".to_owned(),
                JsonValue::String("null".to_owned()),
            )])),
        ]),
    )]));
}

fn program_reads_root(program: &norn_ir::v2::core::CoreProgram, target: &str) -> bool {
    if program.params.iter().any(|param| param.name == target) {
        return true;
    }
    program.read_paths().iter().any(|path| {
        path.alias == target
            || (path.alias == "self" && path.hops.is_empty() && path.property.as_str() == target)
    })
}

fn server_filled<'a>(
    action: &'a ActionRoot,
    extra_server_filled: &'a BTreeSet<String>,
) -> BTreeSet<&'a str> {
    let mut filled: BTreeSet<&'a str> = extra_server_filled.iter().map(String::as_str).collect();
    let mut derived_fields = BTreeSet::new();
    for derivation in &action.derive {
        let field = derivation.field.as_str();
        derived_fields.insert(field);
        if !derivation.input_required && program_reads_root(&derivation.expression, "actor") {
            filled.insert(field);
        }
    }
    for field in derived_fields {
        if action
            .derive
            .iter()
            .filter(|derivation| derivation.field == field)
            .all(|derivation| {
                !derivation.input_required && !program_reads_root(&derivation.expression, "input")
            })
        {
            filled.insert(field);
        }
    }
    filled
}

fn action_meta(action: &ActionRoot) -> Option<JsonObject> {
    let mut meta = action
        .effect_program
        .as_ref()
        .and_then(transition_meta)
        .unwrap_or_default();
    if !action.derive.is_empty() {
        meta.insert(
            INPUT_DERIVATIONS_META_KEY.to_owned(),
            JsonValue::Array(
                action
                    .derive
                    .iter()
                    .map(|derivation| {
                        let expression = norn_ir::runtime::encode(&derivation.expression)
                            .and_then(|value| norn_ir::runtime::decode::<JsonValue>(&value))
                            .unwrap_or(JsonValue::Null);
                        JsonValue::Object(JsonObject::from([
                            (
                                "field".to_owned(),
                                JsonValue::String(derivation.field.clone()),
                            ),
                            ("expression".to_owned(), expression),
                            (
                                "inputRequired".to_owned(),
                                JsonValue::Bool(derivation.input_required),
                            ),
                        ]))
                    })
                    .collect(),
            ),
        );
    }

    (!meta.is_empty()).then_some(meta)
}

fn transition_meta(program: &ActionEffectProgram) -> Option<JsonObject> {
    let ActionEffectProgram::FireTransition {
        object_kind,
        lifecycle,
        transition,
        accept_receipt,
        ..
    } = program
    else {
        return None;
    };
    let string = |value: &str| JsonValue::String(value.to_owned());
    let mut descriptor = JsonValue::Object(
        [
            ("objectKind", string(object_kind)),
            ("lifecycle", string(lifecycle.as_str())),
            ("transition", string(transition.as_str())),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect(),
    );
    if let (Some(binding), JsonValue::Object(fields)) = (accept_receipt, &mut descriptor) {
        fields.insert(
            "acceptReceipt".to_owned(),
            JsonValue::Object(JsonObject::from([
                (
                    "referenceField".to_owned(),
                    string(&binding.reference_field),
                ),
                (
                    "manifestDigest".to_owned(),
                    string(&binding.manifest_digest.0),
                ),
                (
                    "digestProperty".to_owned(),
                    string(binding.digest_property.as_str()),
                ),
                (
                    "resultBindings".to_owned(),
                    JsonValue::Object(
                        binding
                            .result_bindings
                            .iter()
                            .map(|(target, source)| (target.0.clone(), string(source.as_str())))
                            .collect(),
                    ),
                ),
            ])),
        );
    }
    Some(JsonObject::from([(
        TRANSITION_META_KEY.to_owned(),
        descriptor,
    )]))
}

/// Read-only MCP tool descriptor for `norn_check_answerable`, the deterministic
/// pre-flight coverage and epistemic-answerability grader over object types,
/// metrics, dimensions, LCWA/OWA closure modes, `PRIVACY-4` markings, and
/// currency/unit compatibility.
///
/// Caller clearance for `PRIVACY-4` markings is server-filled from the
/// authenticated principal at the host boundary and is never accepted from or
/// self-asserted by the untrusted MCP caller.
#[must_use]
pub fn check_answerable_tool() -> McpTool {
    static CACHED: std::sync::OnceLock<McpTool> = std::sync::OnceLock::new();
    CACHED.get_or_init(build_check_answerable_tool).clone()
}

fn build_check_answerable_tool() -> McpTool {
    McpTool {
        name: CHECK_ANSWERABLE_TOOL_NAME.to_owned(),
        display: norn_ir::action::ToolDisplay {
            title: Some("Check epistemic answerability".to_owned()),
            description: Some(
                "Pre-flight coverage and epistemic-answerability grader over object types, metrics, dimensions, LCWA/OWA closure modes, PRIVACY-4 markings (server-filled clearance from the authenticated principal), and currency/unit compatibility."
                    .to_owned(),
            ),
        },
        input_schema: check_answerable_input_schema(),
        output_schema: Some(check_answerable_output_schema()),
        annotations: Some(McpToolAnnotations {
            title: None,
            effects: norn_ir::action::ToolEffectHints {
                read_only_hint: Some(true),
                destructive_hint: Some(false),
                idempotent_hint: Some(true),
            },
            open_world_hint: Some(false),
        }),
        meta: None,
    }
}

fn check_answerable_input_schema() -> JsonObject {
    let string_array = |description: &str| {
        JsonValue::Object(JsonObject::from([
            ("type".to_owned(), JsonValue::String("array".to_owned())),
            (
                "description".to_owned(),
                JsonValue::String(description.to_owned()),
            ),
            (
                "items".to_owned(),
                JsonValue::Object(JsonObject::from([(
                    "type".to_owned(),
                    JsonValue::String("string".to_owned()),
                )])),
            ),
        ]))
    };

    // Note: `callerClearance` is intentionally excluded from the untrusted
    // caller input schema; hosts must fill `PRIVACY-4` clearance exclusively
    // from the authenticated session principal.
    let input_properties = JsonObject::from([
        (
            "objectTypes".to_owned(),
            string_array("Requested object type names from the effective catalog."),
        ),
        (
            "metrics".to_owned(),
            string_array("Requested metric identifiers from declared metric definitions."),
        ),
        (
            "dimensions".to_owned(),
            string_array(
                "Requested grouping dimensions (property, link.property, or ObjectType.property); grouping by a currency or unit source satisfies unit partitioning.",
            ),
        ),
        (
            "equalityFilters".to_owned(),
            string_array(
                "Dimensions pinned to a single exact value via equality (=); satisfies currency/unit partitioning and is checked for existence, markings, and closure.",
            ),
        ),
        (
            "filterDimensions".to_owned(),
            string_array(
                "Dimensions referenced in non-equality filters (!=, IN, ranges); checked for existence, markings, and closure without satisfying currency/unit partitioning.",
            ),
        ),
        (
            "requireClosedWorld".to_owned(),
            JsonValue::Object(JsonObject::from([
                ("type".to_owned(), JsonValue::String("boolean".to_owned())),
                ("default".to_owned(), JsonValue::Bool(true)),
                (
                    "description".to_owned(),
                    JsonValue::String(
                        "When true, open/stale LCWA slices and unresolved OWA contradictions block answerability."
                            .to_owned(),
                    ),
                ),
            ])),
        ),
    ]);

    JsonObject::from([
        ("type".to_owned(), JsonValue::String("object".to_owned())),
        ("additionalProperties".to_owned(), JsonValue::Bool(false)),
        ("properties".to_owned(), JsonValue::Object(input_properties)),
    ])
}

fn check_answerable_output_schema() -> JsonObject {
    let object_array = || {
        JsonValue::Object(JsonObject::from([
            ("type".to_owned(), JsonValue::String("array".to_owned())),
            (
                "items".to_owned(),
                JsonValue::Object(JsonObject::from([(
                    "type".to_owned(),
                    JsonValue::String("object".to_owned()),
                )])),
            ),
        ]))
    };

    let output_properties = JsonObject::from([
        (
            "format".to_owned(),
            JsonValue::Object(JsonObject::from([
                ("type".to_owned(), JsonValue::String("string".to_owned())),
                (
                    "const".to_owned(),
                    JsonValue::String("norn-checker/answerable@1".to_owned()),
                ),
            ])),
        ),
        (
            "answerable".to_owned(),
            JsonValue::Object(JsonObject::from([(
                "type".to_owned(),
                JsonValue::String("boolean".to_owned()),
            )])),
        ),
        (
            "coverageBps".to_owned(),
            JsonValue::Object(JsonObject::from([
                ("type".to_owned(), JsonValue::String("integer".to_owned())),
                ("minimum".to_owned(), JsonValue::Number(0.0)),
                ("maximum".to_owned(), JsonValue::Number(10_000.0)),
            ])),
        ),
        ("resolved".to_owned(), object_array()),
        ("blockers".to_owned(), object_array()),
    ]);

    JsonObject::from([
        ("type".to_owned(), JsonValue::String("object".to_owned())),
        (
            "required".to_owned(),
            JsonValue::Array(vec![
                JsonValue::String("format".to_owned()),
                JsonValue::String("answerable".to_owned()),
                JsonValue::String("coverageBps".to_owned()),
                JsonValue::String("resolved".to_owned()),
                JsonValue::String("blockers".to_owned()),
            ]),
        ),
        (
            "properties".to_owned(),
            JsonValue::Object(output_properties),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_answerable_tool_is_read_only_closed_and_well_formed() {
        let tool = check_answerable_tool();
        assert_eq!(tool.name, CHECK_ANSWERABLE_TOOL_NAME);
        assert_eq!(
            tool.display.title.as_deref(),
            Some("Check epistemic answerability")
        );
        assert!(tool.display.description.is_some());
        assert_eq!(
            tool.input_schema.get("type").and_then(JsonValue::as_string),
            Some("object")
        );
        assert_eq!(
            tool.input_schema.get("additionalProperties"),
            Some(&JsonValue::Bool(false))
        );
        let props = tool
            .input_schema
            .get("properties")
            .and_then(JsonValue::as_object)
            .expect("input properties");
        for expected in [
            "objectTypes",
            "metrics",
            "dimensions",
            "equalityFilters",
            "filterDimensions",
            "requireClosedWorld",
        ] {
            assert!(
                props.contains_key(expected),
                "missing input property {expected}"
            );
        }
        assert!(
            !props.contains_key("callerClearance"),
            "callerClearance must be server-filled, never caller-supplied"
        );

        let output = tool.output_schema.as_ref().expect("output schema");
        let out_props = output
            .get("properties")
            .and_then(JsonValue::as_object)
            .expect("output properties");
        for expected in [
            "format",
            "answerable",
            "coverageBps",
            "resolved",
            "blockers",
        ] {
            assert!(
                out_props.contains_key(expected),
                "missing output property {expected}"
            );
        }
        assert_eq!(
            out_props
                .get("format")
                .and_then(JsonValue::as_object)
                .and_then(|schema| schema.get("const"))
                .and_then(JsonValue::as_string),
            Some("norn-checker/answerable@1")
        );
        let required = output
            .get("required")
            .and_then(JsonValue::as_array)
            .expect("required output fields");
        assert!(
            required
                .iter()
                .any(|item| item.as_string() == Some("format")),
            "format must be required in output schema"
        );

        let annotations = tool.annotations.expect("annotations");
        assert_eq!(annotations.effects.read_only_hint, Some(true));
        assert_eq!(annotations.effects.destructive_hint, Some(false));
        assert_eq!(annotations.effects.idempotent_hint, Some(true));
        assert_eq!(annotations.open_world_hint, Some(false));
        assert!(tool.meta.is_none());
    }
}
