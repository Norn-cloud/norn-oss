//! Deterministic comparison of reviewed assertions against already authorized projections.
//! Never resolves receipts, queries a cell or interprets display text.

mod precedence;

use norn_ir::completeness::{
    Analysis, Applicability, Assertion, Batch, Binding, BindingStatus, Capability, Cardinality,
    Citation, Finding, Grade, Kind, Observation, Pins, Probe, Reason, Report, RowPair,
    SchemaVersion, Verdict,
};
use std::collections::{BTreeMap, BTreeSet};

pub use norn_ir::completeness::{
    AccessExpectation, ActorSeparation, ClientComparison, ClientExercise, ClientOutcome,
    ClientParity, ClientReport, ClientSurface, ComparisonPolicy, ParityVerdict,
};

/// Recompute the reference from the authorized probe and cover every client surface.
/// Missing exercises stay unknown, even when the remaining reports match.
///
/// # Errors
/// Invalid probes and duplicate exercises for one surface are ambiguous.
pub fn compare_clients(input: &ClientComparison) -> Result<ClientReport, &'static str> {
    use ClientSurface::{Cli, Hosted, Native, Web};
    let reference = compare_reviewed(&input.probe, input.policy.as_ref())?;
    let mut results = BTreeMap::new();
    for exercise in &input.exercises {
        let result = if let ClientOutcome::Evidence(batches) = &exercise.outcome {
            replay_client(input, &reference, exercise, batches)?
        } else {
            compare_client(&reference, exercise)
        };
        if results.insert(exercise.surface, result).is_some() {
            return Err("duplicate client surface");
        }
    }
    let clients = [Cli, Hosted, Web, Native]
        .into_iter()
        .map(|surface| {
            results.remove(&surface).unwrap_or_else(|| ClientParity {
                surface,
                verdict: ParityVerdict::Unknown,
                evidence_count: 0,
                evidence_grades: BTreeSet::new(),
            })
        })
        .collect();
    Ok(ClientReport { reference, clients })
}

fn in_scope<'a>(probe: &'a Probe, batches: &'a [Batch]) -> impl Iterator<Item = &'a Observation> {
    batches
        .iter()
        .filter(|batch| batch.pins == probe.pins)
        .flat_map(|batch| &batch.observations)
        .filter(|event| event.commit_seq >= probe.first_commit)
}

/// A wider interval or a different collector can yield identical verdicts.
/// Keep coverage attached to its window so disjoint batches cannot be spliced.
fn same_windows<'a>(probe: &'a Probe, batches: &'a [Batch]) -> bool {
    let history = |input: &'a [Batch]| {
        input
            .iter()
            .filter(|b| b.pins == probe.pins)
            .filter_map(|b| b.window.as_ref())
            .map(|w| {
                let coverage = w
                    .coverage
                    .iter()
                    .map(|c| {
                        (
                            &c.requirement_id,
                            &c.assertion_id,
                            c.kind,
                            c.causal_links_complete,
                        )
                    })
                    .collect::<BTreeSet<_>>();
                (
                    w.first_commit,
                    w.through_commit,
                    w.gap_free,
                    &w.sources,
                    coverage,
                )
            })
            .collect::<BTreeSet<_>>()
    };
    history(batches) == history(&probe.evidence)
}

/// Compare exact authorized facts as well as conclusions. Ordering and repeated
/// delivery of identical observations do not change the observed history.
fn replay_client(
    input: &ClientComparison,
    reference: &Report,
    exercise: &ClientExercise,
    batches: &[Batch],
) -> Result<ClientParity, &'static str> {
    let probe = &input.probe;
    let mut result = compare_client(reference, exercise);
    if batches.iter().any(|batch| batch.pins != probe.pins) {
        result.verdict = ParityVerdict::Mismatch;
        return Ok(result);
    }
    if result.verdict == ParityVerdict::Mismatch || batches.is_empty() {
        return Ok(result);
    }
    let events = in_scope(probe, batches).collect::<BTreeSet<_>>();
    if events.is_empty() && batches.iter().all(|batch| batch.window.is_none()) {
        return Ok(result);
    }
    let report = compare_batches(probe, input.policy.as_ref(), batches)?;
    let projection = ClientExercise {
        surface: exercise.surface,
        expected_access: exercise.expected_access,
        outcome: ClientOutcome::Projection(report),
    };
    result = compare_client(reference, &projection);
    if events != in_scope(probe, &probe.evidence).collect::<BTreeSet<_>>()
        || !same_windows(probe, batches)
    {
        result.verdict = ParityVerdict::Mismatch;
    }
    Ok(result)
}

/// Compare separately collected client reports with a reviewed reference.
/// Raw evidence needs the full probe in `compare_clients` for replay.
/// Reports compare findings, evidence grades/counts and every pin. This does not
/// authenticate adapter inputs.
#[must_use]
pub fn compare_client(reference: &Report, exercise: &ClientExercise) -> ClientParity {
    let grades = |r: &Report| {
        r.findings
            .iter()
            .flat_map(|f| &f.evidence)
            .map(|c| c.grade)
            .collect::<BTreeSet<_>>()
    };
    let evidence_count = match &exercise.outcome {
        ClientOutcome::Projection(r) => r.findings.iter().fold(0_u64, |n, f| {
            n.saturating_add(u64::try_from(f.evidence.len()).unwrap_or(u64::MAX))
        }),
        ClientOutcome::DeniedRead { .. } => 1,
        ClientOutcome::Evidence(_) | ClientOutcome::Untested => 0,
    };
    let evidence_grades = match &exercise.outcome {
        ClientOutcome::Projection(r) => grades(r),
        ClientOutcome::DeniedRead { citation, .. } => [citation.grade].into(),
        ClientOutcome::Evidence(_) | ClientOutcome::Untested => BTreeSet::new(),
    };
    let verdict = match &exercise.outcome {
        ClientOutcome::Untested => ParityVerdict::Unknown,
        _ if !valid_reference(reference) => ParityVerdict::Mismatch,
        ClientOutcome::DeniedRead { citation, pins } => {
            if exercise.expected_access != AccessExpectation::Denied
                || validate_pins(pins).is_err()
                || citation.origin != pins.origin
                || citation.reference.trim().is_empty()
                || !same_report_pins(reference, pins)
            {
                ParityVerdict::Mismatch
            } else if matches!(citation.grade, Grade::Sampled | Grade::RuntimeEnforced) {
                ParityVerdict::Match
            } else {
                ParityVerdict::Unknown
            }
        }
        ClientOutcome::Evidence(_) | ClientOutcome::Projection(_)
            if exercise.expected_access != AccessExpectation::Allowed =>
        {
            ParityVerdict::Mismatch
        }
        ClientOutcome::Evidence(_) => ParityVerdict::Unknown,
        ClientOutcome::Projection(report) => {
            if reference == report {
                ParityVerdict::Match
            } else {
                ParityVerdict::Mismatch
            }
        }
    };
    ClientParity {
        surface: exercise.surface,
        verdict,
        evidence_count,
        evidence_grades,
    }
}

fn valid_finding_id(f: &Finding) -> bool {
    !f.requirement_id.trim().is_empty()
        && !f.assertion_id.trim().is_empty()
        && f.trigger_ref
            .as_deref()
            .is_none_or(|id| !id.trim().is_empty())
}

/// Single-client callers supply their own reference. Equality alone would
/// accept two copies of a malformed report.
fn valid_reference(report: &Report) -> bool {
    if report_pins(report).iter().any(|pin| pin.trim().is_empty()) {
        return false;
    }
    let mut applicable = BTreeSet::new();
    let mut instances = BTreeSet::new();
    let mut shapes = BTreeMap::new();
    let mut gaps = BTreeMap::new();
    for f in &report.findings {
        if !valid_finding_id(f) || !supported_conclusion(f, report) {
            return false;
        }
        let id = (&f.requirement_id, &f.assertion_id);
        let gap = f.reason == Reason::UnsupportedTransition;
        if !instances.insert((id, gap, &f.trigger_ref)) {
            return false;
        }
        if gap {
            gaps.insert(id, &f.implementation_ids);
            continue;
        }
        let shape = (
            f.trigger_ref.is_some(),
            f.analysis,
            f.capability,
            f.binding_status,
            &f.implementation_ids,
            &f.missing_bindings,
        );
        if shapes.insert(id, shape).is_some_and(|prior| prior != shape) {
            return false;
        }
        if f.verdict != Verdict::Excluded && f.reason != Reason::UnknownApplicability {
            applicable.insert(id);
        }
    }
    gaps.into_iter().all(|(id, ids)| {
        applicable.contains(&id)
            && shapes.get(&id).is_some_and(|s| {
                s.2 == Capability::Unknown && s.3 == BindingStatus::Complete && s.4 == ids
            })
    }) && u64::try_from(applicable.len()) == Ok(report.applicable_assertions)
}

fn consistent_binding(f: &Finding) -> bool {
    let (ids, missing) = (!f.implementation_ids.is_empty(), f.missing_bindings.is_empty());
    matches!(
        (f.binding_status, ids, missing),
        (BindingStatus::Unresolved, false, _)
            | (BindingStatus::Complete, true, true)
            | (BindingStatus::Partial, true, false)
    ) && (f.capability != Capability::Present || f.binding_status == BindingStatus::Complete)
        && (f.capability != Capability::Absent
            || (f.verdict == Verdict::ProvenAbsence && f.reason == Reason::UnsupportedTransition))
}

fn missing_evidence_reason(f: &Finding) -> bool {
    let complete = f.binding_status == BindingStatus::Complete;
    let triggered = f.trigger_ref.is_some();
    matches!(
        (f.reason, triggered, complete, f.capability, f.analysis),
        (Reason::UnknownApplicability, false, _, _, _)
            | (Reason::UnresolvedBinding, false, false, _, _)
            | (Reason::UnknownCapability, false, true, Capability::Unknown, _)
            | (Reason::UnknownCapability, true, true, _, Analysis::CapabilityGap)
            | (Reason::IncompleteWindow, true, true, _, _)
            | (Reason::IncompleteWindow, false, true, Capability::Present, _)
            | (Reason::UnlinkedEffect, true, _, _, _)
    )
}

/// Single-report checks enforce the comparator's structural invariants.
/// Only the full probe can establish the underlying facts and coverage.
fn supported_conclusion(f: &Finding, report: &Report) -> bool {
    let mut window = false;
    let mut structural = false;
    for c in &f.evidence {
        if c.origin != report.origin
            || c.reference.trim().is_empty()
            || (c.grade == Grade::Unknown && f.verdict != Verdict::MissingEvidence)
        {
            return false;
        }
        structural |= c.grade == Grade::Structural;
        window |= c.grade == Grade::Structural && c.reference == report.window_ref;
    }
    if !consistent_binding(f) {
        return false;
    }
    if f.verdict == Verdict::MissingEvidence {
        return missing_evidence_reason(f);
    }
    if f.verdict == Verdict::Excluded {
        return f.reason == Reason::OutOfScope && f.trigger_ref.is_none();
    }
    if f.binding_status != BindingStatus::Complete || f.evidence.is_empty() {
        return false;
    }
    match f.verdict {
        Verdict::Satisfied => f.trigger_ref.is_some() && f.reason == Reason::Matched,
        Verdict::NotTriggered => {
            f.trigger_ref.is_none()
                && window
                && f.reason == Reason::NoTrigger
                && f.capability == Capability::Present
        }
        Verdict::Counterexample => {
            f.trigger_ref.is_some()
                && matches!(
                    f.reason,
                    Reason::KeyMismatch
                        | Reason::UnlinkedEffect
                        | Reason::OutstandingPastDeadline
                        | Reason::DuplicateCommit
                )
        }
        Verdict::ProvenAbsence => {
            (window
                && f.reason == Reason::CompleteWindow
                && f.capability == Capability::Present
                && f.trigger_ref.is_some())
                || (structural
                    && f.reason == Reason::UnsupportedTransition
                    && f.capability == Capability::Absent
                    && f.analysis == Analysis::CapabilityGap
                    && f.trigger_ref.is_none())
        }
        Verdict::MissingEvidence | Verdict::Excluded => false,
    }
}

fn report_pins(r: &Report) -> [&str; 6] {
    [
        &r.profile_revision,
        &r.definition_revision,
        &r.binding_revision,
        &r.run_ref,
        &r.scope_ref,
        &r.window_ref,
    ]
}

fn projection_pins(p: &Pins) -> [&str; 6] {
    [
        &p.profile_revision,
        &p.definition_revision,
        &p.binding_revision,
        &p.run_ref,
        &p.scope_ref,
        &p.window_ref,
    ]
}

fn same_report_pins(report: &Report, pins: &Pins) -> bool {
    report.origin == pins.origin && report_pins(report) == projection_pins(pins)
}

/// Both sides must bind the same nonempty roles without aliasing properties.
/// Each parent and child must be part of the authorized mutation scan.
#[must_use]
pub fn reviewed_rows(pair: &RowPair, sources: &BTreeSet<String>) -> bool {
    pair.trigger.parent_role == pair.effect.parent_role
        && pair
            .trigger
            .properties
            .keys()
            .eq(pair.effect.properties.keys())
        && [&pair.trigger, &pair.effect].into_iter().all(|m| {
            sources.contains(&m.parent_type)
                && sources.contains(&m.row_type)
                && m.parent_type != m.row_type
                && !m.properties.is_empty()
                && !m.properties.contains_key(&m.parent_role)
                && m.properties.values().collect::<BTreeSet<_>>().len() == m.properties.len()
                && [&m.parent_type, &m.row_type, &m.parent_role, &m.link]
                    .into_iter()
                    .chain(m.properties.keys())
                    .chain(m.properties.values())
                    .all(|id| !id.trim().is_empty())
        })
}

/// Compare a single reviewed profile with its pinned, authorized evidence.
///
/// # Errors
/// Reject missing pins, invalid assertions and ambiguous identities instead
/// of selecting whichever record arrived first.
pub fn compare(probe: &Probe) -> Result<Report, &'static str> {
    compare_reviewed(probe, None)
}

/// Compare with reviewed role and decision constraints at the pinned binding revision.
/// The adapter must supply authenticated principal IDs in one identity space.
///
/// # Errors
/// Reject stale, ambiguous or unknown role constraints and invalid probes.
pub fn compare_reviewed(
    probe: &Probe,
    policy: Option<&ComparisonPolicy>,
) -> Result<Report, &'static str> {
    compare_batches(probe, policy, &probe.evidence)
}

fn compare_batches(
    probe: &Probe,
    policy: Option<&ComparisonPolicy>,
    batches: &[Batch],
) -> Result<Report, &'static str> {
    let p = &probe.pins;
    validate_pins(p)?;
    let bindings = reviewed_bindings(probe)?;
    let assertions = reviewed(probe)?;
    if policy.is_some_and(|policy| policy.binding_revision != p.binding_revision) {
        return Err("stale comparison policy");
    }
    let rules = actor_rules(
        &assertions,
        policy.map_or(&[], |v| v.separations.as_slice()),
    )?;
    let events = observations(probe, batches)?;
    let windows = candidate_windows(probe, batches);
    let mut findings = Vec::new();
    let applicable_assertions = assertions
        .values()
        .filter(|a| a.applicability == Applicability::Applicable)
        .count();
    for (&id, &a) in &assertions {
        let binding = bindings.get(&id).copied();
        let base = baseline(a, binding);
        if a.applicability != Applicability::Applicable {
            findings.push(base);
            continue;
        }
        if let Some(reference) = binding
            .filter(|_| base.binding_status == BindingStatus::Complete)
            .filter(|b| b.opaque_edges.is_empty() && b.path_refs.is_empty())
            .and_then(|b| b.closed_transition_ref.as_ref())
            .filter(|r| !r.trim().is_empty())
        {
            let mut gap = base.clone();
            gap.analysis = Analysis::CapabilityGap;
            gap.capability = Capability::Absent;
            gap.evidence.insert(cite(p, reference, Grade::Structural));
            findings.push(result(
                gap,
                Verdict::ProvenAbsence,
                Reason::UnsupportedTransition,
            ));
        }
        let complete = covers(&windows, a);
        let last_unlinked = events.last_unlinked(a);
        let mut triggered = false;
        let candidates = events
            .by_action
            .get(a.trigger.as_str())
            .into_iter()
            .flatten()
            .copied()
            .filter(|e| e.kind == Kind::Original && e.commit_seq <= a.deadline_commit);
        for t in candidates {
            triggered = true;
            let mut f = base.clone();
            f.trigger_ref = Some(t.instance_ref.clone());
            record(&mut f, p, t);
            let unlinked = last_unlinked.is_some_and(|seq| seq >= t.commit_seq);
            findings.push(evaluate(
                f,
                p,
                a,
                t,
                &events,
                complete && !unlinked,
                rules.get(&id).copied(),
            ));
        }
        if !triggered {
            let mut f = base;
            if complete && f.capability == Capability::Present {
                f.evidence.insert(cite(p, &p.window_ref, Grade::Structural));
                f = result(f, Verdict::NotTriggered, Reason::NoTrigger);
            }
            findings.push(f);
        }
    }
    if let Some(policy) = policy {
        precedence::apply(&assertions, &policy.decisions, &events, &mut findings)?;
    }
    Ok(Report {
        schema: SchemaVersion::V1,
        profile_revision: p.profile_revision.clone(),
        definition_revision: p.definition_revision.clone(),
        binding_revision: p.binding_revision.clone(),
        scope_ref: p.scope_ref.clone(),
        run_ref: p.run_ref.clone(),
        window_ref: p.window_ref.clone(),
        origin: p.origin,
        applicable_assertions: u64::try_from(applicable_assertions)
            .map_err(|_overflow| "assertion count overflow")?,
        findings,
    })
}

type Bindings<'a> = BTreeMap<(&'a String, &'a String), &'a Binding>;

fn reviewed_bindings(probe: &Probe) -> Result<Bindings<'_>, &'static str> {
    let mut bindings = BTreeMap::new();
    for b in &probe.bindings {
        if bindings
            .insert((&b.requirement_id, &b.assertion_id), b)
            .is_some()
        {
            return Err("duplicate binding");
        }
    }
    Ok(bindings)
}

type ActorRules<'a> = BTreeMap<(&'a String, &'a String), &'a ActorSeparation>;

fn actor_rules<'a>(
    assertions: &Assertions<'_>,
    separations: &'a [ActorSeparation],
) -> Result<ActorRules<'a>, &'static str> {
    let mut rules = BTreeMap::new();
    for rule in separations {
        let id = (&rule.requirement_id, &rule.assertion_id);
        if rule.trigger_actor_key.trim().is_empty()
            || rule.effect_actor_key.trim().is_empty()
            || !assertions.contains_key(&id)
            || rules.insert(id, rule).is_some()
        {
            return Err("invalid actor separation");
        }
    }
    Ok(rules)
}

type CoverageIndex<'a> = BTreeMap<(&'a str, &'a str, Kind, &'a BTreeSet<String>), u64>;

/// Repeated reports for one pinned interval and source set must agree.
/// A distinct interval may independently prove full coverage.
fn candidate_windows<'a>(probe: &Probe, batches: &'a [Batch]) -> CoverageIndex<'a> {
    let mut groups = BTreeMap::new();
    for window in batches
        .iter()
        .filter(|batch| batch.pins == probe.pins)
        .filter_map(|batch| batch.window.as_ref())
        .filter(|w| w.first_commit <= probe.first_commit)
    {
        let key = (window.first_commit, window.through_commit, &window.sources);
        let (gap_free, claims) = groups.entry(key).or_insert_with(|| (true, BTreeMap::new()));
        *gap_free &= window.gap_free;
        for c in &window.coverage {
            let claim = (c.requirement_id.as_str(), c.assertion_id.as_str(), c.kind);
            *claims.entry(claim).or_insert(true) &= c.causal_links_complete;
        }
    }
    let mut index = CoverageIndex::new();
    for ((_, through, sources), (gap_free, claims)) in groups {
        if !gap_free {
            continue;
        }
        for ((requirement, assertion, kind), complete) in claims {
            if complete {
                let latest = index
                    .entry((requirement, assertion, kind, sources))
                    .or_default();
                *latest = (*latest).max(through);
            }
        }
    }
    index
}

fn effect_kind(analysis: Analysis) -> Option<Kind> {
    match analysis {
        Analysis::Measurement | Analysis::Interval => Some(Kind::Point),
        Analysis::Decision => Some(Kind::Decision),
        Analysis::Attribution | Analysis::TransactionEffect | Analysis::Compensation => {
            Some(Kind::Original)
        }
        Analysis::CapabilityGap => None,
    }
}

fn covers(index: &CoverageIndex<'_>, a: &Assertion) -> bool {
    effect_kind(a.analysis).is_some_and(|kind| {
        let key = (
            a.requirement_id.as_str(),
            a.assertion_id.as_str(),
            kind,
            &a.sources,
        );
        index
            .get(&key)
            .is_some_and(|through| *through >= a.deadline_commit)
    })
}

fn validate_pins(p: &Pins) -> Result<(), &'static str> {
    if projection_pins(p).iter().any(|s| s.trim().is_empty()) {
        return Err("empty projection pin");
    }
    Ok(())
}

type Assertions<'a> = BTreeMap<(&'a String, &'a String), &'a Assertion>;

fn reviewed(probe: &Probe) -> Result<Assertions<'_>, &'static str> {
    let mut assertions = BTreeMap::new();
    for a in &probe.assertions {
        if a.keys.is_empty()
            || a.sources.is_empty()
            || a.deadline_commit < probe.first_commit
            || [
                &a.requirement_id,
                &a.assertion_id,
                &a.trigger,
                &a.effect,
                &a.source.locator,
                &a.source.revision,
                &a.source.license,
                &a.rationale,
            ]
            .into_iter()
            .chain(&a.keys)
            .chain(&a.sources)
            .any(|x| x.trim().is_empty())
        {
            return Err("invalid reviewed assertion");
        }
        if assertions
            .insert((&a.requirement_id, &a.assertion_id), a)
            .is_some()
        {
            return Err("duplicate assertion");
        }
    }
    Ok(assertions)
}

type Receipt<'a> = (Kind, &'a str, &'a str, &'a BTreeSet<String>);

fn receipt(e: &Observation) -> Receipt<'_> {
    (e.kind, &e.action, &e.commit_ref, &e.version_refs)
}

#[derive(Default)]
struct Observations<'a> {
    /// A receipt must have a single resolved parent across all deliveries, even late retries.
    receipt_parents: BTreeMap<Receipt<'a>, Option<&'a str>>,
    /// Different versions can share a commit, but never move its original position.
    commit_positions: BTreeMap<&'a str, Option<u64>>,
    by_action: BTreeMap<&'a str, Vec<&'a Observation>>,
    effects: BTreeMap<&'a str, Vec<&'a Observation>>,
    instances: BTreeMap<&'a str, &'a Observation>,
}

/// Coverage and evaluation must consider the same evidence, including
/// unresolved compensation reported after the original window closed.
fn relevant(a: &Assertion, e: &Observation, expected: Kind) -> bool {
    if e.commit_seq > a.deadline_commit {
        return a.analysis == Analysis::Compensation && e.kind == Kind::Outstanding;
    }
    e.kind == expected || e.kind == Kind::Collector
}

impl Observations<'_> {
    fn conflicting_position(&self, event: &Observation) -> bool {
        self.commit_positions.get(event.commit_ref.as_str()) == Some(&None)
    }

    /// Only triggers at or before an unresolved candidate lose coverage.
    fn last_unlinked(&self, a: &Assertion) -> Option<u64> {
        let kind = effect_kind(a.analysis)?;
        self.by_action
            .get(a.effect.as_str())?
            .iter()
            .filter(|e| relevant(a, e, kind) && !self.has_trigger(a, e))
            .map(|e| e.commit_seq)
            .max()
    }

    /// Resolve within the same pinned projection, independent of input order.
    /// A dangling reference cannot rule out a missing causal link.
    fn has_trigger(&self, a: &Assertion, e: &Observation) -> bool {
        e.trigger_ref
            .as_deref()
            .and_then(|id| self.instances.get(id))
            .is_some_and(|t| {
                t.kind == Kind::Original
                    && t.action == a.trigger
                    && follows(t, e)
                    && t.grade != Grade::Unknown
                    && !self.conflicting_position(t)
                    && linked(a, t)
            })
    }
}

/// Pick the first transport ID in sorted order per original and resolve every
/// causal edge through that same identity, including retries of a trigger.
fn observations<'a>(
    probe: &'a Probe,
    batches: &'a [Batch],
) -> Result<Observations<'a>, &'static str> {
    let mut index = Observations::default();
    let mut originals = BTreeMap::new();
    for e in in_scope(probe, batches) {
        if e.instance_ref.trim().is_empty() || e.commit_ref.trim().is_empty() {
            return Err("empty observation identity");
        }
        if index
            .instances
            .insert(&e.instance_ref, e)
            .is_some_and(|prior| prior != e)
        {
            return Err("conflicting observation identity");
        }
    }
    if index
        .instances
        .values()
        .flat_map(|e| &e.version_refs)
        .any(|r| r.trim().is_empty())
    {
        return Err("empty observation version reference");
    }
    let mut aliases = BTreeMap::new();
    for (&id, &e) in &index.instances {
        if e.kind == Kind::Original && !e.version_refs.is_empty() {
            let identity = (&e.action, &e.commit_ref, &e.version_refs);
            let first = *originals.entry(identity).or_insert(id);
            if first != id {
                aliases.insert(id, first);
            }
        }
    }
    let canonical = |id| aliases.get(&id).copied().unwrap_or(id);
    let parent = |e: &'a Observation| e.trigger_ref.as_deref().map(canonical);
    for (&id, &e) in &index.instances {
        if matches!(e.kind, Kind::Decision | Kind::Original | Kind::Point) {
            let position = index
                .commit_positions
                .entry(&e.commit_ref)
                .or_insert(Some(e.commit_seq));
            if *position != Some(e.commit_seq) {
                *position = None;
            }
        }
        if matches!(e.kind, Kind::Decision | Kind::Point) {
            let request = parent(e);
            let owner = index.receipt_parents.entry(receipt(e)).or_insert(request);
            if *owner != request {
                *owner = None;
            }
        }
        if let Some(first) = aliases.get(id).and_then(|key| index.instances.get(key)) {
            if first.commit_seq != e.commit_seq
                || first.keys != e.keys
                || first.grade != e.grade
                || parent(first) != parent(e)
            {
                return Err("conflicting original attribution");
            }
            continue;
        }
        index.by_action.entry(&e.action).or_default().push(e);
        if let Some(trigger) = parent(e).filter(|r| !r.trim().is_empty()) {
            index.effects.entry(trigger).or_default().push(e);
        }
    }
    Ok(index)
}

fn baseline(a: &Assertion, b: Option<&Binding>) -> Finding {
    let ids = b.map_or_else(BTreeSet::new, |b| b.implementation_ids.clone());
    let mut missing = b.map_or_else(BTreeSet::new, |b| b.missing_bindings.clone());
    if !ids.contains(&a.trigger) {
        missing.insert("trigger".to_owned());
    }
    if !ids.contains(&a.effect) {
        missing.insert("effect".to_owned());
    }
    let status = if ids.is_empty() {
        BindingStatus::Unresolved
    } else if missing.is_empty() {
        BindingStatus::Complete
    } else {
        BindingStatus::Partial
    };
    let present = status == BindingStatus::Complete
        && b.is_some_and(|b| {
            b.path_refs.iter().any(|r| !r.trim().is_empty())
                && b.opaque_edges.is_empty()
                && b.closed_transition_ref.is_none()
        });
    let (verdict, reason) = match a.applicability {
        Applicability::Unknown => (Verdict::MissingEvidence, Reason::UnknownApplicability),
        Applicability::Excluded => (Verdict::Excluded, Reason::OutOfScope),
        Applicability::Applicable if status != BindingStatus::Complete => {
            (Verdict::MissingEvidence, Reason::UnresolvedBinding)
        }
        Applicability::Applicable if !present => {
            (Verdict::MissingEvidence, Reason::UnknownCapability)
        }
        Applicability::Applicable => (Verdict::MissingEvidence, Reason::IncompleteWindow),
    };
    Finding {
        requirement_id: a.requirement_id.clone(),
        assertion_id: a.assertion_id.clone(),
        trigger_ref: None,
        analysis: a.analysis,
        implementation_ids: ids,
        binding_status: status,
        missing_bindings: missing,
        capability: if present {
            Capability::Present
        } else {
            Capability::Unknown
        },
        verdict,
        reason,
        evidence: BTreeSet::new(),
        remediation: a.remediation.clone(),
    }
}

fn result(mut f: Finding, verdict: Verdict, reason: Reason) -> Finding {
    f.verdict = verdict;
    f.reason = reason;
    f
}

fn cite(p: &Pins, r: &str, grade: Grade) -> Citation {
    Citation {
        reference: r.to_owned(),
        origin: p.origin,
        grade,
    }
}

fn record(f: &mut Finding, p: &Pins, e: &Observation) {
    f.evidence.insert(cite(p, &e.commit_ref, e.grade));
    f.evidence
        .extend(e.version_refs.iter().map(|r| cite(p, r, e.grade)));
}

fn follows(trigger: &Observation, effect: &Observation) -> bool {
    trigger.commit_seq < effect.commit_seq && trigger.commit_ref != effect.commit_ref
}

fn linked(a: &Assertion, e: &Observation) -> bool {
    !e.version_refs.is_empty()
        && a.keys
            .iter()
            .all(|k| e.keys.get(k).is_some_and(|v| !v.trim().is_empty()))
}

type WitnessKey<'a> = (&'a str, Option<&'a BTreeSet<String>>);

/// Resolve every retry for the same trigger before treating any one copy
/// as a witness, including as a counterexample. Positions are checked globally.
fn receipt_witnesses<'a>(
    effects: &[&'a Observation],
    action: &str,
    expected: Kind,
) -> BTreeMap<WitnessKey<'a>, Option<&'a Observation>> {
    let mut witnesses = BTreeMap::new();
    for &e in effects {
        if !matches!(expected, Kind::Decision | Kind::Point)
            || e.kind != expected
            || e.action != action
        {
            continue;
        }
        let key = (e.commit_ref.as_str(), (expected == Kind::Point).then_some(&e.version_refs));
        let witness = witnesses.entry(key).or_insert(Some(e));
        if witness.is_some_and(|prior| {
            prior.version_refs != e.version_refs || prior.keys != e.keys || prior.grade != e.grade
        }) {
            *witness = None;
        }
    }
    witnesses
}

fn disputed_receipt<'a>(
    events: &Observations<'a>,
    witnesses: &BTreeMap<WitnessKey<'a>, Option<&'a Observation>>,
    e: &'a Observation,
) -> bool {
    let key = (e.commit_ref.as_str(), (e.kind == Kind::Point).then_some(&e.version_refs));
    (matches!(e.kind, Kind::Decision | Kind::Point)
        && (witnesses.get(&key) == Some(&None)
            || events.receipt_parents.get(&receipt(e)) == Some(&None)))
        || (matches!(e.kind, Kind::Decision | Kind::Original | Kind::Point)
            && events.conflicting_position(e))
}

/// Original effects are distinct by commit and exact version set, so a replay
/// with a new transport identity still counts once.
fn evaluate(
    mut f: Finding,
    p: &Pins,
    a: &Assertion,
    t: &Observation,
    events: &Observations<'_>,
    complete: bool,
    separation: Option<&ActorSeparation>,
) -> Finding {
    if f.binding_status != BindingStatus::Complete
        || !linked(a, t)
        || t.grade == Grade::Unknown
        || events.conflicting_position(t)
    {
        return result(f, Verdict::MissingEvidence, Reason::UnlinkedEffect);
    }
    let Some(expected) = effect_kind(a.analysis) else {
        return result(f, Verdict::MissingEvidence, Reason::UnknownCapability);
    };
    let mut commits = BTreeSet::new();
    let mut conflicting_receipt = false;
    let mut uncertain = false;
    let effects = events
        .effects
        .get(t.instance_ref.as_str())
        .map_or_default(Vec::as_slice);
    let witnesses = receipt_witnesses(effects, &a.effect, expected);
    for &e in effects.iter().filter(|e| e.action == a.effect) {
        if !relevant(a, e, expected) {
            continue;
        }
        if disputed_receipt(events, &witnesses, e) {
            conflicting_receipt = true;
            continue;
        }
        if e.kind == Kind::Collector || e.grade == Grade::Unknown || !follows(t, e) || !linked(a, e)
        {
            uncertain = true;
            continue;
        }
        record(&mut f, p, e);
        if !a.keys.iter().all(|k| t.keys.get(k) == e.keys.get(k)) {
            return result(f, Verdict::Counterexample, Reason::KeyMismatch);
        }
        if e.kind == Kind::Outstanding {
            return result(f, Verdict::Counterexample, Reason::OutstandingPastDeadline);
        }
        if let Some(rule) = separation {
            let pair = t
                .keys
                .get(&rule.trigger_actor_key)
                .zip(e.keys.get(&rule.effect_actor_key));
            let Some((actor, peer)) =
                pair.filter(|(x, y)| !x.trim().is_empty() && !y.trim().is_empty())
            else {
                uncertain = true;
                continue;
            };
            if norn_canonical::nfc(actor.trim()) == norn_canonical::nfc(peer.trim()) {
                return result(f, Verdict::Counterexample, Reason::KeyMismatch);
            }
        }
        let versions = matches!(e.kind, Kind::Original | Kind::Point).then_some(&e.version_refs);
        commits.insert((&e.commit_ref, versions));
    }
    if commits.len() > 1 && a.cardinality == Cardinality::ExactlyOne {
        return result(f, Verdict::Counterexample, Reason::DuplicateCommit);
    }
    let needs_window = a.analysis == Analysis::Interval || a.cardinality == Cardinality::ExactlyOne;
    if conflicting_receipt {
        return result(f, Verdict::MissingEvidence, Reason::UnlinkedEffect);
    }
    if !commits.is_empty() && needs_window && !complete {
        return result(f, Verdict::MissingEvidence, Reason::IncompleteWindow);
    }
    if uncertain && (commits.is_empty() || needs_window) {
        return result(f, Verdict::MissingEvidence, Reason::UnlinkedEffect);
    }
    if complete && (commits.is_empty() || needs_window) {
        f.evidence.insert(cite(p, &p.window_ref, Grade::Structural));
    }
    if !commits.is_empty() {
        return result(f, Verdict::Satisfied, Reason::Matched);
    }
    if complete && f.capability == Capability::Present {
        return result(f, Verdict::ProvenAbsence, Reason::CompleteWindow);
    }
    result(f, Verdict::MissingEvidence, Reason::UnlinkedEffect)
}
