use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Keyed as _;
use norn_ir::canonical::HashProfile;
use norn_ir::provenance::FactRef;
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::owa::{OpenWorldFrontier, OwaClaim, OwaClaimGraph, OwaEdgeKind};
use norn_ir::v2::review::{KeySource, ReviewMapping};
use norn_ir::{MarkingId, ObjectTypeName, PropertyId, RuntimeValue, SliceReadPolicy};
use serde::Serialize;

use super::super::{ActionReadAuthzRequest, ActionReadTypeAuthzRequest};
use super::{
    ActionAuthorizer, ActionCall, ActionCallRecord, ActionRefusal, CellHost, DecisionRefusal,
    FactEvent, FactKey, FactMutation, FactWrite, JsonObject, RefusalCategory, TypeCatalog,
    V2_EXTENSION, cached_label_catalog, cached_v2_action, declares_v2, resolve_clearance,
};

const ACCEPTED_DOMAIN: &[u8] = b"norn.review.accept.v2\0";

pub struct ScopedEvidence<'a> {
    pub scope: &'a BTreeMap<String, String>,
    pub subject_id: &'a str,
    pub graph: &'a OwaClaimGraph,
    pub markings: &'a [MarkingId],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Finding {
    InvalidMapping,
    InvalidEvidence,
    Missing(PropertyId),
    Ambiguous(PropertyId),
    ContradictoryEvidence,
    Unavailable,
    InvalidInput,
    Contradiction { code: String },
    InsufficientEvidence,
    ApprovalRequired,
    StaleEvidence,
    Replay,
}

#[derive(Debug)]
pub enum Stopped<E> {
    Found(Finding),
    Host(E),
}

impl<E> From<Finding> for Stopped<E> {
    fn from(finding: Finding) -> Self {
        Self::Found(finding)
    }
}

impl<E> Stopped<E> {
    #[must_use]
    pub fn finding(self) -> Finding {
        match self {
            Self::Found(finding) => finding,
            Self::Host(_) => Finding::Unavailable,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Proposal {
    pub scope: BTreeMap<String, String>,
    pub subject_type: ObjectTypeName,
    pub subject_id: String,
    pub markings: Vec<MarkingId>,
    pub action_id: String,
    pub action_version: String,
    pub input: JsonObject,
    pub facts: BTreeMap<String, FactRef>,
    history: OwaClaimGraph,
    confirmed: BTreeMap<PropertyId, String>,
    pub frontier: OpenWorldFrontier,
    pub finding: Option<Finding>,
    pub result: BTreeMap<String, JsonObject>,
    pub not_revealed: BTreeMap<String, Vec<String>>,
    pub acceptance: Option<String>,
    #[serde(skip)]
    intent: Option<String>,
    #[serde(skip)]
    replay: Option<(String, String)>,
    #[serde(skip)]
    recorded_as: String,
    #[serde(skip)]
    evidence_version: Option<u64>,
}

impl Proposal {
    #[must_use]
    pub fn replay_binding(&self) -> Option<(&str, &str)> {
        self.replay
            .as_ref()
            .map(|(key, recorded)| (key.as_str(), recorded.as_str()))
    }

    #[must_use]
    pub fn recorded_as(&self) -> &str {
        &self.recorded_as
    }

    pub fn versions(&self) -> impl Iterator<Item = u64> {
        self.evidence_version
            .into_iter()
            .chain(self.facts.values().map(|fact| fact.version))
    }

    pub fn history_for<'a>(
        &'a self,
        predicate: &'a PropertyId,
    ) -> impl Iterator<Item = &'a OwaClaim> {
        self.history
            .claims
            .iter()
            .filter(move |claim| claim.predicate == predicate.as_str())
    }

    #[must_use]
    pub fn confirmed_fact(&self, predicate: &PropertyId) -> Option<&OwaClaim> {
        let id = self.confirmed.get(predicate)?;
        self.history
            .claims
            .iter()
            .find(|claim| claim.claim_id == *id && claim.predicate == predicate.as_str())
    }
}

pub fn confirmed_facts<'a>(
    proposals: impl IntoIterator<Item = &'a Proposal>,
    predicate: &PropertyId,
) -> Result<Vec<&'a OwaClaim>, Finding> {
    let mut events = BTreeMap::new();
    for proposal in proposals {
        let key = (
            &proposal.scope,
            &proposal.subject_type,
            &proposal.subject_id,
        );
        let claim = proposal.confirmed_fact(predicate);
        if events
            .insert(key, claim)
            .is_some_and(|prior| prior != claim)
        {
            return Err(Finding::Ambiguous(predicate.clone()));
        }
    }
    Ok(events.into_values().flatten().collect())
}

pub fn evidence_history(
    template: &ActionCall<'_>,
    auth: &dyn ActionAuthorizer,
    evidence: &ScopedEvidence<'_>,
    subject: &ObjectTypeName,
) -> Result<OwaClaimGraph, Finding> {
    if template.scope.is_empty()
        || template.scope != *evidence.scope
        || template.scope.values().any(|value| value.trim().is_empty())
        || template
            .action
            .scope_required
            .iter()
            .any(|name| !template.scope.contains_key(name))
        || !visible(template, auth, evidence.markings)
    {
        return Err(Finding::Unavailable);
    }
    checked_history(evidence.graph, evidence.subject_id, subject)
}

fn checked_history(
    graph: &OwaClaimGraph,
    id: &str,
    subject: &ObjectTypeName,
) -> Result<OwaClaimGraph, Finding> {
    let mut claims = BTreeMap::new();
    if id.trim().is_empty() {
        return Err(Finding::InvalidEvidence);
    }
    for claim in &graph.claims {
        if claim.subject_type != subject.as_str()
            || claim.subject_id != id
            || claim.validate().is_err()
            || [
                &claim.claim_id,
                &claim.predicate,
                &claim.source_ref.system,
                &claim.source_ref.record,
                &claim.evidence_digest,
            ]
            .iter()
            .any(|s| s.trim().is_empty())
            || claim.source_ref.system.contains('/')
            || [&claim.occurred_on, &claim.recorded_at].iter().any(|time| {
                !time.as_str().ends_with('Z')
                    || norn_expr::temporal::timestamp_ordering_key(time.as_str()).is_err()
            })
            || norn_expr::temporal::timestamp_ordering_key(claim.occurred_on.as_str()).ok()
                > norn_expr::temporal::timestamp_ordering_key(claim.recorded_at.as_str()).ok()
            || claims
                .insert(&claim.claim_id, claim)
                .is_some_and(|prior| prior != claim)
        {
            return Err(Finding::InvalidEvidence);
        }
    }
    for edge in &graph.edges {
        let (Some(from), Some(to)) = (
            claims.get(&edge.from_claim_id),
            claims.get(&edge.to_claim_id),
        ) else {
            return Err(Finding::InvalidEvidence);
        };
        if from.predicate != to.predicate || from.claim_id == to.claim_id {
            return Err(Finding::InvalidEvidence);
        }
    }
    let superseded = graph.superseded_claim_ids();
    if graph.edges.iter().any(|edge| {
        edge.kind == OwaEdgeKind::Supersedes && !superseded.contains(edge.to_claim_id.as_str())
    }) {
        return Err(Finding::InvalidEvidence);
    }
    let mut rows: Vec<_> = claims.into_values().cloned().collect();
    rows.sort_by_key(|row| {
        norn_expr::temporal::timestamp_ordering_key(row.recorded_at.as_str()).ok()
    });
    Ok(OwaClaimGraph {
        claims: rows,
        edges: graph.edges.clone(),
    })
}

pub fn validate_evidence_value(
    value: &RuntimeValue,
    subject_id: &str,
    subject_type: &ObjectTypeName,
) -> Result<(), Finding> {
    checked_history(&decode_graph_value(value)?, subject_id, subject_type).map(|_| ())
}

fn unique<'a>(
    graph: &'a OwaClaimGraph,
    retired: &BTreeSet<&str>,
    predicate: &PropertyId,
) -> Result<&'a OwaClaim, Finding> {
    let mut active = graph.claims.iter().filter(|claim| {
        claim.predicate == predicate.as_str() && !retired.contains(claim.claim_id.as_str())
    });
    let first = active
        .next()
        .ok_or_else(|| Finding::Missing(predicate.clone()))?;
    if active.next().is_some() {
        return Err(Finding::Ambiguous(predicate.clone()));
    }
    Ok(first)
}

fn project(
    mapping: &ReviewMapping,
    subject: &str,
    graph: &OwaClaimGraph,
) -> Result<JsonObject, Finding> {
    if !graph.unresolved_contradictions().is_empty() {
        return Err(Finding::ContradictoryEvidence);
    }
    let retired = graph.superseded_claim_ids();
    let mut ids = JsonObject::new();
    for (name, key) in &mapping.keys {
        let id = match key {
            KeySource::Subject => subject,
            KeySource::Predicate(p) => unique(graph, &retired, p)?
                .value
                .as_str()
                .ok_or(Finding::InvalidInput)?,
        };
        if id.trim().is_empty() {
            return Err(Finding::InvalidInput);
        }
        ids.insert(name.clone(), RuntimeValue::String(id.to_owned()));
    }
    let mut input = JsonObject::new();
    for (name, predicate) in &mapping.inputs {
        input.insert(
            name.clone(),
            unique(graph, &retired, predicate)?.value.clone(),
        );
    }
    Ok(JsonObject::from([
        ("ids".into(), RuntimeValue::Object(ids)),
        ("input".into(), RuntimeValue::Object(input)),
    ]))
}

fn visible(call: &ActionCall<'_>, auth: &dyn ActionAuthorizer, markings: &[MarkingId]) -> bool {
    let Some(policy) = auth.v2_policy() else {
        return false;
    };
    let labels = cached_label_catalog(&policy.markings);
    let Ok(clearance) = resolve_clearance::<()>(call, auth, &labels, policy, false) else {
        return false;
    };
    labels
        .reading_label(markings)
        .is_ok_and(|label| labels.flows_to(&label, &clearance))
}

struct ReadFact {
    reference: FactRef,
    values: JsonObject,
    markings: Vec<MarkingId>,
}

fn read_fact<H: CellHost + ?Sized>(
    host: &H,
    types: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    auth: &dyn ActionAuthorizer,
    key: &FactKey,
    trusted: bool,
) -> Result<ReadFact, Stopped<H::Error>> {
    crate::check_fact_key_identity::<()>(key).map_err(|_error| Finding::InvalidInput)?;
    let mut action = call.action.clone();
    action.slice_read_policy = SliceReadPolicy::ExplicitGrant;
    auth.authorize_read_type(&ActionReadTypeAuthzRequest {
        action: &action,
        scope: &call.scope,
        actor: &call.actor,
        input: &call.input,
        object_type: &key.object_type,
    })
    .map_err(|_error| Finding::Unavailable)?;
    let state = host.load(key).map_err(Stopped::Host)?;
    let values = state.values.ok_or(Finding::Unavailable)?;
    auth.authorize_read(&ActionReadAuthzRequest {
        action: &action,
        scope: &call.scope,
        actor: &call.actor,
        input: &call.input,
        declared_type: &key.object_type,
        target: key,
        target_values: Some(&values),
    })
    .map_err(|_error| Finding::Unavailable)?;
    let dynamic = host
        .fact_property_markings(key, state.version, None)
        .map_err(Stopped::Host)?
        .ok_or(Finding::Unavailable)?;
    let policy = auth.v2_policy().ok_or(Finding::Unavailable)?;
    let mut labels: Vec<_> = dynamic.into_iter().map(MarkingId).collect();
    let lineage = types.lineage(&key.object_type);
    for ty in &lineage {
        labels.extend(policy.objects.get(ty).into_iter().flatten().cloned());
    }
    for ((ty, _), ids) in &policy.properties {
        if lineage.contains(ty) {
            labels.extend(ids.iter().cloned());
        }
    }
    let catalog = cached_label_catalog(&policy.markings);
    if lineage.is_empty()
        || trusted
            && lineage
                .iter()
                .any(|ty| policy.evidence_fields.contains_key(ty))
        || state.version.0 == 0
        || !visible(call, auth, &labels)
        || trusted
            && !catalog
                .reading_label(&labels)
                .is_ok_and(|label| label.integrity == norn_ir::v2::label::IntegrityLevel::Trusted)
    {
        return Err(Finding::Unavailable.into());
    }
    Ok(ReadFact {
        reference: FactRef::new(key.object_type.as_str(), &key.key, state.version.0),
        values,
        markings: labels,
    })
}

fn refusal<X>(error: ActionRefusal<X>) -> Stopped<X> {
    Stopped::Found(match error {
        ActionRefusal::Decision(DecisionRefusal::Host(error)) => return Stopped::Host(error),
        ActionRefusal::ApprovedIntentChanged | ActionRefusal::StalePreconditionRead { .. } => {
            Finding::StaleEvidence
        }
        ActionRefusal::InvalidInput { .. } => Finding::InvalidInput,
        ActionRefusal::V2Domain {
            category: RefusalCategory::Precondition,
            refusal,
        } => match refusal.code.as_str() {
            "law.evidence_missing" => Finding::InsufficientEvidence,
            "law.needs_approval" => Finding::ApprovalRequired,
            _ => Finding::Contradiction { code: refusal.code },
        },
        ActionRefusal::MissingScope { .. }
        | ActionRefusal::UnsupportedEffect { .. }
        | ActionRefusal::SliceObjectMissing { .. }
        | ActionRefusal::SeenChanged { .. }
        | ActionRefusal::TargetNotFound
        | ActionRefusal::PermissionDenied { .. }
        | ActionRefusal::IdempotencyConflict { .. }
        | ActionRefusal::ReceiptRefused { .. }
        | ActionRefusal::V2Refused { .. }
        | ActionRefusal::V2Domain { .. }
        | ActionRefusal::Decision(_) => Finding::Unavailable,
    })
}

fn validate_mapping(
    catalog: &TypeCatalog<'_>,
    template: &ActionCall<'_>,
) -> Result<std::sync::Arc<super::CompiledV2Action>, Finding> {
    if !declares_v2(template)
        || template.turn.world != crate::World::Main
        || template.turn.consumes.is_some()
        || !template.input.is_empty()
        || template.approved_intent.is_some()
    {
        return Err(Finding::InvalidMapping);
    }
    let raw = template
        .action
        .extensions
        .as_ref()
        .and_then(|ext| ext.get(V2_EXTENSION))
        .ok_or(Finding::InvalidMapping)?;
    let compiled = cached_v2_action::<()>(&template.action.action_id, raw)
        .map_err(|_error| Finding::InvalidMapping)?;
    let decl = &compiled.ext.action;
    let mapping = decl.review.as_ref().ok_or(Finding::InvalidMapping)?;
    if decl.confidential_outcome.is_some()
        || decl.contract.action_id != template.action.action_id
        || decl.contract.bindings.iter().any(|b| {
            !catalog.contains(&b.object_type)
                || catalog
                    .lineage(&b.object_type)
                    .contains(&mapping.subject_type)
                || catalog
                    .lineage(&mapping.subject_type)
                    .contains(&b.object_type)
        })
    {
        return Err(Finding::InvalidMapping);
    }
    mapping.validate(&decl.contract, decl.input_schema.keys(), |ty, id| {
        catalog.effective_type(ty).is_some_and(|object| object.properties.iter().any(|p| {
            p.id == *id && !p.is_computed() && matches!(&p.kind, norn_checker::EffectiveKind::Base(t) if t.kind() == norn_ir::PropertyKind::Text)
        }))
    }).map_err(|_error| Finding::InvalidMapping)?;
    Ok(compiled)
}

pub struct Decided {
    pub idempotency_key: String,
    pub recorded_as: Option<String>,
}

pub struct EvidenceState {
    pub version: u64,
    pub property: PropertyId,
    pub markings: Vec<String>,
    pub decided: Option<Decided>,
    pub compared_records: usize,
}

pub fn evidence_state<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    template: &ActionCall<'_>,
    auth: &dyn ActionAuthorizer,
    source: &FactRef,
) -> Result<EvidenceState, Stopped<H::Error>> {
    let compiled = validate_mapping(catalog, template)?;
    let decl = &compiled.ext.action;
    let mapping = decl.review.as_ref().ok_or(Finding::InvalidMapping)?;
    if mapping.subject_type != source.object_type {
        return Err(Finding::Unavailable.into());
    }
    let key = FactKey::new(source.object_type.as_str(), &source.key);
    let row = read_fact(host, catalog, template, auth, &key, false)?;
    let property = &mapping.graph_property;
    let mut markings = host
        .fact_property_markings(
            &key,
            crate::FactVersion(row.reference.version),
            Some(&[property.as_str()]),
        )
        .map_err(Stopped::Host)?
        .ok_or(Finding::Unavailable)?;
    let policy = auth.v2_policy().ok_or(Finding::Unavailable)?;
    for ty in catalog.lineage(&key.object_type) {
        let whole = policy.objects.get(&ty);
        let field = policy.properties.get(&(ty, property.as_str().to_owned()));
        markings.extend(
            whole
                .into_iter()
                .chain(field)
                .flatten()
                .map(|marking| marking.0.clone()),
        );
    }
    let call = stored_call(template, source)?;
    let saved = host
        .load(&FactKey::new(super::ACTION_CALL_TYPE, &call.turn.id))
        .map_err(Stopped::Host)?;
    let decided = saved.values.map(|values| Decided {
        recorded_as: ActionCallRecord::from_values(&values)
            .and_then(|record| recorded_content(&record, &call).map(str::to_owned)),
        idempotency_key: call.idempotency_key,
    });
    let compared_records = decl
        .contract
        .bindings
        .iter()
        .filter(|binding| binding.mode != BindingMode::Produce)
        .count()
        .saturating_add(1);
    Ok(EvidenceState {
        version: row.reference.version,
        property: property.clone(),
        markings: markings.into_iter().collect(),
        decided,
        compared_records,
    })
}

pub fn propose_stored<H>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    template: &ActionCall<'_>,
    auth: &dyn ActionAuthorizer,
    source: &FactRef,
) -> Result<Proposal, Stopped<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    propose_at(host, catalog, template, auth, source, Pinned::Exactly).map(|(_, proposal)| proposal)
}

pub fn propose_current<H>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    template: &ActionCall<'_>,
    auth: &dyn ActionAuthorizer,
    source: &FactRef,
) -> Result<Proposal, Stopped<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    propose_at(host, catalog, template, auth, source, Pinned::ToRecord)
        .map(|(_, proposal)| proposal)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pinned {
    Exactly,
    ToRecord,
}

fn propose_at<H>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    template: &ActionCall<'_>,
    auth: &dyn ActionAuthorizer,
    source: &FactRef,
    pinned: Pinned,
) -> Result<(FactRef, Proposal), Stopped<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let compiled = validate_mapping(catalog, template)?;
    let mapping = compiled
        .ext
        .action
        .review
        .as_ref()
        .ok_or(Finding::InvalidMapping)?;
    if mapping.subject_type != source.object_type {
        return Err(Finding::Unavailable.into());
    }
    let key = FactKey::new(source.object_type.as_str(), &source.key);
    let row = read_fact(host, catalog, template, auth, &key, false)?;
    if pinned == Pinned::Exactly && row.reference != *source {
        return Err(Finding::StaleEvidence.into());
    }
    let source = &row.reference;
    let graph = decode_graph(&row.values, &mapping.graph_property)?;
    let evidence = ScopedEvidence {
        scope: &template.scope,
        subject_id: &source.key,
        graph: &graph,
        markings: &row.markings,
    };
    let call = stored_call(template, source)?;
    let result = propose_inner(host, catalog, &call, auth, &evidence, Some(source));
    if !matches!(result, Err(Stopped::Host(_)))
        && host.load(&key).map_err(Stopped::Host)?.version.0 != source.version
    {
        return Err(Finding::StaleEvidence.into());
    }
    Ok((source.clone(), result?))
}

pub fn propose<H>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    template: &ActionCall<'_>,
    auth: &dyn ActionAuthorizer,
    evidence: &ScopedEvidence<'_>,
) -> Result<Proposal, Stopped<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    propose_inner(host, catalog, template, auth, evidence, None)
}

fn propose_inner<H>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    template: &ActionCall<'_>,
    auth: &dyn ActionAuthorizer,
    evidence: &ScopedEvidence<'_>,
    source: Option<&FactRef>,
) -> Result<Proposal, Stopped<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let compiled = validate_mapping(catalog, template)?;
    let decl = &compiled.ext.action;
    let mapping = decl.review.as_ref().ok_or(Finding::InvalidMapping)?;
    let graph = evidence_history(template, auth, evidence, &mapping.subject_type)?;
    let mut frontier = OpenWorldFrontier::from_claim_graph(&graph);
    frontier.needs_review_count = 1;
    let mut call = template.clone();
    call.input = project(mapping, evidence.subject_id, &graph)?;
    let (ids, _) = super::split_input::<H::Error>(&call).map_err(refusal)?;
    let mut facts = BTreeMap::new();
    let mut before = BTreeMap::new();
    let mut confirmed = BTreeMap::new();
    let mut markings: BTreeSet<_> = evidence.markings.iter().cloned().collect();
    let retired = graph.superseded_claim_ids();
    for binding in &decl.contract.bindings {
        if binding.mode == BindingMode::Produce {
            continue;
        }
        let id = ids.get(&binding.name).ok_or(Finding::InvalidMapping)?;
        let key = FactKey::new(binding.object_type.as_str(), id);
        let ReadFact {
            reference,
            values,
            markings: bound,
        } = read_fact(host, catalog, &call, auth, &key, true)?;
        markings.extend(bound);
        facts.insert(binding.name.clone(), reference);
        for (predicate, c) in &mapping.confirmations {
            if c.binding == binding.name
                && let Ok(claim) = unique(&graph, &retired, predicate)
                && let Some(RuntimeValue::String(digest)) = values.get(c.digest_property.as_str())
                && claim
                    .canonical_digest()
                    .is_ok_and(|expected| expected == *digest)
            {
                confirmed.insert(predicate.clone(), claim.claim_id.clone());
            }
        }
        before.insert(binding.name.clone(), values);
    }
    let markings: Vec<_> = markings.into_iter().collect();
    let admission = Admission {
        source,
        acceptance: None,
        mapping,
        facts: &facts,
        markings: &markings,
        relied_on: RefCell::default(),
        unmarked: RefCell::default(),
    };
    let mut replay = None;
    let mut result = BTreeMap::new();
    let mut not_revealed = BTreeMap::new();
    let mut captured = None;
    let (finding, intent, acceptance) = match super::commit_v2_action(
        host,
        catalog,
        &call,
        auth,
        Some(&mut captured),
        Some(&admission),
    ) {
        Err(ActionRefusal::TargetNotFound) if captured.is_some() => {
            let prepared = captured.ok_or(Finding::Unavailable)?;
            result = written(decl, &facts, &before, &prepared.writes);
            let acceptance = source
                .map(|source| {
                    accepted_content(
                        &call,
                        source,
                        (&graph, &confirmed),
                        (&admission.relied_on.take(), &result),
                        &markings,
                    )
                })
                .transpose()?;
            not_revealed = withhold_released(&mut result, &admission.unmarked.take());
            (None, Some(prepared.digest), acceptance)
        }
        Ok(super::ActionOutcome::Replayed { record }) => {
            if source.is_some()
                && let Some(recorded) = recorded_content(&record, &call)
            {
                replay = Some((call.idempotency_key.clone(), recorded.to_owned()));
            }
            (Some(Finding::Replay), None, None)
        }
        Ok(super::ActionOutcome::Committed { .. }) => return Err(Finding::Unavailable.into()),
        Err(error) => {
            let finding = match refusal(error) {
                Stopped::Found(Finding::Unavailable) => return Err(Finding::Unavailable.into()),
                Stopped::Found(finding) => finding,
                Stopped::Host(error) => return Err(Stopped::Host(error)),
            };
            (Some(finding), None, None)
        }
    };
    for fact in facts.values() {
        let key = FactKey::new(fact.object_type.as_str(), &fact.key);
        if host.load(&key).map_err(Stopped::Host)?.version.0 != fact.version {
            return Err(Finding::StaleEvidence.into());
        }
    }
    if finding.is_some() && finding != Some(Finding::Replay) {
        confirmed.clear();
    }
    Ok(Proposal {
        scope: template.scope.clone(),
        subject_type: mapping.subject_type.clone(),
        subject_id: evidence.subject_id.to_owned(),
        markings,
        action_id: template.action.action_id.clone(),
        action_version: template.action_version.to_owned(),
        input: call.input,
        facts,
        history: graph,
        confirmed,
        frontier,
        finding,
        result,
        not_revealed,
        acceptance,
        replay,
        intent,
        recorded_as: format!("{}/{}", call.action.action_id, call.idempotency_key),
        evidence_version: source.map(|source| source.version),
    })
}

fn written(
    decl: &super::rules::ActionDecl,
    facts: &BTreeMap<String, FactRef>,
    before: &BTreeMap<String, JsonObject>,
    writes: &[FactWrite],
) -> BTreeMap<String, JsonObject> {
    facts
        .iter()
        .map(|(binding, fact)| {
            let held = before.get(binding);
            let after = writes
                .iter()
                .filter(|write| {
                    write.key.object_type == fact.object_type && write.key.key == fact.key
                })
                .filter_map(|write| match &write.mutation {
                    FactMutation::Put { values } => Some(values),
                    FactMutation::Delete => None,
                })
                .flatten()
                .filter(|(property, value)| {
                    held.and_then(|held| held.get(*property)) != Some(*value)
                        || decl.writes.iter().any(|write| {
                            write.binding == *binding && write.property.as_str() == *property
                        })
                })
                .map(|(property, value)| (property.clone(), value.clone()))
                .keyed();
            (binding.clone(), after)
        })
        .keyed()
}

fn withhold_released(
    result: &mut BTreeMap<String, JsonObject>,
    unmarked: &BTreeSet<(String, String)>,
) -> BTreeMap<String, Vec<String>> {
    let mut withheld = BTreeMap::new();
    for (binding, values) in result {
        let names: Vec<String> = values
            .keys()
            .filter(|field| !unmarked.contains(&(binding.clone(), (*field).clone())))
            .cloned()
            .collect();
        values.retain(|field, _| !names.contains(field));
        if !names.is_empty() {
            withheld.insert(binding.clone(), names);
        }
    }
    withheld
}

fn accepted_content(
    call: &ActionCall<'_>,
    source: &FactRef,
    evidence: (&OwaClaimGraph, &BTreeMap<PropertyId, String>),
    records: (&BTreeMap<String, JsonObject>, &BTreeMap<String, JsonObject>),
    markings: &[MarkingId],
) -> Result<String, Finding> {
    let content = norn_ir::canonical::canonical_json_exact_of(&(
        (
            &call.action.action_id,
            call.action_artifact_id,
            call.action_version,
            &call.scope,
            &call.actor,
        ),
        (&source.object_type, &source.key),
        evidence,
        &call.input,
        records,
        markings,
    ))
    .map_err(|_error| Finding::InvalidEvidence)?;
    Ok(HashProfile::Norn1.hash_canonical_bytes(&[ACCEPTED_DOMAIN, &content].concat()))
}

fn recorded_content<'r>(record: &'r ActionCallRecord, call: &ActionCall<'_>) -> Option<&'r str> {
    (record.attribution.effect_kind.as_deref() == Some("v2") && record.actor == call.actor)
        .then_some(record.turn.as_str())?
        .strip_prefix(&format!("{}/review/", call.turn.id))?
        .split_once('/')
        .map(|(_, recorded)| recorded)
}

fn stored_call<'a>(template: &ActionCall<'a>, source: &FactRef) -> Result<ActionCall<'a>, Finding> {
    let mut call = template.clone();
    call.idempotency_key = norn_ir::canonical::domain_hash_hex(
        b"norn.review.event.v1\0",
        &(
            &call.scope,
            &call.action.action_id,
            &source.object_type,
            &source.key,
        ),
    )
    .map_err(|_error| Finding::InvalidEvidence)?;
    call.turn.id = format!("{}/{}", call.action.action_id, call.idempotency_key);
    Ok(call)
}

pub(in crate::action_commit) struct Admission<'a> {
    acceptance: Option<Accepted<'a>>,
    source: Option<&'a FactRef>,
    mapping: &'a ReviewMapping,
    facts: &'a BTreeMap<String, FactRef>,
    pub(super) markings: &'a [MarkingId],
    pub(super) relied_on: RefCell<BTreeMap<String, JsonObject>>,
    pub(super) unmarked: RefCell<BTreeSet<(String, String)>>,
}

#[derive(Debug, Clone, Copy)]
pub struct Accepted<'a> {
    pub content: &'a str,
    pub recorded_as: &'a str,
}

impl Admission<'_> {
    pub(super) fn bind_turn(&self, turn: &mut String) {
        if let (Some(source), Some(acceptance)) = (self.source, self.acceptance) {
            *turn = format!(
                "{turn}/review/{}/{}",
                source.version, acceptance.recorded_as
            );
        }
    }

    pub(super) fn check_bound<X>(&self, bound: &[super::Bound]) -> Result<(), ActionRefusal<X>> {
        for row in bound {
            if row.mode != BindingMode::Pin {
                return Err(super::invalid("review.binding"));
            }
            if self.facts.get(&row.name).is_none_or(|fact| {
                fact.object_type != row.key.object_type
                    || fact.key != row.key.key
                    || fact.version != row.state.version.0
            }) {
                return Err(ActionRefusal::ApprovedIntentChanged);
            }
        }
        Ok(())
    }

    pub(super) fn attach<X>(
        &self,
        snapshot: &mut super::Snapshot,
        summary: &mut norn_ir::v2::label::IfcSummary,
        labels: &super::LabelCatalog,
    ) -> Result<(), ActionRefusal<X>> {
        use norn_ir::v2::label::LabelExpr;
        let Some(source) = self.source else {
            return Ok(());
        };
        let mut path = super::liveness_path("$review");
        path.property = self.mapping.graph_property.clone();
        let key = FactKey::new(source.object_type.as_str(), &source.key);
        if snapshot
            .0
            .insert(path.clone(), (key, crate::FactVersion(source.version)))
            .is_some()
        {
            return Err(super::invalid("review.path"));
        }
        let label = labels
            .reading_label(self.markings)
            .map_err(|_error| ActionRefusal::TargetNotFound)?;
        summary.write_set_pc = LabelExpr::Join {
            parts: vec![
                summary.write_set_pc.clone(),
                LabelExpr::Static { label },
                LabelExpr::RowMarkings { path },
            ],
        };
        Ok(())
    }
}

pub fn accept_stored<H>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    template: &ActionCall<'_>,
    auth: &dyn ActionAuthorizer,
    source: &FactRef,
    acceptance: Accepted<'_>,
) -> Result<super::ActionOutcome, Stopped<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let (source, proposal) = propose_at(host, catalog, template, auth, source, Pinned::ToRecord)?;
    if let Some(finding) = proposal.finding {
        return Err(finding.into());
    }
    if proposal.acceptance.as_deref() != Some(acceptance.content) {
        return Err(Finding::StaleEvidence.into());
    }
    let compiled = validate_mapping(catalog, template)?;
    let mapping = compiled
        .ext
        .action
        .review
        .as_ref()
        .ok_or(Finding::InvalidMapping)?;
    let mut call = stored_call(template, &source)?;
    call.input = proposal.input;
    call.approved_intent = Some(proposal.intent.ok_or(Finding::ApprovalRequired)?);
    let admission = Admission {
        acceptance: Some(acceptance),
        source: Some(&source),
        mapping,
        facts: &proposal.facts,
        markings: &proposal.markings,
        relied_on: RefCell::default(),
        unmarked: RefCell::default(),
    };
    super::commit_v2_action(host, catalog, &call, auth, None, Some(&admission)).map_err(refusal)
}

pub type EvidenceFields = BTreeMap<ObjectTypeName, BTreeSet<PropertyId>>;

pub fn evidence_fields(artifacts: &[norn_ir::ArtifactEnvelope]) -> Result<EvidenceFields, String> {
    let mut fields = EvidenceFields::new();
    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == norn_ir::ArtifactKind::Action)
    {
        let payload = artifact.payload.to_json_value();
        let mut current = Some(&payload);
        for name in ["extensions", V2_EXTENSION, "action", "review"] {
            current = current.and_then(|v| v.as_object()?.get(name));
        }
        if let Some(raw) = current {
            let mapping: ReviewMapping = raw.decode()?;
            fields
                .entry(mapping.subject_type)
                .or_default()
                .insert(mapping.graph_property);
        }
    }
    Ok(fields)
}

fn decode_graph(row: &JsonObject, property: &PropertyId) -> Result<OwaClaimGraph, Finding> {
    decode_graph_value(row.get(property.as_str()).ok_or(Finding::InvalidEvidence)?)
}

fn decode_graph_value(value: &RuntimeValue) -> Result<OwaClaimGraph, Finding> {
    let text = value.as_str().ok_or(Finding::InvalidEvidence)?;
    let encoded = RuntimeValue::from_json_text(text).map_err(|_error| Finding::InvalidEvidence)?;
    norn_ir::runtime::decode(&encoded).map_err(|_error| Finding::InvalidEvidence)
}

pub(super) fn check_correction<X>(
    catalog: &TypeCatalog<'_>,
    fields: &EvidenceFields,
    row: &super::Bound,
    (after, written): (&JsonObject, Option<&BTreeSet<String>>),
) -> Result<(), ActionRefusal<X>> {
    if fields.is_empty() {
        return Ok(());
    }
    let properties = catalog
        .lineage(&row.key.object_type)
        .into_iter()
        .filter_map(|ty| fields.get(&ty))
        .flatten();
    let written = written.filter(|_| row.state.exists());
    for property in properties {
        if written.is_some_and(|written| !written.contains(property.as_str())) {
            continue;
        }
        let error = || super::invalid("review.history");
        let updated = decode_graph(after, property).map_err(|_error| error())?;
        let graph = checked_history(&updated, &row.key.key, &row.key.object_type)
            .map_err(|_error| error())?;
        row.state.settles(property.as_str());
        row.state.decides(property.as_str());
        let Some(before) = row.state.carried() else {
            continue;
        };
        if !before.contains_key(property.as_str()) {
            continue;
        }
        let prior = decode_graph(before, property).map_err(|_error| error())?;
        let claims: BTreeMap<_, _> = graph
            .claims
            .iter()
            .map(|claim| (&claim.claim_id, claim))
            .collect();
        let edges: BTreeSet<_> = graph.edges.iter().collect();
        if prior
            .claims
            .iter()
            .any(|claim| claims.get(&claim.claim_id).copied() != Some(claim))
            || prior.edges.iter().any(|edge| !edges.contains(edge))
        {
            return Err(error());
        }
    }
    Ok(())
}

pub(super) fn check_delete<X>(
    catalog: &TypeCatalog<'_>,
    fields: &EvidenceFields,
    row: &super::Bound,
) -> Result<(), ActionRefusal<X>> {
    let Some(values) = row.state.carried() else {
        return Ok(());
    };
    let properties = catalog
        .lineage(&row.key.object_type)
        .into_iter()
        .filter_map(|ty| fields.get(&ty))
        .flatten();
    for property in properties {
        row.state.decides(property.as_str());
        if !values.contains_key(property.as_str()) {
            continue;
        }
        let error = || super::invalid("review.history");
        let graph = decode_graph(values, property).map_err(|_error| error())?;
        let graph = checked_history(&graph, &row.key.key, &row.key.object_type)
            .map_err(|_error| error())?;
        if !graph.claims.is_empty() || !graph.edges.is_empty() {
            return Err(error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod history_validation_tests {
    use super::{Finding, checked_history};
    use norn_ir::ObjectTypeName;
    use norn_ir::RuntimeValue;
    use norn_ir::provenance::{SourceRecordRef, UtcTimestamp};
    use norn_ir::v2::owa::{OwaClaim, OwaClaimGraph, OwaEdge, OwaEdgeKind};

    fn claim(claim_id: &str, recorded_at: &str) -> OwaClaim {
        OwaClaim {
            claim_id: claim_id.to_owned(),
            subject_type: "example.Scan".to_owned(),
            subject_id: "scan-1".to_owned(),
            predicate: "amount".to_owned(),
            value: RuntimeValue::String("720.00".to_owned()),
            occurred_on: UtcTimestamp("2026-01-01T10:00:00Z".to_owned()),
            recorded_at: UtcTimestamp(recorded_at.to_owned()),
            evidence_digest: format!("digest-{claim_id}"),
            source_ref: SourceRecordRef::new("ocr", format!("page-{claim_id}")),
            confidence_bps: 8_000,
        }
    }

    fn edge(from: &str, to: &str) -> OwaEdge {
        OwaEdge {
            from_claim_id: from.to_owned(),
            to_claim_id: to.to_owned(),
            kind: OwaEdgeKind::Supersedes,
            rationale: None,
            recorded_at: None,
        }
    }

    #[test]
    fn history_rejects_supersession_cycles_and_accepts_acyclic_corrections() {
        let subject = ObjectTypeName("example.Scan".to_owned());
        let cyclic = OwaClaimGraph {
            claims: vec![
                claim("first", "2026-01-01T10:01:00Z"),
                claim("second", "2026-01-01T10:02:00Z"),
            ],
            edges: vec![edge("second", "first"), edge("first", "second")],
        };
        assert_eq!(
            checked_history(&cyclic, "scan-1", &subject),
            Err(Finding::InvalidEvidence)
        );

        let acyclic = OwaClaimGraph {
            claims: cyclic.claims,
            edges: vec![edge("second", "first")],
        };
        assert!(checked_history(&acyclic, "scan-1", &subject).is_ok());
    }
}
