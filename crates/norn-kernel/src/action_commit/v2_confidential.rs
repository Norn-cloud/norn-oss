use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::posting::AccountingError;
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::closure::UnknownPolicy;
use norn_ir::v2::label::{ConfidentialOutcome, IfcSummary, IntegrityLevel, LabelSet};
use norn_ir::{JsonValue, MarkingId, ObjectTypeName};

use crate::cell_host::{
    CellCommit, CellHost, CommitError, FactExpectation, FactKey, FactMutation, FactState,
    FactWrite, JsonObject,
};
use crate::commit::{CanonicalKey, CommitModel};
use crate::decision_commit::{DecisionRefusal, FactEvent, TypeCatalog};
use crate::refusal::{Refusal, RefusalCategory};

use super::super::approval::{PreparedCommit, PreparedIntent, bind_approved_intent};
use super::super::receipt::ActionReferenceReads;
use super::super::types::{
    ActionAuthorizer, ActionCall, ActionCallRecord, ActionOutcome, ActionRefusal,
    CONFIDENTIAL_REFUSED_EFFECT,
};
use super::super::v2_commit::V2Admitted;
use super::change::{STORE_REFUSED, is_change_code, is_store_change, rules_of, store_refusal};
use super::effects::Clauses;
use super::lineage;
use super::rules::{ActionDecl, LinkLog, RefusalDecl, Snapshot, V2Policy, View};
use super::sources::{self, ResultSources};
use super::{Bound, Refused, invalid, typed, unwired};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OutcomeClearance {
    Cleared,
    Uncleared,
}

#[derive(Clone, Copy)]
pub(super) struct Opening<'a> {
    pub(super) asked: OutcomeClearance,
    pub(super) labels: &'a LabelCatalog,
    pub(super) clearance: &'a LabelSet,
    pub(super) authorizer: &'a dyn ActionAuthorizer,
}

impl Opening<'_> {
    fn covers(&self, markings: &BTreeSet<String>) -> bool {
        let ids: Vec<MarkingId> = markings.iter().cloned().map(MarkingId).collect();
        self.labels
            .label(&ids)
            .is_ok_and(|label| self.labels.flows_to(&label, self.clearance))
    }

    fn of(&self, recorded: Option<&BTreeSet<String>>) -> OutcomeClearance {
        if recorded.is_some_and(|markings| self.covers(markings)) {
            self.asked
        } else {
            OutcomeClearance::Uncleared
        }
    }

    pub(super) fn check<X>(&self, reach: &Reach) -> Result<(), Refused<X>> {
        if self.asked == OutcomeClearance::Uncleared || self.covers(&reach.markings) {
            Ok(())
        } else {
            Err(typed(
                "action.outcome_withheld",
                RefusalCategory::Permission,
                "the caller may not open this result",
            ))
        }
    }
}

pub(super) struct Reach {
    sources: ResultSources,
    markings: BTreeSet<String>,
}

impl Reach {
    fn attached(&self, proof: ActionReferenceReads) -> ActionReferenceReads {
        proof
            .with_action_call_markings(self.markings.clone())
            .with_result_sources(self.sources.clone())
    }
}

pub(super) fn reach<H: CellHost + ?Sized>(
    view: &View<'_, H>,
    catalog: &TypeCatalog<'_>,
    (decl, bound, governed): (&ActionDecl, &[Bound], &[&Bound]),
    snapshot: &Snapshot,
) -> Result<Reach, Refused<H::Error>> {
    let sources = sources::collect(view, catalog, (bound, governed), snapshot)?;
    let mut markings = outcome_marking_ids(decl);
    markings.extend(
        sources::source_markings(view.host, catalog, view.policy, &sources)
            .map_err(super::super::host_failure)?,
    );
    Ok(Reach { sources, markings })
}

pub(super) fn resolve_outcome_label<X>(
    labels: &LabelCatalog,
    outcome: Option<&ConfidentialOutcome>,
) -> Result<Option<LabelSet>, Refused<X>> {
    let Some(outcome) = outcome else {
        return Ok(None);
    };
    let markings = outcome.markings();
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

pub(super) fn outcome_marking_ids(decl: &ActionDecl) -> BTreeSet<String> {
    decl.confidential_outcome
        .iter()
        .flat_map(ConfidentialOutcome::markings)
        .map(|id| id.as_str().to_owned())
        .collect()
}

pub(super) fn check_beyond<X>(
    labels: &LabelCatalog,
    outcome: &LabelSet,
    snapshot: &Snapshot,
    summary: &IfcSummary,
) -> Result<(), Refused<X>> {
    let beyond = lineage::beyond_empty(&snapshot.2, summary, false);
    let ids: Vec<MarkingId> = beyond.into_iter().map(MarkingId).collect();
    let label = labels
        .label(&ids)
        .map_err(|unknown| unwired(&format!("undeclared marking {}", unknown.0.as_str())))?;
    if labels.flows_to(&label, outcome) {
        Ok(())
    } else {
        Err(super::unproven())
    }
}

pub(super) fn attach_outcome_markings<X>(
    reach: Option<&Reach>,
    proof: Option<ActionReferenceReads>,
) -> Result<Option<ActionReferenceReads>, Refused<X>> {
    let Some(reach) = reach else {
        return Ok(proof);
    };
    let proof = proof.ok_or_else(|| unwired("confidentialOutcome requires write lineage proof"))?;
    Ok(Some(reach.attached(proof)))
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

pub(super) fn check_runtime_effects<X>(
    (decl, raw): (&ActionDecl, &JsonValue),
    clauses: &Clauses,
    (catalog, policy): (&TypeCatalog<'_>, &V2Policy),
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
    let compared = |binding: &str| {
        types
            .get(binding)
            .is_some_and(|ty| policy.no_overlap.contains_key(*ty))
    };
    if clauses.compares_records()
        || decl.writes.iter().any(|write| compared(&write.binding))
        || clauses
            .transfer_sides()
            .any(|(binding, _)| compared(binding))
    {
        return deny("confidentialOutcome cannot use unique or noOverlap rules");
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
        let is_lifecycle = rules_of(catalog, ty)?
            .lifecycle(write.property.as_str())
            .is_some();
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

fn recorded_refusal<X>(code: &str, refusals: &[RefusalDecl]) -> Refused<X> {
    let decl = refusals.iter().find(|refusal| refusal.code == code);
    let category = decl.map_or(RefusalCategory::Precondition, |refusal| refusal.category);
    let authored = decl.and_then(|refusal| refusal.message.as_deref());
    let refusal = Refusal::new(code, category, "the recorded confidential call was refused")
        .with_authored_message(authored);
    ActionRefusal::V2Domain {
        category,
        refusal: Box::new(refusal),
    }
}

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
            other => Err(recorded_refusal(other, refusals)),
        };
    }
    Ok(outcome)
}

pub(super) fn project_replay<H: CellHost + ?Sized>(
    host: &H,
    record_key: &FactKey,
    outcome: ActionOutcome,
    opening: Opening<'_>,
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
    let told = replay_for_caller(
        outcome,
        opening.of(markings.as_ref()),
        current_outcome_markings,
        markings.as_ref(),
        refusals,
    );
    if told.is_err() {
        opening.authorizer.tells_refused_outcome();
    }
    told
}

fn same_outcome_markings(current: &BTreeSet<String>, recorded: Option<&BTreeSet<String>>) -> bool {
    !current.is_empty() && recorded.is_some_and(|recorded| recorded.is_superset(current))
}

pub(super) fn confidential_refusal_code<X>(error: &Refused<X>) -> Option<&str> {
    match error {
        ActionRefusal::V2Domain { refusal, .. } => Some(refusal.code.as_str()),
        ActionRefusal::PermissionDenied { .. } => Some("authz.denied"),
        ActionRefusal::TargetNotFound => Some("object.not_found"),
        ActionRefusal::V2Refused { .. } => Some("v2.refused"),
        ActionRefusal::InvalidInput { .. } => Some("action.invalid_input"),
        ActionRefusal::Decision(
            DecisionRefusal::InvalidOutput { .. }
            | DecisionRefusal::ImmutableObject { .. }
            | DecisionRefusal::ImmutableStateWrite { .. }
            | DecisionRefusal::CreateOnlyField { .. },
        ) => Some(STORE_REFUSED),
        ActionRefusal::MissingScope { .. }
        | ActionRefusal::UnsupportedEffect { .. }
        | ActionRefusal::SliceObjectMissing { .. }
        | ActionRefusal::StalePreconditionRead { .. }
        | ActionRefusal::SeenChanged { .. }
        | ActionRefusal::ApprovedIntentChanged
        | ActionRefusal::IdempotencyConflict { .. }
        | ActionRefusal::ReceiptRefused { .. }
        | ActionRefusal::Decision(
            DecisionRefusal::IdentityReuse
            | DecisionRefusal::ClassifiedLinkMutation
            | DecisionRefusal::IdentityCollision { .. }
            | DecisionRefusal::AtomicBoundary { .. }
            | DecisionRefusal::AtomicDeliveryBoundary { .. }
            | DecisionRefusal::ReadOnlyWorld
            | DecisionRefusal::PerformOutsideMain { .. }
            | DecisionRefusal::EnvelopeExceeded { .. }
            | DecisionRefusal::IdentifierTooLong { .. }
            | DecisionRefusal::TurnEnvelopeExceeded { .. }
            | DecisionRefusal::UnknownType { .. }
            | DecisionRefusal::ObjectMissing { .. }
            | DecisionRefusal::ObjectExists { .. }
            | DecisionRefusal::LifecyclePropertySet { .. }
            | DecisionRefusal::Stale { .. }
            | DecisionRefusal::Conflict { .. }
            | DecisionRefusal::NotPending { .. }
            | DecisionRefusal::AccountingPosting { .. }
            | DecisionRefusal::InvariantViolation { .. }
            | DecisionRefusal::InvariantBudgetExceeded { .. }
            | DecisionRefusal::TraversalLimitExceeded { .. }
            | DecisionRefusal::Overflow
            | DecisionRefusal::Host(_),
        ) => None,
    }
}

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
    pub(super) reach: &'a Reach,
}

pub(super) fn handle_staged_refusal<H>(
    (host, catalog, call, authorizer): (
        &mut H,
        &TypeCatalog<'_>,
        &ActionCall<'_>,
        &dyn ActionAuthorizer,
    ),
    ctx: &RefusalCommit<'_>,
    admitted: (V2Admitted, Opening<'_>, &[RefusalDecl]),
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
    settle_refusal(
        (host, catalog, call, authorizer),
        ctx,
        admitted,
        capture,
        (&code, error),
    )
}

fn refuses_for_good<H: CellHost + ?Sized>(host: &H, error: &CommitError<H::Error>) -> bool {
    match error {
        CommitError::Host(inner) => host.refuses_for_good(inner),
        CommitError::AccountingPosting { reason, .. } => !matches!(
            reason,
            AccountingError::StaleOwnerVersion
                | AccountingError::JournalVersionMismatch
                | AccountingError::PeriodExceptionVersionMismatch
                | AccountingError::SerializationFailed
        ),
        CommitError::NotPending { .. }
        | CommitError::ReceiptNotAccepted { .. }
        | CommitError::Conflict { .. }
        | CommitError::LinkConflict { .. }
        | CommitError::LinkReadConflict { .. }
        | CommitError::PredicateReadConflict { .. }
        | CommitError::ObservationAuthorization
        | CommitError::Overflow => false,
        CommitError::IdentityReuse
        | CommitError::ClassifiedLinkMutation
        | CommitError::IdentityCollision { .. }
        | CommitError::ImmutableObject { .. }
        | CommitError::ImmutableStateWrite { .. }
        | CommitError::CreateOnlyField { .. }
        | CommitError::AtomicBoundary { .. }
        | CommitError::AtomicDeliveryBoundary { .. }
        | CommitError::OwnedRowsProtected { .. }
        | CommitError::DuplicateKey { .. }
        | CommitError::DuplicateLink { .. }
        | CommitError::IdentifierTooLong { .. }
        | CommitError::UnsupportedLinkRead { .. }
        | CommitError::DuplicateLinkRead { .. }
        | CommitError::LinkReadTooLarge { .. }
        | CommitError::InvalidLinkRead { .. }
        | CommitError::UnsupportedPredicateRead { .. }
        | CommitError::InvalidPredicateRead { .. }
        | CommitError::DanglingLink { .. }
        | CommitError::LinkTarget { .. }
        | CommitError::LinkCardinality { .. }
        | CommitError::LinkRequired { .. }
        | CommitError::TypeMismatch { .. }
        | CommitError::EffectiveValues { .. }
        | CommitError::TraversalLimitExceeded { .. }
        | CommitError::InvariantViolation { .. }
        | CommitError::InvariantBudgetExceeded { .. }
        | CommitError::InvariantModel { .. }
        | CommitError::EventLimitExceeded { .. } => true,
    }
}

pub(super) fn handle_store_refusal<H>(
    at: (
        &mut H,
        &TypeCatalog<'_>,
        &ActionCall<'_>,
        &dyn ActionAuthorizer,
    ),
    ctx: &RefusalCommit<'_>,
    admitted: (V2Admitted, Opening<'_>, &[RefusalDecl]),
    error: CommitError<H::Error>,
) -> Result<Option<ActionOutcome>, Refused<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let for_good = refuses_for_good(&*at.0, &error);
    let error = store_refusal(error);
    if !for_good {
        return Err(error);
    }
    settle_refusal(at, ctx, admitted, None, (STORE_REFUSED, error))
}

fn settle_refusal<H>(
    (host, catalog, call, authorizer): (
        &mut H,
        &TypeCatalog<'_>,
        &ActionCall<'_>,
        &dyn ActionAuthorizer,
    ),
    ctx: &RefusalCommit<'_>,
    (pre_admitted, opening, refusals): (V2Admitted, Opening<'_>, &[RefusalDecl]),
    capture: Option<&mut Option<PreparedIntent>>,
    (code, error): (&str, Refused<H::Error>),
) -> Result<Option<ActionOutcome>, Refused<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let clearance = opening.asked;
    if clearance == OutcomeClearance::Cleared && capture.is_some() {
        return Err(error);
    }
    let committed = commit_confidential_refusal(
        (&mut *host, catalog, call, authorizer),
        ctx,
        pre_admitted,
        capture,
        code,
    )?;
    match committed {
        None => Ok(None),
        Some(outcome) if clearance == OutcomeClearance::Uncleared => Ok(Some(outcome)),
        Some(ActionOutcome::Committed { .. }) => {
            opening.authorizer.tells_refused_outcome();
            if is_change_code(code) || is_store_change(&error) {
                Err(recorded_refusal(code, refusals))
            } else {
                Err(error)
            }
        }
        Some(replayed @ ActionOutcome::Replayed { .. }) => project_replay(
            &*host,
            ctx.record_key,
            replayed,
            opening,
            &outcome_marking_ids(ctx.decl),
            None,
            refusals,
        )
        .map(Some),
    }
}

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
    let commit_model = CommitModel::new(catalog);
    lineage::fence(&mut commit, &commit_model, ctx.snapshot, ctx.bound, ctx.log);
    let written_keys: BTreeSet<&FactKey> = commit.writes.iter().map(|w| &w.key).collect();
    let written_canonical: BTreeSet<CanonicalKey> = commit
        .writes
        .iter()
        .map(|w| commit_model.canonical_key(&w.key))
        .collect();
    admitted.drop_written_pin_fences(commit_model, &written_canonical);
    bind_refusal_intent::<H>(call, ctx, &commit, &admitted, capture)?;
    let (filtered_summary, targets) =
        filtered_lineage(ctx.decl, ctx.bound, ctx.summary, &written_keys);
    let proof = lineage::proof(
        catalog,
        &commit,
        (&ctx.snapshot.0, &filtered_summary),
        &targets,
        &lineage::Deciding::default(),
    )
    .ok_or_else(|| unwired("confidentialOutcome requires write lineage proof"))?;
    let proof = ctx.reach.attached(proof);
    let target = commit_model.canonical_key(&ctx.trigger_row.key);
    match host.commit_v2(commit, &admitted, None, Some(proof), None) {
        Ok(receipt) => {
            let target_version = receipt
                .written
                .iter()
                .find(|written| commit_model.canonical_key(&written.key) == target)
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
            && let Some(values) = row.state.carried()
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
        check_recorded_message(record, &alpha)
    }

    fn check_recorded_message(
        record: ActionCallRecord,
        alpha: &BTreeSet<String>,
    ) -> serde_json::Result<()> {
        let declared: Vec<super::RefusalDecl> = serde_json::from_value(serde_json::json!([
            {
                "code": "demo.denied",
                "category": "precondition",
                "message": "Available funds are insufficient for this transfer."
            }
        ]))?;
        let cleared = replay_for_caller::<()>(
            ActionOutcome::Replayed {
                record: record.clone(),
            },
            OutcomeClearance::Cleared,
            alpha,
            Some(alpha),
            &declared,
        );
        assert!(matches!(
            cleared,
            Err(ActionRefusal::V2Domain { refusal, .. })
                if refusal.code == "demo.denied"
                    && refusal.authored_message.as_deref()
                        == Some("Available funds are insufficient for this transfer.")
                    && refusal.reason.is_none()
        ));
        let uncleared = replay_for_caller::<()>(
            ActionOutcome::Replayed {
                record: record.clone(),
            },
            OutcomeClearance::Uncleared,
            alpha,
            Some(alpha),
            &declared,
        );
        assert!(matches!(uncleared, Ok(ActionOutcome::Replayed { .. })));
        let hidden_decl: Vec<super::RefusalDecl> = serde_json::from_value(serde_json::json!([
            {
                "code": "demo.denied",
                "category": "visibility",
                "message": "Hidden copy must not leak."
            }
        ]))?;
        let hidden = replay_for_caller::<()>(
            ActionOutcome::Replayed { record },
            OutcomeClearance::Cleared,
            alpha,
            Some(alpha),
            &hidden_decl,
        );
        assert!(matches!(
            hidden,
            Err(ActionRefusal::V2Domain { refusal, .. })
                if refusal.code == "demo.denied"
                    && refusal.message == crate::refusal::NOT_FOUND_MESSAGE
                    && refusal.authored_message.is_none()
                    && refusal.reason.is_none()
        ));
        Ok(())
    }
}
