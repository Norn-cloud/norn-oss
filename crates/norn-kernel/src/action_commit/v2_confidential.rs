#![doc = " Runtime enforcement of confidential atomic outcome semantics for typed v2 actions."]
#![doc = ""]
#![doc = " When a v2 action declares `confidentialOutcome` markings `L_out`:"]
#![doc = " - `resolve_outcome_label` validates that `L_out` is trusted, non-public, non-empty,"]
#![doc = "   and declared (rejecting explicit empty `confidentialOutcome: []`)."]
#![doc = " - `check_runtime_effects` provides defense-in-depth fail-closed enforcement that only"]
#![doc = "   `pin` bindings on existing rows are used (preventing claim/existence oracles), no"]
#![doc = "   external command, timer, receipt consumption, naming series, link write, owned-row"]
#![doc = "   mutation, unmarked write, unmarked transfer, approval-requiring write law, or public"]
#![doc = "   lifecycle transition can observe the commit-versus-refusal bit."]
#![doc = " - For every post-guard refusal (whether triggered by an uncleared or a cleared caller),"]
#![doc = "   `commit_confidential_refusal` persists an atomic no-op refusal record (re-writing"]
#![doc = "   existing written rows with unchanged values and identical split lineage, and stamping"]
#![doc = "   `norn.ActionCall` with `>= L_out`) so object versions, `commit_seq`, markings, and"]
#![doc = "   idempotency slots advance identically across commit and refusal."]
#![doc = " - Uncleared callers receive an opaque constant-shape `Accepted` receipt, while cleared"]
#![doc = "   callers observe the true committed receipt or typed refusal directly."]

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::closure::UnknownPolicy;
use norn_ir::v2::label::{IfcSummary, IntegrityLevel, LabelSet};
use norn_ir::{JsonValue, MarkingId, ObjectTypeName};

use crate::cell_host::{
    CellCommit, CellHost, FactExpectation, FactKey, FactMutation, FactState, FactWrite, JsonObject,
};
use crate::decision_commit::{DecisionRefusal, FactEvent, TypeCatalog};
use crate::refusal::RefusalCategory;

use super::super::approval::{PreparedCommit, PreparedIntent, bind_approved_intent};
use super::super::receipt::ActionReferenceReads;
use super::super::types::{
    ActionAuthorizer, ActionCall, ActionCallRecord, ActionOutcome, ActionRefusal,
    CONFIDENTIAL_REFUSED_EFFECT,
};
use super::super::v2_commit::V2Admitted;
use super::effects::Clauses;
use super::lineage;
use super::rules::{ActionDecl, LinkLog, RefusalDecl, Snapshot, V2Policy};
use super::{Bound, Refused, invalid, typed, unwired};

#[doc = " Whether the caller holds `norn.reveal` clearance covering the action's `confidentialOutcome`."]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OutcomeClearance {
    Cleared,
    Uncleared,
}

#[doc = " Validate and resolve `confidentialOutcome` markings into a trusted, non-public `LabelSet`."]
#[doc = " Omitted (`None`) means a public outcome; an explicit empty array (`Some([])`) fails closed."]
pub(super) fn resolve_outcome_label<X>(
    labels: &LabelCatalog,
    markings: Option<&[MarkingId]>,
) -> Result<Option<LabelSet>, Refused<X>> {
    let Some(markings) = markings else {
        return Ok(None);
    };
    if markings.is_empty() {
        return Err(typed(
            "ifc.v2.flow",
            RefusalCategory::Permission,
            "confidentialOutcome must carry at least one non-public marking",
        ));
    }
    let label = labels
        .label(markings)
        .map_err(|unknown| unwired(&format!("undeclared marking {}", unknown.0.as_str())))?;
    if matches!(label.integrity, IntegrityLevel::Untrusted) {
        return Err(typed(
            "ifc.v2.flow",
            RefusalCategory::Permission,
            "confidentialOutcome cannot include untrusted markings",
        ));
    }
    if labels.flows_to(&label, &LabelSet::default()) {
        return Err(typed(
            "ifc.v2.flow",
            RefusalCategory::Permission,
            "confidentialOutcome must carry at least one non-public marking",
        ));
    }
    Ok(Some(label))
}

#[doc = " Declared `confidentialOutcome` marking identifiers to stamp onto `norn.ActionCall`."]
pub(super) fn outcome_marking_ids(decl: &ActionDecl) -> BTreeSet<String> {
    decl.confidential_outcome
        .iter()
        .flatten()
        .map(|id| id.as_str().to_owned())
        .collect()
}

#[doc = " Attach `confidentialOutcome` markings onto a write-lineage proof so `norn.ActionCall`"]
#[doc = " always carries `>= L_out` regardless of `trigger_row`'s markings."]
pub(super) fn attach_outcome_markings<X>(
    decl: &ActionDecl,
    outcome_label: Option<&LabelSet>,
    proof: Option<ActionReferenceReads>,
) -> Result<Option<ActionReferenceReads>, Refused<X>> {
    if outcome_label.is_none() {
        return Ok(proof);
    }
    let proof = proof.ok_or_else(|| unwired("confidentialOutcome requires write lineage proof"))?;
    Ok(Some(
        proof.with_action_call_markings(outcome_marking_ids(decl)),
    ))
}

fn has_owned_rows_decl(raw: &JsonValue) -> bool {
    let JsonValue::Object(ext) = raw else {
        return false;
    };
    let Some(JsonValue::Object(action)) = ext.get("action") else {
        return false;
    };
    matches!(action.get("ownedRows"), Some(JsonValue::Array(items)) if !items.is_empty())
}

#[doc = " Defense-in-depth fail-closed checks on every effect of a confidential-outcome action."]
pub(super) fn check_runtime_effects<X>(
    (decl, raw): (&ActionDecl, &JsonValue),
    clauses: &Clauses,
    policy: &V2Policy,
    labels: &LabelCatalog,
    l_out: &LabelSet,
    (has_series, types, owned_rows): (bool, &BTreeMap<&str, &ObjectTypeName>, &[Bound]),
) -> Result<(), Refused<X>> {
    let deny = |msg: &str| Err(typed("ifc.v2.flow", RefusalCategory::Permission, msg));
    if has_series {
        return deny("confidentialOutcome cannot allocate naming-series counters");
    }
    if clauses.has_confidential_disallowed_effects() {
        return deny(
            "confidentialOutcome cannot emit commands, timers, receipts, linkWrites, or templates",
        );
    }
    if has_owned_rows_decl(raw) || !owned_rows.is_empty() {
        return deny("confidentialOutcome cannot mutate ownedRows");
    }
    for binding in &decl.contract.bindings {
        if binding.mode != BindingMode::Pin {
            return deny("confidentialOutcome only permits pin bindings on existing rows");
        }
    }
    let row_covers = |ty: &ObjectTypeName| labels.flows_to(l_out, &policy.object_label(labels, ty));
    for write in &decl.writes {
        let Some(ty) = types.get(write.binding.as_str()) else {
            return deny("confidentialOutcome write names an unbound object");
        };
        let sink = policy.label(labels, ty, write.property.as_str());
        if !labels.flows_to(l_out, &sink) {
            return deny("confidentialOutcome cannot write a property below outcome markings");
        }
        let is_lifecycle = policy
            .lifecycles
            .get(*ty)
            .into_iter()
            .flatten()
            .any(|lc| lc.property == write.property.as_str());
        if is_lifecycle && !row_covers(ty) {
            return deny("confidentialOutcome cannot transition lifecycle on an unmarked object");
        }
        if policy
            .laws
            .get(*ty)
            .into_iter()
            .flatten()
            .any(|law| law.on_unknown.effective() == UnknownPolicy::RequireApproval)
        {
            return deny(
                "confidentialOutcome cannot write an object governed by an approval-requiring write law",
            );
        }
    }
    for (binding_name, prop) in clauses.transfer_sides() {
        let Some(ty) = types.get(binding_name) else {
            return deny("confidentialOutcome transfer names an unbound object");
        };
        let sink = policy.label(labels, ty, prop);
        if !labels.flows_to(l_out, &sink) {
            return deny("confidentialOutcome transfer property does not cover outcome markings");
        }
    }
    Ok(())
}

#[doc = " Pre-guard check that no two aliased bindings resolving to the same row write the same property."]
pub(super) fn check_alias_write_conflicts<X>(
    decl: &ActionDecl,
    written: &[&Bound],
) -> Result<(), Refused<X>> {
    let mut props_by_binding: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for write in &decl.writes {
        props_by_binding
            .entry(write.binding.as_str())
            .or_default()
            .insert(write.property.as_str());
    }
    let mut props_by_key: BTreeMap<&FactKey, BTreeSet<&str>> = BTreeMap::new();
    for row in written.iter().copied() {
        let props = props_by_key.entry(&row.key).or_default();
        if let Some(row_props) = props_by_binding.get(row.name.as_str()) {
            for prop in row_props {
                if !props.insert(*prop) {
                    return Err(invalid("$ids"));
                }
            }
        }
    }
    Ok(())
}

#[doc = " Project an idempotent replay for the caller: uncleared callers always receive"]
#[doc = " `Replayed` (which the API renders identically to a committed call), while cleared"]
#[doc = " callers retrying a recorded confidential refusal observe the recorded refusal."]
fn replay_for_caller<X>(
    outcome: ActionOutcome,
    clearance: OutcomeClearance,
    current_outcome_markings: &BTreeSet<String>,
    recorded_outcome_markings: Option<&BTreeSet<String>>,
    refusals: &[RefusalDecl],
) -> Result<ActionOutcome, Refused<X>> {
    if clearance == OutcomeClearance::Cleared
        && let ActionOutcome::Replayed { ref record } = outcome
        && record.attribution.effect_kind.as_deref() == Some(CONFIDENTIAL_REFUSED_EFFECT)
        && same_outcome_markings(current_outcome_markings, recorded_outcome_markings)
    {
        let code = record
            .transition
            .strip_prefix("refused:")
            .unwrap_or("confidential.refused");
        return match code {
            "authz.denied" => Err(ActionRefusal::PermissionDenied {
                reason: "the recorded confidential call was refused".to_owned(),
            }),
            "object.not_found" => Err(ActionRefusal::TargetNotFound),
            other => {
                let category = refusals
                    .iter()
                    .find(|refusal| refusal.code == other)
                    .map_or(RefusalCategory::Precondition, |refusal| refusal.category);
                Err(typed(
                    other,
                    category,
                    "the recorded confidential call was refused",
                ))
            }
        };
    }
    Ok(outcome)
}

#[doc = " Apply replay confidentiality uniformly. Successful replays are checked by the API"]
#[doc = " projection path; only recorded confidential refusals need a kernel-side marking read"]
#[doc = " before deciding whether their typed refusal may be returned."]
pub(super) fn project_replay<H: CellHost + ?Sized>(
    host: &H,
    record_key: &FactKey,
    outcome: ActionOutcome,
    clearance: OutcomeClearance,
    current_outcome_markings: &BTreeSet<String>,
    known_version: Option<crate::cell_host::FactVersion>,
    refusals: &[RefusalDecl],
) -> Result<ActionOutcome, Refused<H::Error>> {
    let markings = match &outcome {
        ActionOutcome::Replayed { record }
            if record.attribution.effect_kind.as_deref() == Some(CONFIDENTIAL_REFUSED_EFFECT) =>
        {
            known_version
                .or_else(|| host.load(record_key).ok().map(|state| state.version))
                .and_then(|version| {
                    host.fact_property_markings(record_key, version, Some(&[]))
                        .ok()
                        .flatten()
                })
        }
        ActionOutcome::Committed { .. } | ActionOutcome::Replayed { .. } => None,
    };
    replay_for_caller(
        outcome,
        clearance,
        current_outcome_markings,
        markings.as_ref(),
        refusals,
    )
}

fn same_outcome_markings(current: &BTreeSet<String>, recorded: Option<&BTreeSet<String>>) -> bool {
    !current.is_empty() && recorded == Some(current)
}

#[doc = " Classify any post-guard refusal arising inside `staged_turn` for a"]
#[doc = " `confidentialOutcome` action so it folds into `commit_confidential_refusal`"]
#[doc = " rather than escaping as a distinct HTTP status oracle. Only host and"]
#[doc = " optimistic-concurrency errors bypass refusal folding."]
pub(super) fn confidential_refusal_code<X>(error: &Refused<X>) -> Option<&str> {
    match error {
        ActionRefusal::V2Domain { refusal, .. } => Some(refusal.code.as_str()),
        ActionRefusal::PermissionDenied { .. } => Some("authz.denied"),
        ActionRefusal::TargetNotFound => Some("object.not_found"),
        ActionRefusal::V2Refused { .. } => Some("v2.refused"),
        ActionRefusal::InvalidInput { .. } => Some("action.invalid_input"),
        ActionRefusal::MissingScope { .. }
        | ActionRefusal::UnsupportedEffect { .. }
        | ActionRefusal::SliceObjectMissing { .. }
        | ActionRefusal::StalePreconditionRead { .. }
        | ActionRefusal::ApprovedIntentChanged
        | ActionRefusal::IdempotencyConflict { .. }
        | ActionRefusal::ReceiptRefused { .. }
        | ActionRefusal::Decision(_) => None,
    }
}

#[doc = " Pre-evaluated snapshot references needed to commit a confidential refusal."]
pub(super) struct RefusalCommit<'a> {
    pub(super) decl: &'a ActionDecl,
    pub(super) bound: &'a [Bound],
    pub(super) written: &'a [&'a Bound],
    pub(super) trigger_row: &'a Bound,
    pub(super) record_key: &'a FactKey,
    pub(super) recorded: &'a FactState,
    pub(super) record: &'a ActionCallRecord,
    pub(super) snapshot: &'a Snapshot,
    pub(super) log: &'a LinkLog,
    pub(super) summary: &'a IfcSummary,
}

#[doc = " Handle a post-guard refusal on a `confidentialOutcome` action: ALWAYS persist"]
#[doc = " the identical no-op write footprint (advancing versions, `commit_seq`, and"]
#[doc = " the marked `norn.ActionCall` slot identically to commit), then return the"]
#[doc = " opaque outcome for uncleared callers or the exact typed refusal for cleared callers."]
pub(super) fn handle_staged_refusal<H>(
    (host, catalog, call, authorizer): (
        &mut H,
        &TypeCatalog<'_>,
        &ActionCall<'_>,
        &dyn ActionAuthorizer,
    ),
    ctx: &RefusalCommit<'_>,
    (pre_admitted, clearance, refusals): (V2Admitted, OutcomeClearance, &[RefusalDecl]),
    capture: Option<&mut Option<PreparedIntent>>,
    error: Refused<H::Error>,
) -> Result<Option<ActionOutcome>, Refused<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let Some(code) = confidential_refusal_code(&error).map(str::to_owned) else {
        return Err(error);
    };
    if clearance == OutcomeClearance::Cleared && capture.is_some() {
        return Err(error);
    }
    let committed = commit_confidential_refusal(
        (&mut *host, catalog, call, authorizer),
        ctx,
        pre_admitted,
        capture,
        &code,
    )?;
    match committed {
        None => Ok(None),
        Some(outcome) if clearance == OutcomeClearance::Uncleared => Ok(Some(outcome)),
        Some(ActionOutcome::Committed { .. }) => Err(error),
        Some(replayed @ ActionOutcome::Replayed { .. }) => project_replay(
            &*host,
            ctx.record_key,
            replayed,
            OutcomeClearance::Cleared,
            &outcome_marking_ids(ctx.decl),
            None,
            refusals,
        )
        .map(Some),
    }
}

#[doc = " Commit an atomic no-op confidential refusal: re-write existing written rows with"]
#[doc = " unchanged values and split lineage, stamp `norn.ActionCall` with `L_out`, record"]
#[doc = " the idempotency slot with [`CONFIDENTIAL_REFUSED_EFFECT`], and fence every read"]
#[doc = " and claim."]
fn commit_confidential_refusal<H>(
    (host, catalog, call, authorizer): (
        &mut H,
        &TypeCatalog<'_>,
        &ActionCall<'_>,
        &dyn ActionAuthorizer,
    ),
    ctx: &RefusalCommit<'_>,
    mut admitted: V2Admitted,
    capture: Option<&mut Option<PreparedIntent>>,
    refusal_code: &str,
) -> Result<Option<ActionOutcome>, Refused<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let mut record = ctx.record.clone();
    record.attribution.effect_kind = Some(CONFIDENTIAL_REFUSED_EFFECT.to_owned());
    record.transition = format!("refused:{refusal_code}");
    let mut commit = build_refusal_commit::<H>(ctx, &record);
    lineage::fence(&mut commit, ctx.snapshot, ctx.bound, ctx.log);
    let written_keys: BTreeSet<&FactKey> = commit.writes.iter().map(|w| &w.key).collect();
    admitted.drop_written_pin_fences(&written_keys);
    bind_refusal_intent::<H>(call, ctx, &commit, &admitted, capture)?;
    let (filtered_summary, targets) =
        filtered_lineage(ctx.decl, ctx.bound, ctx.summary, &written_keys);
    let proof = lineage::proof(
        catalog,
        &commit,
        &ctx.snapshot.0,
        &filtered_summary,
        &targets,
    )
    .ok_or_else(|| unwired("confidentialOutcome requires write lineage proof"))?
    .with_action_call_markings(outcome_marking_ids(ctx.decl));
    let target = ctx.trigger_row.key.clone();
    match host.commit_v2(commit, &admitted, None, Some(proof), None) {
        Ok(receipt) => {
            let target_version = receipt
                .written
                .iter()
                .find(|written| written.key == target)
                .map_or(ctx.trigger_row.state.version, |written| written.version);
            Ok(Some(ActionOutcome::Committed {
                receipt,
                record,
                target_version,
            }))
        }
        Err(error) => classify_refusal_error(host, call, authorizer, ctx, &record, error),
    }
}

fn build_refusal_commit<H: CellHost + ?Sized>(
    ctx: &RefusalCommit<'_>,
    record: &ActionCallRecord,
) -> CellCommit<H::Event, H::Command, H::Input> {
    let mut fact_writes = Vec::new();
    let mut seen_keys = BTreeSet::new();
    for row in ctx.written.iter().copied() {
        if row.state.exists()
            && seen_keys.insert(row.key.clone())
            && let Some(values) = row.state.values.as_ref()
        {
            fact_writes.push(FactWrite {
                key: row.key.clone(),
                expected: row.state.version,
                mutation: FactMutation::Put {
                    values: values.clone(),
                },
            });
        }
    }
    fact_writes.push(FactWrite {
        key: ctx.record_key.clone(),
        expected: ctx.recorded.version,
        mutation: FactMutation::Put {
            values: record.to_values(),
        },
    });
    let mut commit = CellCommit::empty();
    commit.writes = fact_writes;
    commit
}

fn bind_refusal_intent<H: CellHost + ?Sized>(
    call: &ActionCall<'_>,
    ctx: &RefusalCommit<'_>,
    commit: &CellCommit<H::Event, H::Command, H::Input>,
    admitted: &V2Admitted,
    capture: Option<&mut Option<PreparedIntent>>,
) -> Result<(), Refused<H::Error>> {
    let mut intent_reads = commit.reads.clone();
    intent_reads.extend(admitted.fences().iter().map(|fence| FactExpectation {
        key: FactKey::new(
            fence.claim.object_type.as_str(),
            fence.claim.object_id.clone(),
        ),
        expected: crate::FactVersion(fence.expected_version),
    }));
    bind_approved_intent::<H::Error>(
        call,
        &PreparedCommit {
            target: &ctx.trigger_row.key,
            effective_input: &call.input,
            record: ctx.record_key,
            parameter_pins: &[],
            consumes: None,
            reads: &intent_reads,
            link_reads: &commit.link_reads,
            predicate_reads: &[],
            writes: &commit.writes,
            links: &[],
            effects: &[],
            quantity: None,
        },
        capture,
    )
}

fn classify_refusal_error<H: CellHost + ?Sized>(
    host: &H,
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
    ctx: &RefusalCommit<'_>,
    record: &ActionCallRecord,
    error: crate::cell_host::CommitError<H::Error>,
) -> Result<Option<ActionOutcome>, Refused<H::Error>> {
    match super::super::series::classify_v2_commit_error(
        host,
        call,
        authorizer,
        (ctx.record_key, record),
        (
            false,
            &ctx.trigger_row.key.object_type,
            Some(&ctx.trigger_row.key),
            &BTreeSet::new(),
        ),
        &error,
    )? {
        super::super::series::V2CommitRetry::Replayed(replayed) => {
            Ok(Some(ActionOutcome::Replayed { record: *replayed }))
        }
        super::super::series::V2CommitRetry::Retry => Ok(None),
        super::super::series::V2CommitRetry::Refuse => {
            Err(ActionRefusal::Decision(DecisionRefusal::from_commit(error)))
        }
    }
}

fn filtered_lineage(
    decl: &ActionDecl,
    bound: &[Bound],
    summary: &IfcSummary,
    written_keys: &BTreeSet<&FactKey>,
) -> (IfcSummary, Vec<FactKey>) {
    let named: BTreeMap<&str, &Bound> = bound.iter().map(|row| (row.name.as_str(), row)).collect();
    let mut writes = Vec::new();
    let mut targets = Vec::new();
    for (decl_write, site) in decl.writes.iter().zip(&summary.writes) {
        if let Some(row) = named.get(decl_write.binding.as_str())
            && BTreeSet::contains(written_keys, &row.key)
        {
            writes.push(site.clone());
            targets.push(row.key.clone());
        }
    }
    let filtered = IfcSummary {
        writes,
        ..summary.clone()
    };
    (filtered, targets)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{
        ActionCallRecord, ActionOutcome, ActionRefusal, CONFIDENTIAL_REFUSED_EFFECT,
        OutcomeClearance, replay_for_caller,
    };

    #[test]
    fn replay_refusal_requires_clearance_and_the_original_markings() -> serde_json::Result<()> {
        let mut record: ActionCallRecord = serde_json::from_value(serde_json::json!({
            "actionId": "demo.inspect",
            "object": { "objectType": "demo.Item", "key": "item-1" },
            "input": {},
            "actor": "actor-1",
            "turn": "turn-1",
            "transition": "refused:demo.denied",
            "from": "",
            "to": ""
        }))?;
        record.attribution.effect_kind = Some(CONFIDENTIAL_REFUSED_EFFECT.to_owned());
        let replay =
            |clearance, current: &BTreeSet<String>, recorded: Option<&BTreeSet<String>>| {
                replay_for_caller::<()>(
                    ActionOutcome::Replayed {
                        record: record.clone(),
                    },
                    clearance,
                    current,
                    recorded,
                    &[],
                )
            };
        let alpha = BTreeSet::from(["confidential.alpha".to_owned()]);
        let beta = BTreeSet::from(["confidential.beta".to_owned()]);
        let empty = BTreeSet::new();
        assert!(matches!(
            replay(OutcomeClearance::Cleared, &alpha, Some(&alpha)),
            Err(ActionRefusal::V2Domain { refusal, .. }) if refusal.code == "demo.denied"
        ));
        for (clearance, current, recorded) in [
            (OutcomeClearance::Uncleared, &alpha, Some(&alpha)),
            (OutcomeClearance::Cleared, &empty, Some(&alpha)),
            (OutcomeClearance::Cleared, &beta, Some(&alpha)),
            (OutcomeClearance::Cleared, &alpha, None),
        ] {
            assert!(matches!(
                replay(clearance, current, recorded),
                Ok(ActionOutcome::Replayed { .. })
            ));
        }
        Ok(())
    }
}
