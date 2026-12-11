use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    FactChange, KeyName, NamingSeriesIR, ObjectTypeName, PropertyId, ResourceLimitProfile,
    RuntimeValue, TraceContext,
};

use crate::cell_host::{
    CellHost, CommitError, FactExpectation, FactKey, FactState, FactVersion, FactWrite, JsonObject,
    JsonValue, LinkKey,
};
use crate::decision_commit::{DecisionRefusal, FactEvent, TypeCatalog};
use crate::limits::{EnvelopeLimits, SliceMeter};
use crate::naming_series::{SeriesCandidate, prepare_candidate, scope_from_values, type_series};
use crate::replay_decision::Recorded;

use super::input::check_action_record_size;
use super::input_schema::validate_action_input;
use super::slice::{
    ActionSliceContext, PreconditionContext, check_action_preconditions, load_action_slice,
};
use super::types::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallRecord,
    ActionDenial, ActionInputPreparation, ActionOutcome, ActionRefusal, ClaimBinding,
    EnvelopePolicy, Pending,
};
use super::upsert::{creator_stamp, upsert_stored_input};
use super::{authorize_target, commit_effect, host_failure, recorded_call};

pub(super) const MAX_NAMING_SERIES_RETRIES: usize = 128;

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
    let binding = super::types::ClaimBinding::Unclaimed;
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

/// Refuse caller-supplied ids or direct writes targeting a `produces`
/// binding's declared naming series; returns whether any `produces` binding
/// allocates from a naming series.
pub(super) fn validate_v2_series_bindings<X>(
    catalog: &TypeCatalog<'_>,
    bindings: &[norn_ir::v2::claims::ResourceBinding],
    written: &BTreeSet<(&str, &PropertyId)>,
    ids: &BTreeMap<String, String>,
) -> Result<bool, ActionRefusal<X>> {
    let mut has_series = false;
    for binding in bindings {
        if binding.mode != norn_ir::v2::claims::BindingMode::Produce {
            continue;
        }
        let Some(series) = type_series(catalog, &binding.object_type) else {
            continue;
        };
        has_series = true;
        if ids.contains_key(&binding.name) || series.key_properties.len() != 1 {
            return Err(ActionRefusal::InvalidInput {
                field: format!("ids.{}", binding.name),
            });
        }
        if let [property] = series.key_properties
            && BTreeSet::contains(written, &(binding.name.as_str(), property))
        {
            return Err(ActionRefusal::InvalidInput {
                field: property.as_str().to_owned(),
            });
        }
    }
    Ok(has_series)
}

/// One naming-series allocation bound to a v2 `produces` row.
pub(super) struct V2SeriesAllocation {
    pub(super) binding: String,
    pub(super) property: PropertyId,
    pub(super) candidate: SeriesCandidate,
    pub(super) scope_label: norn_ir::v2::label::LabelSet,
    pub(super) scope_paths: Vec<norn_ir::v2::core::ReadPath>,
}

/// Allocate the next naming-series identifier for one v2 `produces` binding
/// without persisting the counter yet; the caller commits `candidate.counter_write`
/// and `candidate.event` atomically with the v2 commit.
pub(super) fn allocate_v2_candidate<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    binding: &str,
    object_type: &ObjectTypeName,
    proposed_values: &JsonObject,
    now_millis: u64,
) -> Result<V2SeriesAllocation, ActionRefusal<H::Error>> {
    let Some(series) = type_series(catalog, object_type) else {
        return Err(ActionRefusal::InvalidInput {
            field: format!("ids.{binding}"),
        });
    };
    let [property] = series.key_properties else {
        return Err(ActionRefusal::InvalidInput {
            field: format!("ids.{binding}"),
        });
    };
    let scope = if series.declaration.scope_fields.is_empty() {
        BTreeMap::new()
    } else {
        let base_values = catalog
            .effective_object_values(object_type, proposed_values)
            .map_err(|error| {
                ActionRefusal::Decision(DecisionRefusal::InvalidOutput {
                    reason: format!("the effective values for {}: {error}", object_type.as_str()),
                })
            })?;
        scope_from_values(series.declaration, &base_values)
            .map_err(|reason| ActionRefusal::Decision(DecisionRefusal::InvalidOutput { reason }))?
    };
    let candidate = prepare_candidate(
        host,
        catalog,
        object_type,
        series.owner,
        series.key_name,
        series.key_properties,
        series.declaration,
        &scope,
        now_millis,
    )
    .map_err(ActionRefusal::Decision)?;
    Ok(V2SeriesAllocation {
        binding: binding.to_owned(),
        property: property.clone(),
        candidate,
        scope_label: norn_ir::v2::label::LabelSet::default(),
        scope_paths: Vec::new(),
    })
}

/// Match a recorded v2 call that generated one or more naming-series keys.
pub(super) fn recorded_v2_generated_call<X>(
    recorded: &FactState,
    call: &ActionCall<'_>,
    trigger_type: &ObjectTypeName,
    fixed_trigger: Option<&FactKey>,
) -> Result<Option<ActionCallRecord>, ActionRefusal<X>> {
    match recorded_call(recorded) {
        Recorded::Empty => Ok(None),
        Recorded::Record(record)
            if record.effect_kind() == Some("v2")
                && record.binds_same_generated_call(
                    &call.action.action_id,
                    trigger_type,
                    &call.input,
                    &call.actor,
                    call.trace.as_ref(),
                )
                && fixed_trigger.is_none_or(|key| record.object == *key) =>
        {
            Ok(Some(record))
        }
        Recorded::Record(_) | Recorded::Unreadable => Err(ActionRefusal::IdempotencyConflict {
            key: call.idempotency_key.clone(),
        }),
    }
}

/// Authorize a replayed v2 naming-series call against its committed trigger row.
pub(super) fn authorize_v2_generated_replay<H: CellHost + ?Sized>(
    host: &H,
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
    record: &ActionCallRecord,
) -> Result<(), ActionRefusal<H::Error>> {
    let state = host.load(&record.object).map_err(host_failure)?;
    authorizer
        .authorize(&ActionAuthzRequest {
            action: call.action,
            scope: &call.scope,
            actor: &call.actor,
            input: &call.input,
            target: &record.object,
            target_values: state.values.as_ref(),
        })
        .map_err(|denial| match denial {
            ActionDenial::Invisible => ActionRefusal::TargetNotFound,
            ActionDenial::Forbidden { reason } => ActionRefusal::PermissionDenied { reason },
        })
}

/// Register each allocated naming-series property's sink, write site, and
/// scope-derived `commit_pc` / `write_set_pc` labels (preserving row and link
/// lineage expressions for every scope read path).
pub(super) fn summarize_v2_series(
    allocations: &[V2SeriesAllocation],
    sink_label: impl Fn(&ObjectTypeName, &str) -> norn_ir::v2::label::LabelSet,
    rows: &BTreeMap<norn_ir::v2::core::ReadPath, (FactKey, FactVersion)>,
    links: &BTreeMap<norn_ir::v2::core::ReadPath, Vec<LinkKey>>,
    sinks: &mut BTreeMap<(ObjectTypeName, PropertyId), norn_ir::v2::label::LabelSet>,
    summary: &mut norn_ir::v2::label::IfcSummary,
) {
    use norn_ir::v2::idx::{Idx as _, ValueId};
    use norn_ir::v2::label::{LabelExpr, LabelSet, WriteSite};

    let mut extra_pc = Vec::new();
    for alloc in allocations {
        let object_type = &alloc.candidate.target.object_type;
        let label = sink_label(object_type, alloc.property.as_str());
        sinks.insert((object_type.clone(), alloc.property.clone()), label);
        let mut parts = Vec::new();
        if alloc.scope_label != LabelSet::default() {
            parts.push(LabelExpr::Static {
                label: alloc.scope_label.clone(),
            });
        }
        for path in &alloc.scope_paths {
            parts.push(super::v2_labels::occurrences(
                path,
                Vec::new(),
                rows,
                links,
            ));
        }
        let has_scope = !parts.is_empty();
        let scope_expr = if has_scope {
            LabelExpr::Join { parts }
        } else {
            LabelExpr::Static {
                label: LabelSet::default(),
            }
        };
        if has_scope {
            extra_pc.push(scope_expr.clone());
        }
        summary.writes.push(WriteSite {
            object_type: object_type.clone(),
            property: alloc.property.clone(),
            value: ValueId::from_raw(0),
            label: scope_expr,
        });
    }
    if !extra_pc.is_empty() {
        let mut commit = vec![summary.commit_pc.clone()];
        commit.extend(extra_pc.iter().cloned());
        summary.commit_pc = LabelExpr::Join { parts: commit };
        let mut write_set = vec![summary.write_set_pc.clone()];
        write_set.extend(extra_pc);
        summary.write_set_pc = LabelExpr::Join { parts: write_set };
    }
}

/// Insert each allocated naming-series property into `changed`, refusing if a
/// write or receipt already supplied that property.
pub(super) fn apply_v2_series_writes<X>(
    allocations: &[V2SeriesAllocation],
    changed: &mut BTreeMap<String, JsonObject>,
) -> Result<(), ActionRefusal<X>> {
    for alloc in allocations {
        let row = changed.entry(alloc.binding.clone()).or_default();
        if row.contains_key(alloc.property.as_str()) {
            return Err(ActionRefusal::InvalidInput {
                field: alloc.property.as_str().to_owned(),
            });
        }
        row.insert(
            alloc.property.as_str().to_owned(),
            RuntimeValue::String(alloc.candidate.target.key.clone()),
        );
    }
    Ok(())
}

/// Stage counter writes and allocation events into the commit, returning the
/// skipped collision-probe reads, every CAS key that triggers a series retry
/// on conflict, and the target keys matching the appended summary writes.
pub(super) fn stage_v2_series_commit(
    allocations: Vec<V2SeriesAllocation>,
    events: &mut Vec<FactEvent>,
    fact_writes: &mut Vec<FactWrite>,
) -> (Vec<FactExpectation>, BTreeSet<FactKey>, Vec<FactKey>) {
    let mut skipped_reads = Vec::new();
    let mut conflict_keys = BTreeSet::new();
    let mut targets = Vec::with_capacity(allocations.len());
    for alloc in allocations {
        let candidate = alloc.candidate;
        targets.push(candidate.target.clone());
        conflict_keys.insert(candidate.target);
        conflict_keys.insert(candidate.counter_write.key.clone());
        for read in &candidate.skipped_reads {
            conflict_keys.insert(read.key.clone());
        }
        events.push(candidate.event);
        fact_writes.push(candidate.counter_write);
        skipped_reads.extend(candidate.skipped_reads);
    }
    (skipped_reads, conflict_keys, targets)
}

/// Resolution of a failed v2 commit attempt.
pub(super) enum V2CommitRetry {
    Replayed(Box<ActionCallRecord>),
    Retry,
    Refuse,
}

/// Classify a v2 commit error for idempotent replay or naming-series CAS retry.
pub(super) fn classify_v2_commit_error<H: CellHost + ?Sized>(
    host: &H,
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
    (record_key, record): (&FactKey, &ActionCallRecord),
    (has_series, trigger_type, fixed_trigger, series_conflict_keys): (
        bool,
        &ObjectTypeName,
        Option<&FactKey>,
        &BTreeSet<FactKey>,
    ),
    error: &CommitError<H::Error>,
) -> Result<V2CommitRetry, ActionRefusal<H::Error>> {
    if matches!(
        error,
        CommitError::Conflict { .. } | CommitError::NotPending { .. }
    ) {
        let raced = host.load(record_key).map_err(host_failure)?;
        if has_series {
            if let Some(existing) =
                recorded_v2_generated_call(&raced, call, trigger_type, fixed_trigger)?
            {
                authorize_v2_generated_replay(host, call, authorizer, &existing)?;
                return Ok(V2CommitRetry::Replayed(Box::new(existing)));
            }
            if matches!(
                error,
                CommitError::Conflict { key, .. } if series_conflict_keys.contains(key)
            ) {
                return Ok(V2CommitRetry::Retry);
            }
        } else if let Some(ActionOutcome::Replayed { record }) =
            super::replay(&raced, record, &call.idempotency_key)?
        {
            return Ok(V2CommitRetry::Replayed(Box::new(record)));
        }
    }
    Ok(V2CommitRetry::Refuse)
}
