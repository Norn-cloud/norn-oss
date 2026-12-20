use std::collections::BTreeMap;

use norn_ir::{ArtifactEnvelope, ArtifactPayload};
use serde_json::{Map, Value};

use crate::Diagnostic;

pub const TOOL_EFFECT_EXTENSION: &str = "norn.tool_effect/1";
pub const EFFECT_INVALID: &str = "connector.effect.invalid";
pub const EFFECT_QUERY_CONTRACT: &str = "connector.effect.query_contract";
pub const EFFECT_NO_DEDUP_CONTRACT: &str = "connector.effect.no_dedup_contract";
pub const EFFECT_KEY_NOT_INPUT: &str = "connector.effect.key_not_input";
pub const EFFECT_KEY_FIXED: &str = "connector.effect.key_fixed";
pub const EFFECT_RECONCILE_NOT_QUERY: &str = "connector.effect.reconcile_not_query";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Query,
    Command {
        provider_key: Option<String>,
        reconcile: Option<String>,
    },
}

impl Effect {
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::Command { .. } => "command",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectRefusal {
    pub code: &'static str,
    pub pointer: String,
    pub message: String,
}

fn refusal(code: &'static str, pointer: &str, message: impl Into<String>) -> EffectRefusal {
    EffectRefusal {
        code,
        pointer: pointer.to_owned(),
        message: message.into(),
    }
}

fn name_field(
    effect: &Map<String, Value>,
    key: &str,
    refusals: &mut Vec<EffectRefusal>,
) -> Option<String> {
    match effect.get(key) {
        None => None,
        Some(Value::String(name)) if !name.trim().is_empty() => Some(name.clone()),
        Some(_) => {
            refusals.push(refusal(
                EFFECT_INVALID,
                &format!("/effect/{key}"),
                format!("{key} must be a non-blank string."),
            ));
            None
        }
    }
}

pub fn check_effect(
    effect: &Value,
    input_schema: &Value,
    input_mapping: &Value,
) -> Result<Effect, Vec<EffectRefusal>> {
    let Some(obj) = effect.as_object() else {
        return Err(vec![refusal(
            EFFECT_INVALID,
            "/effect",
            "effect must be an object.",
        )]);
    };
    let mut refusals = Vec::new();
    match obj.get("kind").and_then(Value::as_str) {
        Some("query") => {
            if obj.contains_key("providerKey") || obj.contains_key("reconcile") {
                refusals.push(refusal(
                    EFFECT_QUERY_CONTRACT,
                    "/effect",
                    "query cannot declare dedup contract.",
                ));
            }
            if refusals.is_empty() {
                Ok(Effect::Query)
            } else {
                Err(refusals)
            }
        }
        Some("command") => {
            let provider_key = name_field(obj, "providerKey", &mut refusals);
            let reconcile = name_field(obj, "reconcile", &mut refusals);
            if !obj.contains_key("providerKey") && !obj.contains_key("reconcile") {
                refusals.push(refusal(
                    EFFECT_NO_DEDUP_CONTRACT,
                    "/effect",
                    "command needs providerKey or reconcile.",
                ));
            }
            if let Some(field) = &provider_key {
                let prop = input_schema
                    .get("properties")
                    .and_then(Value::as_object)
                    .and_then(|p| p.get(field));
                if prop.and_then(|p| p.get("type")).and_then(Value::as_str) != Some("string") {
                    refusals.push(refusal(
                        EFFECT_KEY_NOT_INPUT,
                        "/effect/providerKey",
                        format!("{field} must be a string input."),
                    ));
                }
                if input_mapping
                    .as_object()
                    .is_some_and(|m| m.contains_key(field))
                {
                    refusals.push(refusal(
                        EFFECT_KEY_FIXED,
                        "/effect/providerKey",
                        format!("{field} is fixed by binding."),
                    ));
                }
            }
            if refusals.is_empty() {
                Ok(Effect::Command {
                    provider_key,
                    reconcile,
                })
            } else {
                Err(refusals)
            }
        }
        _ => Err(vec![refusal(
            EFFECT_INVALID,
            "/effect/kind",
            "kind must be query or command.",
        )]),
    }
}

pub fn check_reconcile(reconcile: &str, target: Option<&Effect>) -> Result<(), EffectRefusal> {
    match target {
        Some(Effect::Query) => Ok(()),
        _ => Err(refusal(
            EFFECT_RECONCILE_NOT_QUERY,
            "/effect/reconcile",
            format!("{reconcile} is not a query binding."),
        )),
    }
}

fn connector_bindings(
    artifact: &ArtifactEnvelope,
) -> Result<BTreeMap<String, Effect>, EffectRefusal> {
    let ArtifactPayload::Connector(payload) = &artifact.payload else {
        return Ok(BTreeMap::new());
    };
    let Some(raw) = payload
        .0
        .get("extensions")
        .and_then(norn_ir::JsonValue::as_object)
        .and_then(|extensions| extensions.get(TOOL_EFFECT_EXTENSION))
    else {
        return Ok(BTreeMap::new());
    };
    let value = serde_json::to_value(raw)
        .map_err(|_error| refusal(EFFECT_INVALID, "", "invalid connector effects"))?;
    parse_bindings(&value)
}

fn parse_bindings(value: &Value) -> Result<BTreeMap<String, Effect>, EffectRefusal> {
    let mut effects = BTreeMap::new();
    let mut reconciles = Vec::new();
    let mut admit = |id: &str, entry: &Value, pointer: String| {
        if id.trim().is_empty()
            || effects.contains_key(id)
            || entry
                .get("id")
                .is_some_and(|declared| declared.as_str() != Some(id))
        {
            return Err(refusal(
                EFFECT_INVALID,
                &pointer,
                "binding needs a unique, matching id",
            ));
        }
        let mapping = match (entry.get("inputMapping"), entry.get("fixedInputs")) {
            (Some(inputs), None) | (None, Some(inputs)) if inputs.is_object() => inputs,
            (None, None) => &Value::Null,
            _ => {
                return Err(refusal(
                    EFFECT_INVALID,
                    &pointer,
                    "invalid binding input mapping",
                ));
            }
        };
        let effect = check_effect(
            entry.get("effect").unwrap_or(entry),
            entry.get("inputSchema").unwrap_or(&Value::Null),
            mapping,
        )
        .map_err(|errors| {
            let mut error = errors
                .into_iter()
                .next()
                .unwrap_or_else(|| refusal(EFFECT_INVALID, "", "invalid binding"));
            error.pointer.insert_str(0, &pointer);
            error
        })?;
        if let Effect::Command {
            reconcile: Some(query),
            ..
        } = &effect
        {
            reconciles.push((query.clone(), pointer));
        }
        effects.insert(id.to_owned(), effect);
        Ok(())
    };
    let (bindings, prefix) = value
        .get("bindings")
        .map_or((value, ""), |bindings| (bindings, "/bindings"));
    match bindings {
        Value::Array(entries) if !prefix.is_empty() => {
            for (index, entry) in entries.iter().enumerate() {
                let id = entry.get("id").and_then(Value::as_str).unwrap_or_default();
                admit(id, entry, format!("{prefix}/{index}"))?;
            }
        }
        Value::Object(entries) => {
            for (id, entry) in entries {
                let escaped = id.replace('~', "~0").replace('/', "~1");
                admit(id, entry, format!("{prefix}/{escaped}"))?;
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            return Err(refusal(
                EFFECT_INVALID,
                prefix,
                "bindings must be an array or object",
            ));
        }
    }
    for (query, pointer) in reconciles {
        check_reconcile(&query, effects.get(&query)).map_err(|mut error| {
            error.pointer.insert_str(0, &pointer);
            error
        })?;
    }
    Ok(effects)
}

pub(crate) fn admitted_bindings(artifact: &ArtifactEnvelope) -> BTreeMap<String, Effect> {
    connector_bindings(artifact).unwrap_or_default()
}

pub(crate) fn check_artifact_set(artifacts: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    artifacts
        .iter()
        .filter_map(|artifact| {
            let error = connector_bindings(artifact).err()?;
            Some(Diagnostic::artifact_error(
                error.code,
                error.message,
                artifact,
                format!("/payload/extensions/norn.tool_effect~11{}", error.pointer),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{EFFECT_INVALID, EFFECT_KEY_FIXED, EFFECT_RECONCILE_NOT_QUERY, parse_bindings};
    use serde_json::json;

    #[test]
    fn connector_effects_require_unique_commands_and_read_only_reconciliation() {
        let command = json!({"id":"send","effect":{"kind":"command","reconcile":"lookup"}});
        let lookup = json!({"id":"lookup","effect":{"kind":"query"}});
        let array = parse_bindings(&json!({"bindings":[command,lookup]}));
        assert!(array.is_ok());
        assert_eq!(
            array,
            parse_bindings(&json!({"bindings":{"send":command,"lookup":lookup}}))
        );
        for (invalid, code) in [
            (json!([command]), EFFECT_RECONCILE_NOT_QUERY),
            (json!([command, lookup, lookup]), EFFECT_INVALID),
            (
                json!([{"id":"lookup","effect":{"kind":"command","reconcile":"lookup"}}]),
                EFFECT_RECONCILE_NOT_QUERY,
            ),
            (json!([{"effect":{"kind":"query"}}]), EFFECT_INVALID),
            (json!({"lookup":command}), EFFECT_INVALID),
            (
                json!([{"id":"send","effect":{"kind":"command","providerKey":"key"},
                     "inputSchema":{"properties":{"key":{"type":"string"}}},"fixedInputs":{"key":"fixed"}}]),
                EFFECT_KEY_FIXED,
            ),
        ] {
            assert_eq!(
                parse_bindings(&json!({"bindings":invalid}))
                    .err()
                    .map(|error| error.code),
                Some(code)
            );
        }
    }
}
