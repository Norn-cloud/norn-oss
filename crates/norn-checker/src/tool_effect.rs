#![doc = " Compact connector tool-binding effect declarations (`norn.tool_effect/1`)."]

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

#[doc = " # Errors"]
#[doc = " Returns refusals when the declared effect is invalid."]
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

#[doc = " # Errors"]
#[doc = " Returns [`EFFECT_RECONCILE_NOT_QUERY`] when `target` is absent or not a query."]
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

pub(crate) fn admitted_bindings(artifact: &ArtifactEnvelope) -> BTreeMap<String, Effect> {
    let mut out = BTreeMap::new();
    if !matches!(artifact.payload, ArtifactPayload::Connector(_)) {
        return out;
    }
    let Ok(payload) = serde_json::to_value(artifact.payload.to_json_value()) else {
        return out;
    };
    let Some(ext) = payload
        .get("extensions")
        .and_then(Value::as_object)
        .and_then(|e| e.get(TOOL_EFFECT_EXTENSION))
        .and_then(Value::as_object)
    else {
        return out;
    };
    let bindings = ext
        .get("bindings")
        .and_then(Value::as_object)
        .unwrap_or(ext);
    for (id, entry) in bindings {
        let effect = entry.get("effect").unwrap_or(entry);
        let schema = entry.get("inputSchema").unwrap_or(&Value::Null);
        let mapping = entry.get("inputMapping").unwrap_or(&Value::Null);
        if let Ok(admitted) = check_effect(effect, schema, mapping) {
            out.insert(id.clone(), admitted);
        }
    }
    out
}

pub(crate) const fn check_artifact_set(
    _artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    Vec::new()
}
