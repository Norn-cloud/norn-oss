//! What a tool binding does at its provider (piece 6 of ).
//!
//! A binding is a **query** (it reads; retrying or replaying it is harmless) or
//! a **command** (it changes something at the provider). A command runs as a
//! Core 07 outbound intent, so an ambiguous outcome may be retried only under
//! an explicit provider dedup contract (`docs/spec/core/07-world-boundary.md`,
//! "Perform and recovery semantics"). [`check_effect`] admits a binding's
//! declared effect against its tool's input schema and fixed inputs, and
//! [`check_reconcile`] admits the query binding a command names to settle an
//! unknown outcome.
//!
//! The check is pure and sans-IO: it reads only the values it is given.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactPayload, ScopeRef};
use serde_json::{Map, Value};

use crate::artifact_set::scope_conflict;
use crate::{Diagnostic, DiagnosticCode, DiagnosticSeverity, RemediationHint, Span};

/// Extension slot carrying declared tool binding effects on a connector artifact.
pub const TOOL_EFFECT_EXTENSION: &str = "norn.tool_effect/1";
const TOOL_EFFECT_POINTER_BASE: &str = "/payload/extensions/norn.tool_effect~11";

/// The declared effect is missing, not an object, of an unknown kind, or has unknown fields.
pub const EFFECT_INVALID: &str = "connector.effect.invalid";
/// A query declares a dedup contract, which only commands take.
pub const EFFECT_QUERY_CONTRACT: &str = "connector.effect.query_contract";
/// A command declares neither a provider key nor a reconcile query.
pub const EFFECT_NO_DEDUP_CONTRACT: &str = "connector.effect.no_dedup_contract";
/// The provider key is not one of the tool's own string inputs.
pub const EFFECT_KEY_NOT_INPUT: &str = "connector.effect.key_not_input";
/// The provider key is an input the binding fixes, so the cell could not fill it.
pub const EFFECT_KEY_FIXED: &str = "connector.effect.key_fixed";
/// The reconcile binding is unknown or is not a query.
pub const EFFECT_RECONCILE_NOT_QUERY: &str = "connector.effect.reconcile_not_query";

/// A binding's admitted effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Reads only: retrying or replaying it is harmless.
    Query,
    /// Changes something at the provider; at least one of the two contracts is set.
    Command {
        /// The tool input the cell fills with the operation's idempotency key.
        provider_key: Option<String>,
        /// The query binding that settles an unknown outcome.
        reconcile: Option<String>,
    },
}

impl Effect {
    /// The effect kind as written in the payload.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::Command { .. } => "command",
        }
    }
}

/// Why a declared effect was refused, at a JSON Pointer into the binding payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectRefusal {
    /// The stable code (registered in `conformance/diagnostic-codes/`).
    pub code: &'static str,
    /// Where in the binding payload, for example `/effect/providerKey`.
    pub pointer: String,
    /// What is wrong, for the person editing the binding.
    pub message: String,
}

fn refusal(code: &'static str, pointer: &str, message: impl Into<String>) -> EffectRefusal {
    EffectRefusal {
        code,
        pointer: pointer.to_owned(),
        message: message.into(),
    }
}

const QUERY_FIELDS: &[&str] = &["kind"];
const COMMAND_FIELDS: &[&str] = &["kind", "providerKey", "reconcile"];

/// An optional non-blank string field of the effect.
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

/// Whether a property schema admits only strings (`"string"` or `["string"]`).
fn is_string_schema(property: &Value) -> bool {
    match property.get("type") {
        Some(Value::String(kind)) => kind == "string",
        Some(Value::Array(kinds)) => {
            matches!(kinds.as_slice(), [Value::String(kind)] if kind == "string")
        }
        _ => false,
    }
}

/// Admit a binding's declared `effect` against its tool's `input_schema` and
/// the binding's `input_mapping` (`{field: {fixed: value}}`).
///
/// Every refusal is reported, not only the first.
///
/// # Errors
/// The refusals, each with its stable code and payload pointer.
pub fn check_effect(
    effect: &Value,
    input_schema: &Value,
    input_mapping: &Value,
) -> Result<Effect, Vec<EffectRefusal>> {
    let Some(effect) = effect.as_object() else {
        return Err(vec![refusal(
            EFFECT_INVALID,
            "/effect",
            "effect must be {kind: \"query\"} or {kind: \"command\", …}.",
        )]);
    };
    let kind = effect.get("kind").and_then(Value::as_str);
    let allowed = match kind {
        Some("query") => QUERY_FIELDS,
        Some("command") => COMMAND_FIELDS,
        _ => {
            return Err(vec![refusal(
                EFFECT_INVALID,
                "/effect/kind",
                "kind must be \"query\" or \"command\".",
            )]);
        }
    };
    let mut refusals = Vec::new();
    for key in effect.keys() {
        if allowed.contains(&key.as_str()) {
            continue;
        }
        let contract = COMMAND_FIELDS.contains(&key.as_str());
        refusals.push(if contract {
            refusal(
                EFFECT_QUERY_CONTRACT,
                &format!("/effect/{key}"),
                format!("A query is safe to retry and takes no {key}; only a command does."),
            )
        } else {
            refusal(
                EFFECT_INVALID,
                &format!("/effect/{key}"),
                format!("{key} is not an effect field."),
            )
        });
    }
    if kind == Some("query") {
        return if refusals.is_empty() {
            Ok(Effect::Query)
        } else {
            Err(refusals)
        };
    }

    let provider_key = name_field(effect, "providerKey", &mut refusals);
    let reconcile = name_field(effect, "reconcile", &mut refusals);
    if !effect.contains_key("providerKey") && !effect.contains_key("reconcile") {
        refusals.push(refusal(
            EFFECT_NO_DEDUP_CONTRACT,
            "/effect",
            "A command needs providerKey (an input the provider deduplicates by) or reconcile (a query that settles an unknown outcome), so an unknown outcome is never retried blind.",
        ));
    }
    if let Some(field) = &provider_key {
        let property = input_schema
            .get("properties")
            .and_then(Value::as_object)
            .and_then(|properties| properties.get(field));
        match property {
            Some(property) if is_string_schema(property) => {}
            Some(_) => refusals.push(refusal(
                EFFECT_KEY_NOT_INPUT,
                "/effect/providerKey",
                format!("{field} must be a string input to carry the idempotency key."),
            )),
            None => refusals.push(refusal(
                EFFECT_KEY_NOT_INPUT,
                "/effect/providerKey",
                format!("{field} is not an input of this tool."),
            )),
        }
        if input_mapping
            .as_object()
            .is_some_and(|mapping| mapping.contains_key(field))
        {
            refusals.push(refusal(
                EFFECT_KEY_FIXED,
                "/effect/providerKey",
                format!("{field} is fixed by this binding; the cell fills the provider key for each operation."),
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

/// Admit the binding a command names to settle unknown outcomes: `target` is
/// that binding's admitted effect, or `None` when no such binding exists.
///
/// # Errors
/// [`EFFECT_RECONCILE_NOT_QUERY`] when the binding is unknown or not a query.
pub fn check_reconcile(reconcile: &str, target: Option<&Effect>) -> Result<(), EffectRefusal> {
    match target {
        Some(Effect::Query) => Ok(()),
        Some(Effect::Command { .. }) => Err(refusal(
            EFFECT_RECONCILE_NOT_QUERY,
            "/effect/reconcile",
            format!(
                "{reconcile} is a command; settling an outcome must not change anything at the provider."
            ),
        )),
        None => Err(refusal(
            EFFECT_RECONCILE_NOT_QUERY,
            "/effect/reconcile",
            format!("{reconcile} is not a tool binding."),
        )),
    }
}

struct DeclaredBinding {
    binding_id: String,
    base_pointer: String,
    effect: Value,
    input_schema: Value,
    input_mapping: Value,
}

fn escape_pointer_segment(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn to_diagnostic(artifact_id: &str, base_pointer: &str, refusal: EffectRefusal) -> Diagnostic {
    Diagnostic {
        code: DiagnosticCode::new(refusal.code),
        severity: DiagnosticSeverity::Error,
        message: refusal.message,
        span: Some(Span::pointer(format!("{base_pointer}{}", refusal.pointer))),
        artifact_id: Some(artifact_id.to_owned()),
        remediation: RemediationHint::None,
        witness: None,
    }
}

type ParsedBinding = Result<DeclaredBinding, Box<Diagnostic>>;

fn parse_binding_entry(
    artifact_id: &str,
    base_pointer: &str,
    default_id: Option<&str>,
    entry: &Value,
) -> ParsedBinding {
    let Some(obj) = entry.as_object() else {
        return Err(Box::new(to_diagnostic(
            artifact_id,
            base_pointer,
            refusal(EFFECT_INVALID, "", "tool binding entry must be an object."),
        )));
    };
    let binding_id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .or_else(|| {
            default_id.or_else(|| {
                obj.get("tool")
                    .and_then(Value::as_str)
                    .filter(|tool| !tool.trim().is_empty())
            })
        })
        .unwrap_or(artifact_id)
        .to_owned();
    let effect = obj.get("effect").cloned().unwrap_or(Value::Null);
    let input_schema = obj
        .get("inputSchema")
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let input_mapping = obj
        .get("inputMapping")
        .or_else(|| obj.get("fixedInputs"))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    Ok(DeclaredBinding {
        binding_id,
        base_pointer: base_pointer.to_owned(),
        effect,
        input_schema,
        input_mapping,
    })
}

fn extract_bindings(artifact: &ArtifactEnvelope) -> Vec<ParsedBinding> {
    let ArtifactPayload::Connector(payload) = &artifact.payload else {
        return Vec::new();
    };
    let Some(raw) = payload
        .extensions
        .as_ref()
        .and_then(|extensions| extensions.get(TOOL_EFFECT_EXTENSION))
    else {
        return Vec::new();
    };
    let owner = artifact.artifact_id.as_str();
    let Ok(Value::Object(root)) = serde_json::to_value(raw) else {
        return vec![Err(Box::new(to_diagnostic(
            owner,
            TOOL_EFFECT_POINTER_BASE,
            refusal(
                EFFECT_INVALID,
                "",
                "norn.tool_effect/1 must be a JSON object.",
            ),
        )))];
    };
    if let Some(bindings) = root.get("bindings") {
        match bindings {
            Value::Array(items) => items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    let pointer = format!("{TOOL_EFFECT_POINTER_BASE}/bindings/{index}");
                    parse_binding_entry(owner, &pointer, None, item)
                })
                .collect(),
            Value::Object(map) => map
                .iter()
                .map(|(key, item)| {
                    let pointer = format!(
                        "{TOOL_EFFECT_POINTER_BASE}/bindings/{}",
                        escape_pointer_segment(key)
                    );
                    parse_binding_entry(owner, &pointer, Some(key), item)
                })
                .collect(),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                vec![Err(Box::new(to_diagnostic(
                    owner,
                    TOOL_EFFECT_POINTER_BASE,
                    refusal(
                        EFFECT_INVALID,
                        "/bindings",
                        "bindings must be an array or object of tool bindings.",
                    ),
                )))]
            }
        }
    } else {
        vec![parse_binding_entry(
            owner,
            TOOL_EFFECT_POINTER_BASE,
            Some(owner),
            &Value::Object(root),
        )]
    }
}

/// Admitted tool-effect bindings declared on one connector artifact.
pub(crate) fn admitted_bindings(artifact: &ArtifactEnvelope) -> BTreeMap<String, Effect> {
    let mut out = BTreeMap::new();
    for entry in extract_bindings(artifact) {
        if let Ok(binding) = entry
            && let Ok(effect) = check_effect(
                &binding.effect,
                &binding.input_schema,
                &binding.input_mapping,
            )
        {
            out.insert(binding.binding_id, effect);
        }
    }
    out
}

/// Admit declared connector tool effects and reconcile targets across the
/// candidate set and installed base.
pub(crate) fn check_artifact_set(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let candidate_ids: BTreeSet<&str> = artifacts
        .iter()
        .map(|artifact| artifact.artifact_id.as_str())
        .collect();
    let mut admitted: BTreeMap<String, (&str, &ScopeRef, Effect)> = BTreeMap::new();
    for artifact in base {
        if BTreeSet::contains(&candidate_ids, artifact.artifact_id.as_str()) {
            continue;
        }
        for entry in extract_bindings(artifact) {
            if let Ok(binding) = entry
                && let Ok(effect) = check_effect(
                    &binding.effect,
                    &binding.input_schema,
                    &binding.input_mapping,
                )
            {
                admitted.insert(
                    binding.binding_id,
                    (artifact.artifact_id.as_str(), &artifact.scope, effect),
                );
            }
        }
    }

    let mut diagnostics = Vec::new();
    let mut pending_reconciles: Vec<(&str, &ScopeRef, String, String)> = Vec::new();
    for artifact in artifacts {
        let owner = artifact.artifact_id.as_str();
        for entry in extract_bindings(artifact) {
            let binding = match entry {
                Ok(binding) => binding,
                Err(diag) => {
                    diagnostics.push(*diag);
                    continue;
                }
            };
            match check_effect(
                &binding.effect,
                &binding.input_schema,
                &binding.input_mapping,
            ) {
                Ok(effect) => {
                    if let Effect::Command {
                        reconcile: Some(target),
                        ..
                    } = &effect
                    {
                        pending_reconciles.push((
                            owner,
                            &artifact.scope,
                            binding.base_pointer,
                            target.clone(),
                        ));
                    }
                    admitted.insert(binding.binding_id, (owner, &artifact.scope, effect));
                }
                Err(refusals) => {
                    for err in refusals {
                        let diag = to_diagnostic(owner, &binding.base_pointer, err);
                        diagnostics.push(diag);
                    }
                }
            }
        }
    }

    for (owner_id, owner_scope, base_pointer, target_id) in pending_reconciles {
        let target = admitted
            .get(&target_id)
            .filter(|(target_owner, target_scope, _)| {
                *target_owner == owner_id || scope_conflict(owner_scope, target_scope).is_none()
            })
            .map(|(_, _, effect)| effect);
        if let Err(err) = check_reconcile(&target_id, target) {
            diagnostics.push(to_diagnostic(owner_id, &base_pointer, err));
        }
    }
    diagnostics
}
