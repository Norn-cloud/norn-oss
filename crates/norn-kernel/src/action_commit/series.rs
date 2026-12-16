#![doc = " V2 naming-series allocation and replay support."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ObjectTypeName, PropertyId, RuntimeValue};

use crate::cell_host::{
    CellHost, CommitError, FactExpectation, FactKey, FactState, FactVersion, FactWrite, JsonObject,
    LinkKey,
};
use crate::decision_commit::{DecisionRefusal, FactEvent, TypeCatalog};
use crate::naming_series::{SeriesCandidate, prepare_candidate, scope_from_values, type_series};
use crate::replay_decision::Recorded;

use super::types::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallRecord, ActionDenial,
    ActionOutcome, ActionRefusal,
};
use super::{host_failure, recorded_call};

pub(super) const MAX_NAMING_SERIES_RETRIES: usize = 128;

#[doc = " Reject caller-supplied ids or writes to a naming-series generated key on v2"]
#[doc = " `produces` bindings, and return whether any `produces` binding uses a series."]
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

#[doc = " One naming-series allocation bound to a v2 `produces` row."]
pub(super) struct V2SeriesAllocation {
    pub(super) binding: String,
    pub(super) property: PropertyId,
    pub(super) candidate: SeriesCandidate,
    pub(super) scope_label: norn_ir::v2::label::LabelSet,
    pub(super) scope_paths: Vec<norn_ir::v2::core::ReadPath>,
}

#[doc = " Allocate the next naming-series identifier for one v2 `produces` binding"]
#[doc = " without persisting the counter yet."]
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
        scope_from_values(series.declaration, proposed_values)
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

#[doc = " Match a recorded v2 call that generated one or more naming-series keys."]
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

#[doc = " Authorize a replayed v2 naming-series call against its committed trigger row."]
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

#[doc = " Register each allocated naming-series property's sink, write site, and"]
#[doc = " scope-derived `commit_pc` / `write_set_pc` labels."]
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
            parts.push(super::v2_labels::occurrences(path, Vec::new(), rows, links));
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

#[doc = " Insert each allocated naming-series property into `changed`."]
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

#[doc = " Stage counter writes and allocation events into the commit."]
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

#[doc = " Resolution of a failed v2 commit attempt."]
pub(super) enum V2CommitRetry {
    Replayed(Box<ActionCallRecord>),
    Retry,
    Refuse,
}

#[doc = " Classify a v2 commit error for idempotent replay or naming-series CAS retry."]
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
