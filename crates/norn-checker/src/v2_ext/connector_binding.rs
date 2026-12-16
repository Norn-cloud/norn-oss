#![doc = " Static admission of v2 connector-to-Function bindings"]
#![doc = " (`extensions[\"norn.v2/1.0.0\"].action.commands[].functionBinding`)."]
#![doc = ""]
#![doc = " Verifies that every bound connector command pins a well-formed manifest,"]
#![doc = " execution profile, dispatch authority, positive deadline, supported"]
#![doc = " freshness policy, declared bindings, a matching receiving action declaring"]
#![doc = " `acceptReceipt`, and (when claiming `operationKeyIdempotent` or naming a"]
#![doc = " `toolBinding`) a qualified provider deduplication contract."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::function::FreshnessMode;
use norn_ir::v2::connector_function::{
    ConnectorDedupContract, ConnectorFunctionSpec, duration_millis,
};
use norn_ir::{ArtifactEnvelope, ArtifactPayload, DiagnosticSeverity};
use serde_json::Value;

use crate::tool_effect::{self, Effect};
use crate::{Diagnostic, DiagnosticCode, DiagnosticRemediation, RemediationHint, Span};

use super::{EXT, SLOT, array, at, codes, payload_json};

const MANIFEST_MISMATCH: &str = "function.invocation.manifest_mismatch";
const FRESHNESS_SHAPE: &str = "function.invocation.freshness_shape";

struct ReceiverInfo {
    accepts_receipt: bool,
    manifest_digest: Option<String>,
    binding_object_type: Option<String>,
}

struct ConnectorInfo {
    tool_effects: BTreeMap<String, Effect>,
    has_command_idempotency: bool,
}

#[doc = " Check every v2 `action.commands[].functionBinding` in `candidates` against"]
#[doc = " the full artifact `pool` (`base ∪ candidates`)."]
pub(super) fn check(
    candidates: &[(&ArtifactEnvelope, Value)],
    pool: &[&ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let receivers = index_receivers(pool);
    let connectors = index_connectors(pool);
    let mut out = Vec::new();
    for (artifact, payload) in candidates {
        let Some(action) = payload.pointer(EXT).and_then(|ext| ext.get("action")) else {
            continue;
        };
        let commands = array(at(action, "/commands"));
        if commands.is_empty() {
            continue;
        }
        let bindings = binding_types(action);
        for (index, command) in commands.iter().enumerate() {
            let Some(raw) = command.get("functionBinding").filter(|val| !val.is_null()) else {
                continue;
            };
            let pointer = format!("{SLOT}/action/commands/{index}/functionBinding");
            check_one(
                artifact.artifact_id.as_str(),
                &pointer,
                command,
                raw,
                &bindings,
                &receivers,
                &connectors,
                &mut out,
            );
        }
    }
    out
}

#[allow(
    clippy::too_many_arguments,
    reason = "single-pass admission check over indexed receivers and connectors"
)]
fn check_one(
    artifact_id: &str,
    pointer: &str,
    command: &Value,
    raw: &Value,
    bindings: &BTreeMap<&str, &str>,
    receivers: &BTreeMap<String, ReceiverInfo>,
    connectors: &BTreeMap<String, ConnectorInfo>,
    out: &mut Vec<Diagnostic>,
) {
    let spec: ConnectorFunctionSpec = match serde_json::from_value(raw.clone()) {
        Ok(spec) => spec,
        Err(error) => {
            push(
                out,
                artifact_id,
                codes::CORE_ADMIT,
                pointer,
                format!("connector functionBinding does not decode: {error}"),
            );
            return;
        }
    };
    check_spec_fields(artifact_id, pointer, &spec, out);
    let run_object_type = bindings.get(spec.run_binding.as_str()).copied();
    if run_object_type.is_none() {
        push(
            out,
            artifact_id,
            codes::CORE_ADMIT,
            &format!("{pointer}/runBinding"),
            format!(
                "connector functionBinding runBinding {:?} is not a declared action binding",
                spec.run_binding
            ),
        );
    }
    let mut seen_pins = BTreeSet::new();
    for pin in &spec.pin_bindings {
        if !bindings.contains_key(pin.as_str()) || !seen_pins.insert(pin.as_str()) {
            push(
                out,
                artifact_id,
                codes::CORE_ADMIT,
                &format!("{pointer}/pinBindings"),
                format!(
                    "connector functionBinding pinBindings entry {pin:?} must name a unique declared action binding"
                ),
            );
        }
    }
    check_receiver(artifact_id, pointer, &spec, run_object_type, receivers, out);
    check_dedup_contract(artifact_id, pointer, command, &spec, connectors, out);
}

fn check_spec_fields(
    artifact_id: &str,
    pointer: &str,
    spec: &ConnectorFunctionSpec,
    out: &mut Vec<Diagnostic>,
) {
    if !spec.manifest_digest.is_well_formed() {
        push(
            out,
            artifact_id,
            codes::CORE_ADMIT,
            &format!("{pointer}/manifestDigest"),
            "connector functionBinding manifestDigest must be a sha256 content digest".to_owned(),
        );
    }
    if !spec.execution_profile.is_well_formed() {
        push(
            out,
            artifact_id,
            codes::CORE_ADMIT,
            &format!("{pointer}/executionProfile"),
            "connector functionBinding executionProfile must be a sha256 content digest".to_owned(),
        );
    }
    if spec.authority.id.trim().is_empty() {
        push(
            out,
            artifact_id,
            codes::CORE_ADMIT,
            &format!("{pointer}/authority/id"),
            "connector functionBinding authority.id must be non-blank".to_owned(),
        );
    }
    if spec.freshness == FreshnessMode::DestinationCas
        || (spec.freshness == FreshnessMode::RelevantState && spec.pin_bindings.is_empty())
    {
        push(
            out,
            artifact_id,
            FRESHNESS_SHAPE,
            &format!("{pointer}/freshness"),
            "connector functionBinding freshness requires non-empty pinBindings for relevant_state and forbids destination_cas"
                .to_owned(),
        );
    }
    if duration_millis(&spec.deadline_after).is_none_or(|millis| millis == 0) {
        push(
            out,
            artifact_id,
            codes::CORE_ADMIT,
            &format!("{pointer}/deadlineAfter"),
            "connector functionBinding deadlineAfter must be a positive ISO 8601 duration"
                .to_owned(),
        );
    }
    if spec.retry.max_attempts == 0 || spec.retry.max_cost_units == 0 {
        push(
            out,
            artifact_id,
            codes::CORE_ADMIT,
            &format!("{pointer}/retry"),
            "connector functionBinding retry ceilings must be positive".to_owned(),
        );
    }
}

fn check_receiver(
    artifact_id: &str,
    pointer: &str,
    spec: &ConnectorFunctionSpec,
    run_object_type: Option<&str>,
    receivers: &BTreeMap<String, ReceiverInfo>,
    out: &mut Vec<Diagnostic>,
) {
    if spec.receiving_action.trim().is_empty() {
        push(
            out,
            artifact_id,
            codes::CORE_ADMIT,
            &format!("{pointer}/receivingAction"),
            "connector functionBinding receivingAction must be non-blank".to_owned(),
        );
        return;
    }
    let Some(receiver) = receivers.get(&spec.receiving_action) else {
        push(
            out,
            artifact_id,
            codes::CORE_ADMIT,
            &format!("{pointer}/receivingAction"),
            format!(
                "connector functionBinding receivingAction {:?} does not name an admitted action",
                spec.receiving_action
            ),
        );
        return;
    };
    if !receiver.accepts_receipt {
        push(
            out,
            artifact_id,
            codes::CORE_ADMIT,
            &format!("{pointer}/receivingAction"),
            format!(
                "connector functionBinding receivingAction {:?} does not declare acceptReceipt",
                spec.receiving_action
            ),
        );
        return;
    }
    if receiver.manifest_digest.as_deref() != Some(spec.manifest_digest.0.as_str()) {
        push(
            out,
            artifact_id,
            MANIFEST_MISMATCH,
            &format!("{pointer}/manifestDigest"),
            format!(
                "connector functionBinding manifestDigest disagrees with receiving action {:?}",
                spec.receiving_action
            ),
        );
    }
    if let (Some(run_ty), Some(recv_ty)) =
        (run_object_type, receiver.binding_object_type.as_deref())
        && run_ty != recv_ty
    {
        push(
            out,
            artifact_id,
            codes::CORE_ADMIT,
            &format!("{pointer}/runBinding"),
            format!(
                "connector functionBinding runBinding type {run_ty:?} disagrees with receiving action {:?} target type {recv_ty:?}",
                spec.receiving_action
            ),
        );
    }
}

fn check_dedup_contract(
    artifact_id: &str,
    pointer: &str,
    command: &Value,
    spec: &ConnectorFunctionSpec,
    connectors: &BTreeMap<String, ConnectorInfo>,
    out: &mut Vec<Diagnostic>,
) {
    let connector_name = command
        .get("connector")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if let Some(tool_id) = &spec.tool_binding {
        let effect = connectors
            .get(connector_name)
            .and_then(|info| info.tool_effects.get(tool_id));
        match effect {
            Some(Effect::Command { provider_key, .. }) => {
                if spec.dedup_contract == ConnectorDedupContract::OperationKeyIdempotent
                    && provider_key.is_none()
                {
                    push(
                        out,
                        artifact_id,
                        tool_effect::EFFECT_NO_DEDUP_CONTRACT,
                        &format!("{pointer}/dedupContract"),
                        format!(
                            "connector toolBinding {tool_id:?} declares no providerKey to back operationKeyIdempotent"
                        ),
                    );
                }
            }
            Some(Effect::Query) | None => {
                push(
                    out,
                    artifact_id,
                    tool_effect::EFFECT_INVALID,
                    &format!("{pointer}/toolBinding"),
                    format!(
                        "connector functionBinding toolBinding {tool_id:?} is not an admitted command binding on connector {connector_name:?}"
                    ),
                );
            }
        }
    } else if spec.dedup_contract == ConnectorDedupContract::OperationKeyIdempotent {
        let qualified = connectors.get(connector_name).is_some_and(|connector| {
            connector.has_command_idempotency
                || connector.tool_effects.values().any(|effect| {
                    matches!(
                        effect,
                        Effect::Command {
                            provider_key: Some(_),
                            ..
                        }
                    )
                })
        });
        if !qualified {
            push(
                out,
                artifact_id,
                tool_effect::EFFECT_NO_DEDUP_CONTRACT,
                &format!("{pointer}/dedupContract"),
                format!(
                    "connector {connector_name:?} declares no providerKey or idempotency profile to back operationKeyIdempotent"
                ),
            );
        }
    }
}

fn binding_types(action: &Value) -> BTreeMap<&str, &str> {
    array(at(action, "/contract/bindings"))
        .iter()
        .filter_map(|entry| {
            Some((
                entry.get("name")?.as_str()?,
                entry.get("objectType")?.as_str()?,
            ))
        })
        .collect()
}

fn index_receivers(pool: &[&ArtifactEnvelope]) -> BTreeMap<String, ReceiverInfo> {
    let mut out = BTreeMap::new();
    for artifact in pool {
        if !matches!(artifact.payload, ArtifactPayload::Action(_)) {
            continue;
        }
        let payload = payload_json(artifact);
        let Some(action_id) = payload.get("actionId").and_then(Value::as_str) else {
            continue;
        };
        let info = if let Some(v2_action) = payload.pointer(EXT).and_then(|ext| ext.get("action")) {
            let receipt = v2_action
                .get("acceptReceipt")
                .filter(|value| value.is_object());
            let manifest_digest = receipt
                .and_then(|value| value.get("manifestDigest"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let binding_object_type = receipt.and_then(|value| {
                let bindings = binding_types(v2_action);
                value
                    .get("binding")
                    .and_then(Value::as_str)
                    .and_then(|name| bindings.get(name).copied())
                    .or_else(|| primary_binding_type(v2_action))
                    .map(str::to_owned)
            });
            ReceiverInfo {
                accepts_receipt: receipt.is_some(),
                manifest_digest,
                binding_object_type,
            }
        } else if let Some(effect) = payload
            .get("effectProgram")
            .filter(|value| value.get("kind").and_then(Value::as_str) == Some("fire_transition"))
        {
            let receipt = effect
                .get("acceptReceipt")
                .filter(|value| value.is_object());
            let manifest_digest = receipt
                .and_then(|value| value.get("manifestDigest"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let binding_object_type = effect
                .get("objectKind")
                .and_then(Value::as_str)
                .map(str::to_owned);
            ReceiverInfo {
                accepts_receipt: receipt.is_some(),
                manifest_digest,
                binding_object_type,
            }
        } else {
            ReceiverInfo {
                accepts_receipt: false,
                manifest_digest: None,
                binding_object_type: None,
            }
        };
        out.insert(action_id.to_owned(), info);
    }
    out
}

fn primary_binding_type(action: &Value) -> Option<&str> {
    let entries = array(at(action, "/contract/bindings"));
    for mode in ["consume", "pin", "produce"] {
        if let Some(ty) = entries.iter().find_map(|entry| {
            (entry.get("mode").and_then(Value::as_str) == Some(mode))
                .then(|| entry.get("objectType").and_then(Value::as_str))
                .flatten()
        }) {
            return Some(ty);
        }
    }
    None
}

fn connector_has_idempotency(conn: &norn_ir::OpaquePayload) -> bool {
    conn.0
        .get("commands")
        .and_then(norn_ir::JsonValue::as_array)
        .is_some_and(|commands| {
            commands.iter().any(|cmd| {
                cmd.as_object()
                    .and_then(|obj| obj.get("idempotency"))
                    .is_some_and(|val| !matches!(val, norn_ir::JsonValue::Null))
            })
        })
}

fn index_connectors(pool: &[&ArtifactEnvelope]) -> BTreeMap<String, ConnectorInfo> {
    let mut out = BTreeMap::new();
    for artifact in pool {
        let ArtifactPayload::Connector(conn) = &artifact.payload else {
            continue;
        };
        let tool_effects = tool_effect::admitted_bindings(artifact);
        let has_command_idempotency = connector_has_idempotency(conn);
        for key in [artifact.artifact_id.as_str(), artifact.name.as_str()] {
            if !key.trim().is_empty() {
                out.insert(
                    key.to_owned(),
                    ConnectorInfo {
                        tool_effects: tool_effects.clone(),
                        has_command_idempotency,
                    },
                );
            }
        }
    }
    out
}

fn push(
    out: &mut Vec<Diagnostic>,
    artifact_id: &str,
    code: &'static str,
    pointer: &str,
    message: String,
) {
    let severity = crate::codes::severity_of(code).unwrap_or(DiagnosticSeverity::Error);
    out.push(Diagnostic {
        code: DiagnosticCode::new(code),
        severity,
        message,
        span: Some(Span::pointer(pointer.to_owned())),
        artifact_id: Some(artifact_id.to_owned()),
        remediation: RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
        witness: None,
    });
}
