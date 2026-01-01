//! Whole-type grain/linked-target admission and concrete-row verification for
//! sidecar analytics answers (`EngineQuestions`).

use std::collections::BTreeMap;

use norn_cell::compute::{ALL_MEMBERS, QueryResult, RowVisibilityRole};
use norn_cell::engine::SqlEngine;
use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use norn_cell::{CellError, CellStore, KnowledgeCutoff, ObjectRecord, StoreReader};
use norn_checker::metric::compute::QuestionPlan;

/// Synthetic gate record for whole-type probes and flat loaded-dataset rows.
fn gate_record(grain: &str, id: &str, scope: &str) -> ObjectRecord {
    ObjectRecord {
        object_type: grain.to_owned(),
        id: id.to_owned(),
        scope: scope.to_owned(),
        version: 0,
        values: BTreeMap::new(),
    }
}

/// Check `GrainProbe` `ALL_MEMBERS` clearance across the declared root grain
/// and every concrete subtype descendant in `store.model()`, since the
/// analytical mirror for `grain` includes rows of every descendant subtype.
pub(super) fn grain_admitted<E: SqlEngine>(
    store: &CellStore<E>,
    grain: &str,
    scope: &str,
    visible: &mut dyn FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError>,
) -> Result<bool, CellError> {
    for grain_type in crate::flow_question::type_and_descendants(store.model(), grain) {
        if !visible(
            &gate_record(&grain_type, ALL_MEMBERS, scope),
            RowVisibilityRole::GrainProbe,
        )? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Check `LinkedTargetProbe` `ALL_MEMBERS` clearance across the declared linked
/// target type and every concrete subtype descendant in `store.model()`.
pub(super) fn linked_targets_admitted<E: SqlEngine>(
    store: &CellStore<E>,
    plan: &QuestionPlan,
    scope: &str,
    visible: &mut dyn FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError>,
) -> Result<bool, CellError> {
    let Some(link) = plan.time_link() else {
        return Ok(true);
    };
    for target_type in
        crate::flow_question::type_and_descendants(store.model(), link.target_type.as_str())
    {
        if !visible(
            &gate_record(&target_type, ALL_MEMBERS, scope),
            RowVisibilityRole::LinkedTargetProbe,
        )? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Same-snapshot verification that every listed member's concrete linked target
/// row clears `visible(..., RowVisibilityRole::LinkedTarget)`. Compact sidecar
/// buckets (`member_count.is_some() && members.is_empty()`, above the exact
/// scan bound) proceed only under the policy-backed unconditional whole-type
/// clearance verified by [`linked_targets_admitted`].
pub(super) fn linked_rows_admitted<E: SqlEngine>(
    store: &CellStore<E>,
    plan: &QuestionPlan,
    result: &QueryResult,
    visible: &mut (dyn FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError> + '_),
) -> Result<bool, CellError> {
    let Some(link) = plan.time_link() else {
        return Ok(true);
    };
    let reader = store.read();
    if reader.head_commit_seq()? != result.known_as_of {
        return Ok(false);
    }
    let grain = plan.grain().as_str();
    let world = &result.context.world;
    for row in result.rows.values() {
        if row.members.is_empty() {
            if row.member_count.is_some() {
                continue;
            }
            return Ok(false);
        }
        for id in row.members.keys() {
            let Some(targets) =
                reader.link_targets(world, grain, link.link.as_str(), id, 2, 65_536)?
            else {
                return Ok(false);
            };
            let [target_id] = targets.as_slice() else {
                return Ok(false);
            };
            let Some(target) = reader.object(world, link.target_type.as_str(), target_id)? else {
                return Ok(false);
            };
            if !visible(&target, RowVisibilityRole::LinkedTarget)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn snapshot_to_record(
    reader: &StoreReader<'_, impl SqlEngine>,
    grain: &str,
    scope: &str,
    version: u64,
    snapshot: &norn_cell::FactSnapshot,
) -> Option<ObjectRecord> {
    let values = snapshot.values.clone()?;
    if snapshot.version != version
        || snapshot.scope != scope
        || !reader.model().is_a(&snapshot.object_type, grain)
    {
        return None;
    }
    Some(ObjectRecord {
        object_type: snapshot.object_type.clone(),
        id: snapshot.key.clone(),
        scope: snapshot.scope.clone(),
        version: snapshot.version,
        values,
    })
}

/// Resolve one mirrored member's verified concrete record (concrete subtype
/// `object_type` and attributes) at `(known_as_of, cutoff)`.
///
/// - For ordinary (non-`as_of`) live questions, requires the live head record
///   at `known_as_of` to match `version` without falling through to superseded
///   retained evidence.
/// - For ordinary (non-`as_of`) historical questions, requires the incarnation
///   selected at `cutoff` (`fact_evidence_known_at_with_budget`) to match
///   `version` so superseded versions within the cutoff cannot pass.
/// - For effective-time `as_of` snapshot questions, preserves effective-time
///   incarnation lookup bounded by `(known_as_of, cutoff)`.
fn resolve_mirrored_member<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    (world, grain, scope): (&str, &str, &str),
    (id, version): (&str, u64),
    (known_as_of, cutoff, is_as_of): (u64, Option<KnowledgeCutoff>, bool),
    budget: &mut DecodeBudget,
) -> Result<Option<ObjectRecord>, CellError> {
    if !is_as_of {
        if let Some(c) = cutoff {
            let norn_cell::HistoricalEvidence::Found(evidence) =
                reader.fact_evidence_known_at_with_budget(world, grain, id, c, budget)?
            else {
                return Ok(None);
            };
            return Ok(snapshot_to_record(
                reader,
                grain,
                scope,
                version,
                evidence.snapshot(),
            ));
        }
        if reader.head_commit_seq()? != known_as_of {
            return Ok(None);
        }
        let Some(rec) = reader.object(world, grain, id)? else {
            return Ok(None);
        };
        return Ok((rec.version == version
            && rec.scope == scope
            && reader.model().is_a(&rec.object_type, grain))
        .then_some(rec));
    }
    if cutoff.is_none()
        && reader.head_commit_seq()? == known_as_of
        && let Some(rec) = reader.object(world, grain, id)?
        && rec.version == version
    {
        return Ok(
            (rec.scope == scope && reader.model().is_a(&rec.object_type, grain)).then_some(rec),
        );
    }
    let Ok(Some(evidence)) =
        reader.fact_version_evidence_with_budget(world, grain, id, version, budget)
    else {
        return Ok(None);
    };
    let receipt = evidence.receipt();
    let max_commit = cutoff.map_or(known_as_of, |c| c.frontier);
    if receipt.body.commit_seq > max_commit
        || cutoff.is_some_and(|c| receipt.body.logical_time > c.recorded_at.as_millis())
    {
        return Ok(None);
    }
    Ok(snapshot_to_record(
        reader,
        grain,
        scope,
        version,
        evidence.snapshot(),
    ))
}

/// Gate each listed mirrored member against its verified concrete record,
/// returning `Ok(false)` when any member cannot be resolved or fails
/// authorization so `EngineQuestions` falls back to exact evaluation. Loaded
/// datasets (`is_dataset == true`) have no concrete cell records; they rely
/// solely on whole-type unconditional `GrainProbe` clearance (and withhold
/// inline Values whenever `Values` is conditional) rather than authorizing
/// synthetic empty-attribute records. Then count disputed members
/// (SOURCE-AGREE-1) with the exact engine's own function.
pub(super) fn finish_answer<E: SqlEngine>(
    store: &CellStore<E>,
    plan: &QuestionPlan,
    result: &mut QueryResult,
    cutoff: Option<KnowledgeCutoff>,
    is_dataset: bool,
    visible: &mut (dyn FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError> + '_),
) -> Result<bool, CellError> {
    if !is_dataset {
        let grain = plan.grain().as_str();
        let scope = result.context.scope.clone();
        let reader = store.read();
        let is_as_of = plan.as_of();
        let mut budget = DecodeBudget::new(&ReactiveLimits::from_profile(
            &norn_ir::ResourceLimitProfile::norn_limits_v1(),
        ));
        for row in result.rows.values() {
            for (id, member) in &row.members {
                let Some(concrete) = resolve_mirrored_member(
                    &reader,
                    (&result.context.world, grain, &scope),
                    (id, member.version),
                    (result.known_as_of, cutoff, is_as_of),
                    &mut budget,
                )?
                else {
                    return Ok(false);
                };
                if !visible(&concrete, RowVisibilityRole::Grain)? {
                    return Ok(false);
                }
            }
        }
    }
    result.source_disagreements = store.answer_source_disagreements_with_role(
        plan,
        &result.context.clone(),
        (result.known_as_of, cutoff),
        visible,
    )?;
    Ok(true)
}
