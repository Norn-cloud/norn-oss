//! Runtime enforcement of confidential atomic outcome semantics for typed v2 actions.
//!
//! When a v2 action declares `confidentialOutcome` markings `L_out`:
//! - `resolve_outcome_label` validates that `L_out` is trusted, non-public, and declared.
//! - `check_runtime_effects` provides defense-in-depth fail-closed enforcement that no
//!   external command, timer, receipt consumption, naming series, unmarked write, public
//!   lifecycle transition, or unmarked consume/produce/link/owned-row mutation can observe
//!   the commit-versus-refusal bit.
//! - For callers without `norn.reveal` clearance covering `L_out`, any business refusal
//!   after IFC clearance commits an atomic no-op refusal record (re-writing existing written
//!   rows with unchanged values and identical split lineage so versions, markings, and
//!   idempotency replay slots are indistinguishable from the committed branch).
//! - Cleared callers observe the true committed receipt or typed refusal directly.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::label::{IfcSummary, IntegrityLevel, LabelSet};
use norn_ir::{MarkingId, ObjectTypeName};

use crate::cell_host::{
    CellCommit, CellHost, FactExpectation, FactKey, FactMutation, FactState, FactWrite, JsonObject,
};
use crate::decision_commit::{DecisionRefusal, FactEvent, TypeCatalog};
use crate::refusal::RefusalCategory;

use super::super::approval::{PreparedCommit, PreparedIntent, bind_approved_intent};
use super::super::types::{
    ActionAuthorizer, ActionCall, ActionCallRecord, ActionOutcome, ActionRefusal,
};
use super::super::v2_commit::V2Admitted;
use super::effects::Clauses;
use super::lineage;
use super::rules::{ActionDecl, LinkLog, Snapshot, V2Policy};
use super::{Bound, Refused, typed, unwired};

/// Attribution `effect_kind` recorded on an `ActionCallRecord` when an uncleared
/// caller's confidential-outcome call took a refused branch.
pub(super) const CONFIDENTIAL_REFUSED_EFFECT: &str = "v2_confidential_refused";

/// Validate and resolve `confidentialOutcome` markings into a trusted, non-public `LabelSet`.
pub(super) fn resolve_outcome_label<X>(
    labels: &LabelCatalog,
    markings: &[MarkingId],
) -> Result<Option<LabelSet>, Refused<X>> {
    if markings.is_empty() {
        return Ok(None);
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

/// Defense-in-depth fail-closed checks on every effect of a confidential-outcome action.
pub(super) fn check_runtime_effects<X>(
    decl: &ActionDecl,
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
        return deny("confidentialOutcome cannot emit commands, timers, receipts, or templates");
    }
    let row_covers = |ty: &ObjectTypeName| labels.flows_to(l_out, &policy.object_label(labels, ty));
    for binding in &decl.contract.bindings {
        if matches!(binding.mode, BindingMode::Consume | BindingMode::Produce)
            && !row_covers(&binding.object_type)
        {
            return deny("confidentialOutcome cannot consume or produce an unmarked object type");
        }
    }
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
    }
    for (source_alias, link_name) in clauses.link_write_pairs() {
        let Some(source_ty) = types.get(source_alias) else {
            return deny("confidentialOutcome linkWrite names an unbound source");
        };
        let Some(target_ty) = policy
            .links
            .get(&((*source_ty).clone(), link_name.to_owned()))
        else {
            return deny("confidentialOutcome linkWrite names an undeclared link");
        };
        if !row_covers(source_ty) || !row_covers(target_ty) {
            return deny("confidentialOutcome cannot write links on unmarked object types");
        }
    }
    if owned_rows
        .iter()
        .any(|row| !row_covers(&row.key.object_type))
    {
        return deny("confidentialOutcome cannot mutate unmarked owned rows");
    }
    Ok(())
}

/// Project an idempotent replay for the caller: uncleared callers always receive
/// `Replayed` (which the API renders identically to a committed call), while cleared
/// callers retrying a recorded confidential refusal observe the recorded refusal.
pub(super) fn replay_for_caller<X>(
    outcome: ActionOutcome,
    caller_cleared: bool,
) -> Result<ActionOutcome, Refused<X>> {
    if caller_cleared
        && let ActionOutcome::Replayed { ref record } = outcome
        && record.attribution.effect_kind.as_deref() == Some(CONFIDENTIAL_REFUSED_EFFECT)
    {
        let code = record
            .transition
            .strip_prefix("refused:")
            .unwrap_or("confidential.refused");
        return Err(typed(
            code,
            RefusalCategory::Precondition,
            "the recorded confidential call was refused",
        ));
    }
    Ok(outcome)
}

/// If `error` is a secret-dependent business refusal (guard, arithmetic bound/trap,
/// violated write law, or uniqueness/overlap constraint), return its refusal code.
pub(super) fn confidential_refusal_code<X>(error: &Refused<X>) -> Option<&str> {
    let ActionRefusal::V2Domain { refusal, .. } = error else {
        return None;
    };
    let code = refusal.code.as_str();
    let non_business = code.starts_with("ifc.")
        || code.starts_with("claim.")
        || matches!(
            code,
            "law.evidence_missing" | "law.needs_approval" | "core.contract" | "core.setting"
        );
    (!non_business).then_some(code)
}

/// Pre-evaluated snapshot and admission context needed to commit a confidential refusal.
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
    pub(super) pre_admitted: V2Admitted,
}

/// Commit an atomic no-op confidential refusal: re-write existing written rows with
/// unchanged values and split lineage, record the idempotency slot with
/// [`CONFIDENTIAL_REFUSED_EFFECT`], and fence every read and claim.
pub(super) fn commit_confidential_refusal<H>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
    capture: Option<&mut Option<PreparedIntent>>,
    ctx: RefusalCommit<'_>,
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
    let mut commit = build_refusal_commit::<H>(&ctx, &record);
    lineage::fence(&mut commit, ctx.snapshot, ctx.bound, ctx.log);
    let mut admitted = ctx.pre_admitted;
    let written_keys: BTreeSet<&FactKey> = commit.writes.iter().map(|w| &w.key).collect();
    admitted.drop_written_pin_fences(&written_keys);
    bind_refusal_intent::<H>(call, &ctx, &commit, &admitted, capture)?;
    let (filtered_summary, targets) =
        filtered_lineage(ctx.decl, ctx.bound, ctx.summary, &written_keys);
    let proof = lineage::proof(
        catalog,
        &commit,
        &ctx.snapshot.0,
        &filtered_summary,
        &targets,
    );
    let target = ctx.trigger_row.key.clone();
    match host.commit_v2(commit, &admitted, None, proof, None) {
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
        Err(error) => classify_refusal_error(host, call, authorizer, &ctx, &record, error),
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
            && written_keys.contains(&row.key)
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
