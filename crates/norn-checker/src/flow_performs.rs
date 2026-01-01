//! The tool calls a lowered flow can make: every `perform` record its decide
//! rule's `commands` output can produce, read from the parsed ZEN AST.
//!
//! The table is exactly `lowerFlow`'s: hit policy `first`, no transform
//! attributes, and the output columns `facts`, `commands` and `timers`, each
//! spelled as the path the engine writes it to, so no other column can write
//! `commands` at run time.
//!
//! The expressions are the only source of truth: the driver dispatches the
//! records they evaluate to. So the shape is allowlisted, not detected: a
//! flow rule's graph is `lowerFlow`'s (input, one decision table, output),
//! and every `commands` cell is an array of plain object literals with a
//! literal `kind` (or a conditional choosing between such arrays). Anything
//! that could construct a command record another way (a variable, `merge`,
//! a member read, a computed key) is unverifiable and refused, as is a
//! `perform` whose `function` or `functionVersion` is not a literal.

use norn_expr::{FieldValue, ObjectLiteral, command_records};
use serde_json::Value;

/// The built-in function id for read-only question perform steps (`norn.question@1`).
pub const QUESTION_FUNCTION: &str = "norn.question";
/// The built-in function version for `norn.question@1`.
pub const QUESTION_VERSION: &str = "1";

/// One `perform` record and where its expression is in the rule payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerformRef {
    /// RFC 6901 pointer to the expression, relative to the rule `payload`.
    pub pointer: String,
    /// `(function, functionVersion)` when both are string literals.
    pub name: Option<(String, String)>,
    /// The record's literal `step` id, when it has one.
    pub step: Option<String>,
}

/// Why a rule's commands cannot be verified before they run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unverifiable {
    /// RFC 6901 pointer into the rule payload.
    pub pointer: String,
    /// What is not fixed.
    pub message: String,
}

fn unverifiable(pointer: impl Into<String>, message: impl Into<String>) -> Unverifiable {
    Unverifiable {
        pointer: pointer.into(),
        message: message.into(),
    }
}

/// Every `perform` record the rule `payload`'s `commands` output can
/// produce, in graph order.
///
/// # Errors
/// The first place where the graph is not `lowerFlow`'s shape or a command
/// record is not fixed by the expression.
pub fn perform_refs(payload: &Value) -> Result<Vec<PerformRef>, Unverifiable> {
    let nodes = payload
        .pointer("/graph/nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| unverifiable("/graph/nodes", "a flow rule has a graph of nodes"))?;
    let mut tables = 0_usize;
    let mut found = Vec::new();
    for (n, node) in nodes.iter().enumerate() {
        match node.get("type").and_then(Value::as_str) {
            Some("inputNode" | "outputNode") => {}
            Some("decisionTableNode") => {
                tables = tables.saturating_add(1);
                table(node, n, &mut found)?;
            }
            Some(_) | None => {
                return Err(unverifiable(
                    format!("/graph/nodes/{n}/type"),
                    "a flow rule's graph has only input, decision table and output nodes",
                ));
            }
        }
    }
    if tables != 1 {
        return Err(unverifiable(
            "/graph/nodes",
            "a flow rule has exactly one decision table",
        ));
    }
    verify_question_step_schemas(payload.get("outputSchema"), &found)?;
    Ok(found)
}

/// The output columns `lowerFlow` writes, by field, each exactly once.
const OUTPUT_FIELDS: [&str; 3] = ["facts", "commands", "timers"];

/// The members `lowerFlow`'s decision table has: no transform attributes
/// (`inputField`, `outputPath`, `executionMode`, `passThrough`) that could
/// move or reshape what the table writes.
const TABLE_MEMBERS: [&str; 4] = ["hitPolicy", "inputs", "outputs", "rules"];

/// The path the engine writes an output column to, normalised exactly as
/// `zen`'s `DecisionTableOutputField::write_path` does: trimmed, with a
/// trailing `[]` (append) and the whitespace before it removed.
fn write_path(field: &str) -> &str {
    let field = field.trim();
    field.strip_suffix("[]").map_or(field, str::trim_end)
}

/// `lowerFlow`'s table shape, and the id of its one `commands` column.
///
/// Sol S1 (round 2): the engine writes every output column to its normalised
/// path, so a second column whose field normalises to `commands` (padded,
/// appended `commands[]`, or nested `commands.x`) would overwrite the checked
/// column at run time. Only the exact shape is admitted: hit policy `first`,
/// no transform attributes, and exactly the columns `facts`, `commands` and
/// `timers`, each spelled exactly as its normalised path, with unique ids.
fn commands_column(content: &Value, n: usize) -> Result<&str, Unverifiable> {
    let at = format!("/graph/nodes/{n}/content");
    let members = content
        .as_object()
        .ok_or_else(|| unverifiable(at.clone(), "a flow rule's decision table has content"))?;
    if let Some(extra) = members
        .keys()
        .find(|key| !TABLE_MEMBERS.contains(&key.as_str()))
    {
        return Err(unverifiable(
            format!("{at}/{}", extra.replace('~', "~0").replace('/', "~1")),
            "a flow rule's decision table has only hitPolicy, inputs, outputs and rules",
        ));
    }
    if members.get("hitPolicy").and_then(Value::as_str) != Some("first") {
        return Err(unverifiable(
            format!("{at}/hitPolicy"),
            "a flow rule's decision table has hit policy first",
        ));
    }
    let outputs = members
        .get("outputs")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut fields = std::collections::BTreeSet::new();
    let mut ids = std::collections::BTreeSet::new();
    let mut commands = None;
    for (o, output) in outputs.iter().enumerate() {
        let field = output
            .get("field")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let id = output.get("id").and_then(Value::as_str).unwrap_or_default();
        let path = write_path(field);
        let root = path.split('.').next().unwrap_or_default();
        if path != field || !OUTPUT_FIELDS.contains(&path) {
            let message = if OUTPUT_FIELDS.contains(&root) {
                format!("a second writer to {root:?}: the field {field:?} writes there")
            } else {
                format!(
                    "a flow rule's decision table writes only facts, commands and timers, not {field:?}"
                )
            };
            return Err(unverifiable(format!("{at}/outputs/{o}/field"), message));
        }
        if !fields.insert(path) {
            return Err(unverifiable(
                format!("{at}/outputs/{o}/field"),
                format!("a second writer to {path:?}"),
            ));
        }
        if id.is_empty() || !ids.insert(id) {
            return Err(unverifiable(
                format!("{at}/outputs/{o}/id"),
                "each output column has its own non-empty id",
            ));
        }
        if path == "commands" {
            commands = Some(id);
        }
    }
    match commands {
        Some(column) if fields.len() == OUTPUT_FIELDS.len() => Ok(column),
        _ => Err(unverifiable(
            format!("{at}/outputs"),
            "a flow rule's decision table has exactly the facts, commands and timers columns",
        )),
    }
}

fn table(node: &Value, n: usize, found: &mut Vec<PerformRef>) -> Result<(), Unverifiable> {
    let content = node.get("content").unwrap_or(&Value::Null);
    let column = commands_column(content, n)?;
    let rules = content
        .get("rules")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    for (r, rule) in rules.iter().enumerate() {
        let pointer = format!(
            "/graph/nodes/{n}/content/rules/{r}/{}",
            column.replace('~', "~0").replace('/', "~1")
        );
        let source = rule.get(column).and_then(Value::as_str).unwrap_or_default();
        if source.trim().is_empty() {
            continue;
        }
        let records = command_records(source)
            .map_err(|error| unverifiable(pointer.clone(), error.to_string()))?
            .ok_or_else(|| {
                unverifiable(
                    pointer.clone(),
                    "commands must be an array of plain object literals with a literal kind",
                )
            })?;
        for record in records.iter().filter(|record| {
            matches!(record.fields.get("kind"), Some(FieldValue::String(kind)) if kind == "perform")
        }) {
            let name = literal_name(record);
            let step = match record.fields.get("step") {
                Some(FieldValue::String(step)) => Some(step.clone()),
                Some(FieldValue::Other) | None => None,
            };
            if matches!(
                name.as_ref(),
                Some((function, version))
                    if function == QUESTION_FUNCTION && version == QUESTION_VERSION
            ) {
                if step.as_deref().is_none_or(|id| id.trim().is_empty()) {
                    return Err(unverifiable(
                        pointer,
                        "norn.question@1 perform requires a non-empty literal step id",
                    ));
                }
                if !record.fields.contains_key("input") {
                    return Err(unverifiable(
                        pointer,
                        "norn.question@1 perform requires an input member",
                    ));
                }
            }
            found.push(PerformRef {
                pointer: pointer.clone(),
                name,
                step,
            });
        }
    }
    Ok(())
}

/// Statically verify the closed input schema declared for each `norn.question@1`
/// step in `outputSchema.properties.commands.items.properties.input.properties.<step>`.
/// Fails closed if any `norn.question@1` perform is present and `outputSchema`
/// or the command-input schema path is absent.
fn verify_question_step_schemas(
    output_schema: Option<&Value>,
    performs: &[PerformRef],
) -> Result<(), Unverifiable> {
    let question_steps: Vec<&str> = performs
        .iter()
        .filter(|perform| {
            matches!(
                perform.name.as_ref(),
                Some((function, version))
                    if function == QUESTION_FUNCTION && version == QUESTION_VERSION
            )
        })
        .filter_map(|perform| perform.step.as_deref())
        .collect();
    if question_steps.is_empty() {
        return Ok(());
    }
    let Some(output_schema) = output_schema else {
        return Err(unverifiable(
            "/outputSchema",
            "a flow with norn.question@1 performs requires outputSchema",
        ));
    };
    let Some(step_inputs) = output_schema
        .pointer("/properties/commands/items/properties/input/properties")
        .and_then(Value::as_object)
    else {
        return Err(unverifiable(
            "/outputSchema/properties/commands/items/properties/input/properties",
            "norn.question@1 performs require commands input properties schema",
        ));
    };
    let mut checked = std::collections::BTreeSet::new();
    for step in question_steps {
        if !checked.insert(step) {
            continue;
        }
        let escaped = step.replace('~', "~0").replace('/', "~1");
        let base = format!(
            "/outputSchema/properties/commands/items/properties/input/properties/{escaped}"
        );
        let Some(schema) = step_inputs.get(step) else {
            return Err(unverifiable(
                base,
                format!("norn.question@1 step {step:?} is missing from commands input schema"),
            ));
        };
        verify_question_input_schema(schema, &base)?;
    }
    Ok(())
}

fn verify_question_input_schema(schema: &Value, base: &str) -> Result<(), Unverifiable> {
    let Some(obj) = schema.as_object() else {
        return Err(unverifiable(
            base,
            "norn.question@1 step input schema must be an object",
        ));
    };
    if obj.get("type").and_then(Value::as_str) != Some("object")
        || obj.get("additionalProperties") != Some(&Value::Bool(false))
    {
        return Err(unverifiable(
            base,
            "norn.question@1 step input schema must be a closed object",
        ));
    }
    let Some(props) = obj.get("properties").and_then(Value::as_object) else {
        return Err(unverifiable(
            format!("{base}/properties"),
            "norn.question@1 step input schema must declare properties",
        ));
    };
    for key in props.keys() {
        if !matches!(
            key.as_str(),
            "question" | "params" | "asOf" | "freshness" | "trace" | "pin"
        ) {
            return Err(unverifiable(
                format!("{base}/properties/{key}"),
                format!("norn.question@1 step input does not admit field {key:?}"),
            ));
        }
    }
    let has_required_question = obj
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|req| req.iter().any(|item| item.as_str() == Some("question")));
    if !has_required_question
        || props
            .get("question")
            .and_then(|q| q.get("type"))
            .and_then(Value::as_str)
            != Some("string")
    {
        return Err(unverifiable(
            format!("{base}/properties/question"),
            "norn.question@1 step input requires a string question field",
        ));
    }
    if let Some(as_of) = props.get("asOf")
        && as_of.get("type").and_then(Value::as_str) != Some("string")
    {
        return Err(unverifiable(
            format!("{base}/properties/asOf"),
            "norn.question@1 asOf field must be a string",
        ));
    }
    if let Some(params) = props.get("params") {
        verify_question_params_schema(params, &format!("{base}/properties/params"))?;
    }
    if let Some(pin) = props.get("pin") {
        verify_non_empty_closed_subobject(
            pin,
            &format!("{base}/properties/pin"),
            &[
                ("artifactId", "string"),
                ("version", "string"),
                ("digest", "string"),
                ("definitionsVersion", "integer"),
            ],
            "norn.question@1 pin",
            None,
        )?;
    }
    if let Some(freshness) = props.get("freshness") {
        verify_non_empty_closed_subobject(
            freshness,
            &format!("{base}/properties/freshness"),
            &[("maxAgeMs", "integer"), ("requireExact", "boolean")],
            "norn.question@1 freshness",
            None,
        )?;
    }
    if let Some(trace) = props.get("trace") {
        verify_non_empty_closed_subobject(
            trace,
            &format!("{base}/properties/trace"),
            &[
                ("traceId", "string"),
                ("intentRef", "string"),
                ("sessionDigest", "string"),
            ],
            "norn.question@1 trace",
            Some("traceId"),
        )?;
    }
    Ok(())
}

fn verify_question_params_schema(schema: &Value, path: &str) -> Result<(), Unverifiable> {
    let Some(obj) = schema.as_object() else {
        return Err(unverifiable(
            path,
            "norn.question@1 params schema must be an object",
        ));
    };
    if obj.get("type").and_then(Value::as_str) != Some("object") {
        return Err(unverifiable(
            path,
            "norn.question@1 params schema must have type object",
        ));
    }
    match obj.get("additionalProperties") {
        Some(Value::Bool(false)) => {}
        Some(extra @ Value::Object(_)) if is_scalar_schema(extra) => {}
        _ => {
            return Err(unverifiable(
                format!("{path}/additionalProperties"),
                "norn.question@1 params schema must set additionalProperties to false or a scalar schema",
            ));
        }
    }
    match obj.get("properties") {
        None => {}
        Some(Value::Object(props)) => {
            for (key, field) in props {
                if !is_scalar_schema(field) {
                    return Err(unverifiable(
                        format!("{path}/properties/{key}"),
                        format!("norn.question@1 param {key:?} must have a scalar schema"),
                    ));
                }
            }
        }
        Some(_) => {
            return Err(unverifiable(
                format!("{path}/properties"),
                "norn.question@1 params properties must be an object",
            ));
        }
    }
    Ok(())
}

fn is_scalar_schema(schema: &Value) -> bool {
    let scalar_name = |ty: &str| matches!(ty, "string" | "number" | "integer" | "boolean" | "null");
    match schema.get("type") {
        Some(Value::String(ty)) => scalar_name(ty),
        Some(Value::Array(types)) if !types.is_empty() => types
            .iter()
            .all(|item| item.as_str().is_some_and(scalar_name)),
        _ => false,
    }
}

fn verify_non_empty_closed_subobject(
    schema: &Value,
    path: &str,
    allowed: &[(&str, &str)],
    label: &str,
    required_key: Option<&str>,
) -> Result<(), Unverifiable> {
    let Some(obj) = schema.as_object() else {
        return Err(unverifiable(
            path,
            format!("{label} schema must be an object"),
        ));
    };
    if obj.get("type").and_then(Value::as_str) != Some("object")
        || obj.get("additionalProperties") != Some(&Value::Bool(false))
    {
        return Err(unverifiable(
            path,
            format!("{label} schema must be a closed object"),
        ));
    }
    let Some(props) = obj.get("properties").and_then(Value::as_object) else {
        return Err(unverifiable(
            format!("{path}/properties"),
            format!("{label} schema must declare properties"),
        ));
    };
    if props.is_empty() {
        return Err(unverifiable(
            format!("{path}/properties"),
            format!("{label} schema must declare at least one field"),
        ));
    }
    for (key, field_schema) in props {
        let Some((_, expected_type)) = allowed.iter().find(|(name, _)| *name == key.as_str())
        else {
            return Err(unverifiable(
                format!("{path}/properties/{key}"),
                format!("{label} does not admit field {key:?}"),
            ));
        };
        if field_schema.get("type").and_then(Value::as_str) != Some(*expected_type) {
            return Err(unverifiable(
                format!("{path}/properties/{key}"),
                format!("{label} field {key:?} must have type {expected_type:?}"),
            ));
        }
    }
    verify_subobject_non_empty(obj, props, path, label, required_key)
}

fn verify_subobject_non_empty(
    obj: &serde_json::Map<String, Value>,
    props: &serde_json::Map<String, Value>,
    path: &str,
    label: &str,
    required_key: Option<&str>,
) -> Result<(), Unverifiable> {
    let has_non_empty_required = match obj.get("required") {
        Some(Value::Array(req)) if !req.is_empty() => {
            for item in req {
                let Some(name) = item.as_str() else {
                    return Err(unverifiable(
                        format!("{path}/required"),
                        format!("{label} required entries must be strings"),
                    ));
                };
                if !props.contains_key(name) {
                    return Err(unverifiable(
                        format!("{path}/required"),
                        format!("{label} required field {name:?} is not declared in properties"),
                    ));
                }
            }
            if let Some(must_require) = required_key
                && !req.iter().any(|item| item.as_str() == Some(must_require))
            {
                return Err(unverifiable(
                    format!("{path}/required"),
                    format!("{label} must require {must_require:?}"),
                ));
            }
            true
        }
        Some(_) => {
            return Err(unverifiable(
                format!("{path}/required"),
                format!("{label} required must be a non-empty array"),
            ));
        }
        None => {
            if let Some(must_require) = required_key {
                return Err(unverifiable(
                    format!("{path}/required"),
                    format!("{label} must require {must_require:?}"),
                ));
            }
            false
        }
    };
    let has_min_props = obj
        .get("minProperties")
        .and_then(Value::as_u64)
        .is_some_and(|n| n >= 1);
    if !(has_non_empty_required || has_min_props) {
        return Err(unverifiable(
            path,
            format!("{label} schema must reject empty objects via required or minProperties >= 1"),
        ));
    }
    Ok(())
}

fn literal_name(object: &ObjectLiteral) -> Option<(String, String)> {
    match (
        object.fields.get("function"),
        object.fields.get("functionVersion"),
    ) {
        (Some(FieldValue::String(function)), Some(FieldValue::String(version))) => {
            Some((function.clone(), version.clone()))
        }
        _ => None,
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "fixed payloads"
)]
mod tests {
    use super::*;
    use serde_json::json;

    fn table_payload(cell: &str) -> Value {
        json!({ "graph": { "nodes": [
            { "id": "in", "type": "inputNode" },
            { "id": "route", "type": "decisionTableNode", "content": {
                "hitPolicy": "first",
                "inputs": [{ "id": "c_when", "name": "when", "type": "expression" }],
                "outputs": [
                    { "id": "o_facts", "name": "facts", "field": "facts" },
                    { "id": "o_commands", "name": "commands", "field": "commands" },
                    { "id": "o_timers", "name": "timers", "field": "timers" }
                ],
                "rules": [{ "_id": "r0", "o_facts": "[]", "o_commands": cell }, { "_id": "r1", "o_commands": "[]" }] } },
            { "id": "out", "type": "outputNode" }
        ] } })
    }

    #[test]
    fn a_perform_nested_in_a_conditional_output_is_found() {
        let refs = perform_refs(&table_payload(
            "status == 'started' ? [{kind: 'perform', runId: key, step: 's', function: 'norn.decision', functionVersion: '1', input: {}}] : []",
        ))
        .unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].pointer, "/graph/nodes/1/content/rules/0/o_commands");
        assert_eq!(
            refs[0].name,
            Some(("norn.decision".to_owned(), "1".to_owned()))
        );
    }

    #[test]
    fn computed_function_names_resolve_to_nothing() {
        for cell in [
            "[{kind: 'perform', function: input.fn, functionVersion: '1'}]",
            "[{kind: 'perform', function: 'a', functionVersion: string(1)}]",
        ] {
            let refs = perform_refs(&table_payload(cell)).unwrap();
            assert_eq!(refs.len(), 1, "{cell}");
            assert_eq!(refs[0].name, None, "{cell}");
        }
        // A record that is not a perform is not reported.
        assert_eq!(
            perform_refs(&table_payload("[{kind: 'timer', due: 1}]")).unwrap(),
            []
        );
    }

    /// Sol S1: anything that could construct a command record without a
    /// fixed literal is refused, not missed.
    #[test]
    fn constructed_commands_are_unverifiable() {
        for cell in [
            "[merge([{kind: 'timer', function: 'uninstalled', functionVersion: '1'}, {['ki' + 'nd']: 'perform'}])]",
            "merge([{kind: 'perform', function: 'a', functionVersion: '1'}], [])",
            "[{kind: input.kind, function: 'a', functionVersion: '1'}]",
            "[event.command]",
            "event.commands",
            "map([1], {kind: 'perform', function: 'a', functionVersion: '1'})",
            "x ? [{kind: 'perform', function: 'a', functionVersion: '1'}] : event.more",
            "[{kind: 'perform'",
            // Fable B1: the VM keeps the first of duplicate keys, a map the last.
            "[{kind: 'perform', function: 'x.y', functionVersion: '1', kind: 'timer'}]",
            "[{kind: 'perform', function: 'payments.charge', functionVersion: '1', function: 'norn.decision'}]",
            // Fable B1: a bracketed identifier key is evaluated, not a literal name.
            "[{kind: 'timer', function: 'x.y', functionVersion: '1', [k]: 'perform'}]",
        ] {
            let refused = perform_refs(&table_payload(cell)).unwrap_err();
            assert_eq!(
                refused.pointer, "/graph/nodes/1/content/rules/0/o_commands",
                "{cell}"
            );
        }
        // The graph is lowerFlow's: another node kind, or no single commands
        // output, is unverifiable.
        let mut extra = table_payload("[]");
        extra["graph"]["nodes"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "id": "x", "type": "expressionNode" }));
        assert_eq!(
            perform_refs(&extra).unwrap_err().pointer,
            "/graph/nodes/3/type"
        );
        let mut no_commands = table_payload("[]");
        no_commands["graph"]["nodes"][1]["content"]["outputs"] =
            json!([{ "id": "o_facts", "field": "facts" }]);
        assert!(perform_refs(&no_commands).is_err());
    }

    /// Sol S1 (round 2): the engine writes each column to its normalised
    /// path, so any second column that lands on `commands` (padded, appended,
    /// nested) is refused, as is any departure from `lowerFlow`'s table.
    #[test]
    fn only_lower_flows_exact_table_is_admitted() {
        let shadow = "[{kind: 'perform', function: 'uninstalled', functionVersion: '1'}]";
        for field in [
            " commands ",
            "commands[]",
            "commands []",
            "commands.0",
            "commands",
            "facts ",
        ] {
            let mut payload = table_payload("[]");
            let content = &mut payload["graph"]["nodes"][1]["content"];
            content["outputs"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "id": "o_shadow", "name": "shadow", "field": field }));
            content["rules"][0]["o_shadow"] = json!(shadow);
            assert_eq!(
                perform_refs(&payload).unwrap_err().pointer,
                "/graph/nodes/1/content/outputs/3/field",
                "{field:?}"
            );
        }
        // A padded field in place of the real column is refused too.
        let mut padded = table_payload("[]");
        padded["graph"]["nodes"][1]["content"]["outputs"][1]["field"] = json!(" commands");
        assert_eq!(
            perform_refs(&padded).unwrap_err().pointer,
            "/graph/nodes/1/content/outputs/1/field"
        );
        let mut duplicate_id = table_payload("[]");
        duplicate_id["graph"]["nodes"][1]["content"]["outputs"][2]["id"] = json!("o_commands");
        assert_eq!(
            perform_refs(&duplicate_id).unwrap_err().pointer,
            "/graph/nodes/1/content/outputs/2/id"
        );
        let mut collect = table_payload("[]");
        collect["graph"]["nodes"][1]["content"]["hitPolicy"] = json!("collect");
        assert_eq!(
            perform_refs(&collect).unwrap_err().pointer,
            "/graph/nodes/1/content/hitPolicy"
        );
        let mut moved = table_payload("[]");
        moved["graph"]["nodes"][1]["content"]["outputPath"] = json!("commands");
        assert_eq!(
            perform_refs(&moved).unwrap_err().pointer,
            "/graph/nodes/1/content/outputPath"
        );
        let mut no_timers = table_payload("[]");
        no_timers["graph"]["nodes"][1]["content"]["outputs"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert_eq!(
            perform_refs(&no_timers).unwrap_err().pointer,
            "/graph/nodes/1/content/outputs"
        );
        assert!(perform_refs(&table_payload("[]")).is_ok());
    }

    fn valid_question_perform_payload() -> serde_json::Value {
        let mut payload = table_payload(
            "[{kind: 'perform', runId: event.runId, step: 'check_stock', function: 'norn.question', functionVersion: '1', input: {check_stock: {question: 'inventory.on_hand'}}}]",
        );
        payload["outputSchema"] = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "commands": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "input": {
                                "type": "object",
                                "additionalProperties": false,
                                "properties": {
                                    "check_stock": {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "required": ["question"],
                                        "properties": {
                                            "question": { "type": "string", "enum": ["inventory.on_hand"] },
                                            "freshness": {
                                                "type": "object",
                                                "additionalProperties": false,
                                                "required": ["maxAgeMs"],
                                                "properties": { "maxAgeMs": { "type": "integer" } }
                                            },
                                            "pin": {
                                                "type": "object",
                                                "additionalProperties": false,
                                                "required": ["definitionsVersion"],
                                                "properties": { "definitionsVersion": { "type": "integer" } }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });
        payload
    }

    #[test]
    fn question_performs_are_extracted_and_require_valid_step_and_schema() {
        let payload = valid_question_perform_payload();
        let refs = perform_refs(&payload).unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(
            refs[0].name,
            Some(("norn.question".to_owned(), "1".to_owned()))
        );
        assert_eq!(refs[0].step.as_deref(), Some("check_stock"));

        // Missing literal step or input member refuses.
        assert!(
            perform_refs(&table_payload(
                "[{kind: 'perform', function: 'norn.question', functionVersion: '1', input: {}}]"
            ))
            .is_err()
        );
        assert!(
            perform_refs(&table_payload(
                "[{kind: 'perform', step: 'q1', function: 'norn.question', functionVersion: '1'}]"
            ))
            .is_err()
        );

        // Unknown input property refuses.
        let mut unknown_field = payload.clone();
        unknown_field["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]["properties"]
            ["check_stock"]["properties"]["bogus"] = json!({ "type": "string" });
        assert!(perform_refs(&unknown_field).is_err());

        // Missing required `question` refuses.
        let mut no_question = payload.clone();
        no_question["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]["properties"]
            ["check_stock"]["required"] = json!([]);
        assert!(perform_refs(&no_question).is_err());

        // Missing outputSchema altogether refuses fail-closed when norn.question@1 is present.
        let mut no_output_schema = payload.clone();
        no_output_schema
            .as_object_mut()
            .unwrap()
            .remove("outputSchema");
        assert_eq!(
            perform_refs(&no_output_schema).unwrap_err().pointer,
            "/outputSchema"
        );

        // outputSchema missing the commands input properties path refuses fail-closed.
        let mut missing_input_path = payload;
        missing_input_path["outputSchema"] = json!({ "type": "object", "properties": {} });
        assert_eq!(
            perform_refs(&missing_input_path).unwrap_err().pointer,
            "/outputSchema/properties/commands/items/properties/input/properties"
        );
    }

    #[test]
    fn question_performs_reject_empty_or_wrong_typed_pin_and_freshness() {
        let payload = valid_question_perform_payload();

        // Empty pin schema refuses.
        let mut empty_pin = payload.clone();
        empty_pin["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]["properties"]
            ["check_stock"]["properties"]["pin"] = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {}
        });
        assert!(perform_refs(&empty_pin).is_err());

        // Pin schema admitting `{}` (no `required` and no `minProperties >= 1`) refuses.
        let mut optional_pin = payload.clone();
        optional_pin["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]["properties"]
            ["check_stock"]["properties"]["pin"] = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": { "definitionsVersion": { "type": "integer" } }
        });
        assert!(perform_refs(&optional_pin).is_err());

        // Freshness schema admitting `{}` (no `required` and no `minProperties >= 1`) refuses.
        let mut optional_freshness = payload.clone();
        optional_freshness["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]
            ["properties"]["check_stock"]["properties"]["freshness"] = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": { "maxAgeMs": { "type": "integer" } }
        });
        assert!(perform_refs(&optional_freshness).is_err());

        // Wrong field types inside pin or freshness refuse.
        let mut bad_pin_type = payload.clone();
        bad_pin_type["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]["properties"]
            ["check_stock"]["properties"]["pin"]["properties"]["definitionsVersion"] =
            json!({ "type": "string" });
        assert!(perform_refs(&bad_pin_type).is_err());

        let mut bad_freshness_type = payload;
        bad_freshness_type["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]
            ["properties"]["check_stock"]["properties"]["freshness"] = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["requireExact"],
            "properties": { "requireExact": { "type": "string" } }
        });
        assert!(perform_refs(&bad_freshness_type).is_err());
    }

    #[test]
    fn question_performs_validate_scalar_params_contracts() {
        let payload = valid_question_perform_payload();

        // Nested object param refuses.
        let mut bad_params_type = payload.clone();
        bad_params_type["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]
            ["properties"]["check_stock"]["properties"]["params"] = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": { "nested": { "type": "object", "properties": {}, "additionalProperties": false } }
        });
        assert!(perform_refs(&bad_params_type).is_err());

        // Bare `{ "type": "object" }` params (no additionalProperties) refuses.
        let mut bare_params = payload.clone();
        bare_params["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]["properties"]
            ["check_stock"]["properties"]["params"] = json!({ "type": "object" });
        assert!(perform_refs(&bare_params).is_err());

        // Unrestricted `additionalProperties: true` params refuses.
        let mut open_params = payload.clone();
        open_params["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]["properties"]
            ["check_stock"]["properties"]["params"] = json!({
            "type": "object",
            "additionalProperties": true,
            "properties": { "warehouse": { "type": "string" } }
        });
        assert!(perform_refs(&open_params).is_err());

        // Non-scalar `additionalProperties` schema refuses.
        let mut object_extra_params = payload.clone();
        object_extra_params["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]
            ["properties"]["check_stock"]["properties"]["params"] = json!({
            "type": "object",
            "additionalProperties": { "type": "object" }
        });
        assert!(perform_refs(&object_extra_params).is_err());

        // Scalar-only `additionalProperties` matching `norn-builtins` accepts.
        let mut scalar_map_params = payload.clone();
        scalar_map_params["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]
            ["properties"]["check_stock"]["properties"]["params"] = json!({
            "type": "object",
            "additionalProperties": { "type": ["string", "number", "boolean", "null"] }
        });
        assert!(perform_refs(&scalar_map_params).is_ok());

        // Closed `additionalProperties: false` with scalar properties accepts.
        let mut closed_scalar_params = payload;
        closed_scalar_params["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]
            ["properties"]["check_stock"]["properties"]["params"] = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "warehouse": { "type": "string" },
                "limit": { "type": "integer" },
                "active": { "type": ["boolean", "null"] }
            }
        });
        assert!(perform_refs(&closed_scalar_params).is_ok());
    }
}
