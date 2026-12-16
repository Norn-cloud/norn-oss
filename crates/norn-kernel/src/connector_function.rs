#![doc = " Pure connector-to-Function dispatch derivation and binding validation."]
#![doc = ""]
#![doc = " A bound `norn.connector.command/v1` command carries a generation-independent"]
#![doc = " [`PinnedConnectorFunctionBinding`] under `payload.functionBinding` and its"]
#![doc = " matching wire label under `payload.dedupContract`. Combining that pinned"]
#![doc = " binding with the outbox row's `(command_id, generation)` and canonical"]
#![doc = " command inputs deterministically yields the [`FunctionInvocation`] and"]
#![doc = " [`DispatchedCommand`] for that generation without changing the outbox"]
#![doc = " payload digest across idempotent reissues."]

use std::collections::BTreeMap;

use norn_ir::RuntimeValue;
use norn_ir::canonical::canonical_json_of;
use norn_ir::function::{FreshnessMode, FunctionInvocation, RunRef};

use crate::cell_host::JsonObject;
use crate::effect::Command;
use crate::result_reconciliation::DispatchedCommand;
use crate::world::outbox_ledger::ProviderDedupContract;

pub use norn_ir::v2::connector_function::{
    CONNECTOR_COMMAND_PAYLOAD_TYPE, ConnectorDedupContract, ConnectorFunctionSpec,
    PinnedConnectorFunctionBinding, duration_millis,
};

#[doc = " Convert a pinned connector deduplication contract into the outbox ledger's"]
#[doc = " [`ProviderDedupContract`]."]
#[must_use]
pub const fn dedup_contract_of(binding: &PinnedConnectorFunctionBinding) -> ProviderDedupContract {
    match binding.dedup_contract {
        ConnectorDedupContract::None => ProviderDedupContract::None,
        ConnectorDedupContract::OperationKeyIdempotent => {
            ProviderDedupContract::OperationKeyIdempotent
        }
    }
}

#[doc = " Parse and validate the [`PinnedConnectorFunctionBinding`] carried by a"]
#[doc = " `norn.connector.command/v1` payload, if present."]
#[doc = ""]
#[doc = " Returns `Ok(None)` for non-connector payloads or legacy connector commands"]
#[doc = " without `functionBinding`. Fails closed (`Err`) when `functionBinding` is"]
#[doc = " present but malformed or disagrees with `payload.dedupContract`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns a descriptive reason string when `functionBinding` is malformed or"]
#[doc = " violates its invariants."]
pub fn parse_pinned_binding(
    payload: &JsonObject,
) -> Result<Option<PinnedConnectorFunctionBinding>, String> {
    if payload.get("type").and_then(RuntimeValue::as_str) != Some(CONNECTOR_COMMAND_PAYLOAD_TYPE) {
        return Ok(None);
    }
    let Some(raw) = payload.get("functionBinding") else {
        return Ok(None);
    };
    let binding: PinnedConnectorFunctionBinding = norn_ir::runtime::decode(raw)
        .map_err(|error| format!("invalid connector functionBinding: {error}"))?;
    validate_pinned_binding(payload, &binding)?;
    Ok(Some(binding))
}

fn validate_pinned_binding(
    payload: &JsonObject,
    binding: &PinnedConnectorFunctionBinding,
) -> Result<(), String> {
    if !binding.manifest.is_well_formed() {
        return Err("connector functionBinding manifest is not a valid digest".to_owned());
    }
    if !binding.execution_profile.is_well_formed() {
        return Err("connector functionBinding executionProfile is not a valid digest".to_owned());
    }
    if binding.tenant.trim().is_empty() || binding.world.trim().is_empty() {
        return Err("connector functionBinding tenant and world must be non-blank".to_owned());
    }
    if binding.receiving_action.trim().is_empty() {
        return Err("connector functionBinding receivingAction must be non-blank".to_owned());
    }
    if binding.authority.id.trim().is_empty() {
        return Err("connector functionBinding authority.id must be non-blank".to_owned());
    }
    if binding.run_id.trim().is_empty() {
        return Err("connector functionBinding runId must be non-blank".to_owned());
    }
    if binding.freshness == FreshnessMode::DestinationCas
        || (binding.freshness == FreshnessMode::RelevantState && binding.dependency.is_empty())
    {
        return Err(
            "connector functionBinding freshness requires non-empty dependency for relevant_state and forbids destination_cas"
                .to_owned(),
        );
    }
    if binding.retry.max_attempts == 0 || binding.retry.max_cost_units == 0 {
        return Err("connector functionBinding retry ceilings must be positive".to_owned());
    }
    let declared_dedup = payload.get("dedupContract").and_then(RuntimeValue::as_str);
    if declared_dedup != Some(binding.dedup_contract.as_str()) {
        return Err(
            "connector functionBinding dedupContract disagrees with payload dedupContract"
                .to_owned(),
        );
    }
    Ok(())
}

#[doc = " Deterministically derive the [`FunctionInvocation`] for `(command_id, generation)`"]
#[doc = " from a bound `norn.connector.command/v1` payload and its pinned binding."]
#[doc = ""]
#[doc = " Every connector command field is canonicalized into scalar `inputs` so the"]
#[doc = " invocation's `input_identity` commits to the exact outbound command."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns an error if required connector command envelope fields are missing"]
#[doc = " or cannot be canonicalized."]
pub fn derive_invocation(
    command_id: &str,
    generation: u64,
    payload: &JsonObject,
    binding: &PinnedConnectorFunctionBinding,
) -> Result<FunctionInvocation, String> {
    validate_pinned_binding(payload, binding)?;
    let mut inputs = BTreeMap::new();
    for key in [
        "connector",
        "operation",
        "doctype",
        "actionId",
        "actionCall",
    ] {
        let value = payload
            .get(key)
            .and_then(RuntimeValue::as_str)
            .ok_or_else(|| format!("connector command missing string field `{key}`"))?;
        inputs.insert(key.to_owned(), RuntimeValue::String(value.to_owned()));
    }
    if let Some(name) = payload.get("name") {
        let Some(text) = name.as_str() else {
            return Err("connector command `name` must be a string".to_owned());
        };
        inputs.insert("name".to_owned(), RuntimeValue::String(text.to_owned()));
    }
    let Some(RuntimeValue::Object(fields)) = payload.get("fields") else {
        return Err("connector command missing object `fields`".to_owned());
    };
    for (field, value) in fields {
        let scalar = match value {
            RuntimeValue::Null
            | RuntimeValue::Bool(_)
            | RuntimeValue::Number(_)
            | RuntimeValue::String(_) => value.clone(),
            RuntimeValue::Array(_) | RuntimeValue::Object(_) => {
                let bytes = canonical_json_of(value).map_err(|error| error.to_string())?;
                let encoded = String::from_utf8(bytes).map_err(|error| error.to_string())?;
                RuntimeValue::String(encoded)
            }
        };
        inputs.insert(format!("field.{field}"), scalar);
    }
    Ok(FunctionInvocation {
        tenant: binding.tenant.clone(),
        world: binding.world.clone(),
        authority: binding.authority.clone(),
        command_id: command_id.to_owned(),
        run: RunRef {
            id: binding.run_id.clone(),
            generation,
        },
        manifest: binding.manifest.clone(),
        inputs,
        blobs: BTreeMap::new(),
        provenance_commit: 0,
        dependency: binding.dependency.clone(),
        freshness: binding.freshness,
        destination: None,
        deadline_millis: binding.deadline_millis,
        retry: binding.retry.clone(),
        fencing: binding.fencing.clone(),
    })
}

#[doc = " Derive the pinned [`DispatchedCommand`] and [`PinnedConnectorFunctionBinding`]"]
#[doc = " from a claimed outbox [`Command`], or `Ok(None)` when the command carries no"]
#[doc = " connector-to-Function binding."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns an error when the command carries a malformed binding or cannot be"]
#[doc = " canonicalized."]
pub fn dispatched_from_command(
    command: &Command<JsonObject>,
) -> Result<Option<(DispatchedCommand, PinnedConnectorFunctionBinding)>, String> {
    let Some(binding) = parse_pinned_binding(&command.payload)? else {
        return Ok(None);
    };
    let invocation = derive_invocation(
        &command.id.0,
        command.generation.0,
        &command.payload,
        &binding,
    )?;
    let dispatched = DispatchedCommand::pin(invocation, binding.execution_profile.clone())
        .map_err(|error| error.to_string())?;
    Ok(Some((dispatched, binding)))
}
