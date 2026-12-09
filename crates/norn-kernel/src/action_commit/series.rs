use norn_ir::{
    FactChange, KeyName, NamingSeriesIR, ObjectTypeName, PropertyId, ResourceLimitProfile,
    TraceContext,
};

use crate::cell_host::{CellHost, FactKey, FactState, JsonObject, JsonValue};
use crate::decision_commit::{DecisionRefusal, FactEvent, TypeCatalog};
use crate::limits::{EnvelopeLimits, SliceMeter};
use crate::naming_series::{prepare_candidate, scope_from_values};
use crate::replay_decision::Recorded;

use super::input::check_action_record_size;
use super::input_schema::validate_action_input;
use super::slice::{
    ActionSliceContext, PreconditionContext, check_action_preconditions, load_action_slice,
};
use super::types::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionCall, ActionCallRecord, ActionInputPreparation,
    ActionOutcome, ActionRefusal, ClaimBinding, EnvelopePolicy, Pending,
};
use super::upsert::{creator_stamp, upsert_stored_input};
use super::{authorize_target, commit_effect, host_failure, recorded_call};

const MAX_NAMING_SERIES_RETRIES: usize = 128;

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "allocation, idempotency, authorization, and CAS retry form one bounded action path"
)]
pub(super) fn commit_upsert_series<H>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    mut preparation: ActionInputPreparation<'_>,
    authorizer: &dyn ActionAuthorizer,
    object_id_field: &str,
    object_type: &ObjectTypeName,
    series_owner: &ObjectTypeName,
    key_name: &KeyName,
    key_properties: &[PropertyId],
    declaration: &NamingSeriesIR,
    mut envelope: EnvelopePolicy<'_>,
) -> Result<ActionOutcome, ActionRefusal<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let limits = envelope.limits;
    if norn_expr::schema::first_slice_derivation_index(call.action).is_some() {
        return Err(ActionRefusal::UnsupportedEffect {
            action_id: call.action.action_id.clone(),
        });
    }
    let record_key = FactKey::new(
        ACTION_CALL_TYPE,
        format!("{}/{}", call.action.action_id, call.idempotency_key),
    );
    let contract = authorizer.v2_contract(call);
    let binding = super::v2_live::claim_binding(contract.as_ref())?;
    for _attempt in 0..MAX_NAMING_SERIES_RETRIES {
        let recorded = host.load(&record_key).map_err(host_failure)?;
        if let Some(record) = recorded_generated_call(
            &recorded,
            (&call.action.action_id, object_type, &binding),
            &call.input,
            &call.actor,
            call.trace.as_ref(),
            &call.idempotency_key,
        )? {
            validate_generated_replay_input(
                host,
                catalog,
                call,
                &mut preparation,
                authorizer,
                GeneratedReplay {
                    object_id_field,
                    record: &record,
                },
                limits,
            )?;
            return Ok(ActionOutcome::Replayed { record });
        }
        super::v2_live::clear_before_evaluation(&*host, contract.as_ref())?;

        let stored_input = upsert_stored_input(
            catalog,
            call.action,
            object_type,
            &preparation.effective_input,
        );
        let base_values = catalog
            .effective_object_values(object_type, &stored_input)
            .map_err(|error| {
                ActionRefusal::Decision(DecisionRefusal::InvalidOutput {
                    reason: format!("the effective values for {}: {error}", object_type.as_str()),
                })
            })?;
        let scope = scope_from_values(declaration, &base_values)
            .map_err(|reason| ActionRefusal::Decision(DecisionRefusal::InvalidOutput { reason }))?;
        let candidate = prepare_candidate(
            host,
            catalog,
            object_type,
            series_owner,
            key_name,
            key_properties,
            declaration,
            &scope,
            call.turn.now.as_millis(),
        )
        .map_err(ActionRefusal::Decision)?;

        let mut generated_input = preparation.effective_input.clone();
        generated_input.insert(
            object_id_field.to_owned(),
            JsonValue::String(candidate.target.key.clone()),
        );
        validate_action_input::<H::Error>(call.action, &generated_input)?;
        let target = candidate.target.clone();
        let state = candidate.target_state.clone();
        let slice = load_action_slice(
            &ActionSliceContext {
                host,
                catalog,
                call,
                effective_input: &generated_input,
                authorizer,
            },
            &target,
            &state,
            SliceMeter::for_profile(&ResourceLimitProfile::norn_limits_v1()),
        )?;
        let mut receipt_evidence_bytes = preparation.receipt_evidence_bytes;
        let precondition_outcomes = check_action_preconditions(
            &PreconditionContext {
                host,
                catalog,
                action: call.action,
                actor: &call.actor,
                authorizer,
                input: &generated_input,
                slice: &slice,
            },
            &mut preparation.remaining_fuel,
            &mut receipt_evidence_bytes,
            usize::try_from(limits.max_output_bytes).unwrap_or(usize::MAX),
        )?;
        let record = ActionCallRecord {
            action_id: call.action.action_id.clone(),
            attribution: super::types::ActionCallAttribution::for_call(
                call,
                "upsert_input_object",
                None,
            ),
            row_operations: Vec::new(),
            object: target.clone(),
            input: call.input.clone(),
            effective_input: Some(generated_input.clone()),
            derived_values: preparation.derived_values.clone(),
            precondition_outcomes,
            parameter_pins: slice.parameter_pins.clone(),
            actor: call.actor.clone(),
            turn: call.turn.id.clone(),
            transition: String::new(),
            from: String::new(),
            to: String::new(),
            trace: call.trace.clone(),
            principal_inputs: None,
            claim_binding: binding.clone(),
        };
        check_action_record_size::<H::Error>(call.action, &record, limits)?;
        let values = upsert_stored_input(catalog, call.action, object_type, &generated_input);
        let stamp = creator_stamp(catalog, call, &target, &values);
        let changes = vec![FactChange::Create {
            object_type: object_type.clone(),
            key: target.key.clone(),
            values,
        }];
        let pending = Pending {
            effective_input: generated_input,
            target,
            slice: slice.facts,
            reference_only: slice.reference_only,
            link_reads: slice.link_reads,
            predicate_reads: slice.predicate_reads,
            precondition_reads: slice.precondition_keys,
            record_key: record_key.clone(),
            recorded,
            record,
            series_candidate: Some(candidate),
            decision_links: Vec::new(),
            remaining_fuel: &mut preparation.remaining_fuel,
            receipt: None,
            creator_stamp: stamp,
        };
        let outcome = commit_effect(
            host,
            catalog,
            call,
            authorizer,
            changes,
            pending,
            EnvelopePolicy {
                limits,
                meter: envelope.meter.as_deref_mut(),
                capture: envelope.capture.as_deref_mut(),
            },
        );
        match outcome {
            Err(ActionRefusal::Decision(DecisionRefusal::Stale { .. })) => {}
            Err(refusal @ ActionRefusal::Decision(DecisionRefusal::NotPending { .. })) => {
                let raced = host.load(&record_key).map_err(host_failure)?;
                if let Some(record) = recorded_generated_call(
                    &raced,
                    (&call.action.action_id, object_type, &binding),
                    &call.input,
                    &call.actor,
                    call.trace.as_ref(),
                    &call.idempotency_key,
                )? {
                    validate_generated_replay_input(
                        host,
                        catalog,
                        call,
                        &mut preparation,
                        authorizer,
                        GeneratedReplay {
                            object_id_field,
                            record: &record,
                        },
                        limits,
                    )?;
                    return Ok(ActionOutcome::Replayed { record });
                }
                return Err(refusal);
            }
            result => return result,
        }
    }
    Err(ActionRefusal::Decision(DecisionRefusal::InvalidOutput {
        reason: "naming-series allocation exceeded its 128 compare-and-swap retries".to_owned(),
    }))
}

#[derive(Clone, Copy)]
struct GeneratedReplay<'a> {
    object_id_field: &'a str,
    record: &'a ActionCallRecord,
}

fn validate_generated_replay_input<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    preparation: &mut ActionInputPreparation<'_>,
    authorizer: &dyn ActionAuthorizer,
    replay: GeneratedReplay<'_>,
    limits: &EnvelopeLimits,
) -> Result<(), ActionRefusal<H::Error>> {
    let mut input = preparation.effective_input.clone();
    input.insert(
        replay.object_id_field.to_owned(),
        JsonValue::String(replay.record.object.key.clone()),
    );
    validate_action_input::<H::Error>(call.action, &input)?;
    let state = authorize_target(host, call, &input, authorizer, &replay.record.object)?;
    let slice = load_action_slice(
        &ActionSliceContext {
            host,
            catalog,
            call,
            effective_input: &input,
            authorizer,
        },
        &replay.record.object,
        &state,
        SliceMeter::for_profile(&ResourceLimitProfile::norn_limits_v1()),
    )?;
    check_action_preconditions(
        &PreconditionContext {
            host,
            catalog,
            action: call.action,
            actor: &call.actor,
            authorizer,
            input: &input,
            slice: &slice,
        },
        &mut preparation.remaining_fuel,
        &mut preparation.receipt_evidence_bytes,
        usize::try_from(limits.max_output_bytes).unwrap_or(usize::MAX),
    )?;
    Ok(())
}

fn recorded_generated_call<X>(
    recorded: &FactState,
    (action_id, object_type, binding): (&str, &ObjectTypeName, &ClaimBinding),
    input: &JsonObject,
    actor: &str,
    trace: Option<&TraceContext>,
    key: &str,
) -> Result<Option<ActionCallRecord>, ActionRefusal<X>> {
    match recorded_call(recorded) {
        Recorded::Empty => Ok(None),
        Recorded::Record(record)
            if record.claim_binding == *binding
                && record.binds_same_generated_call(
                    action_id,
                    object_type,
                    input,
                    actor,
                    trace,
                ) =>
        {
            Ok(Some(record))
        }
        Recorded::Record(_) | Recorded::Unreadable => Err(ActionRefusal::IdempotencyConflict {
            key: key.to_owned(),
        }),
    }
}
