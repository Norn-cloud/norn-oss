//! Counterexamples for the synthetic benchmark. Only the supplied population
//! is covered. No live ledger completeness or signature validation is implied.

use super::{
    Compilers, Domain, IntelligenceError, Receipt, anomaly, blast_radius, compliance, ensure,
    mismatch, ocel, optimize_compiler, variance,
};
use compliance::Finding::{DeadlineBreach, SegregationOfDuties, UnapprovedAction};

/// Strict excess excludes equality (60 + 50 = 110). Both resources are
/// mandatory, so the worst tenth of the two equiprobable losses costs 5.
pub(super) fn check(domain: &Domain, report: &Receipt<Compilers>) -> Result<(), IntelligenceError> {
    let name = domain.name.as_str();
    let snapshot = &domain.snapshot;
    check_reopen(domain)?;
    let e = &report.evidence;
    ensure(
        [
            &report.snapshot,
            &e.process.snapshot,
            &e.blast_radius.snapshot,
            &e.anomaly.snapshot,
            &e.compliance.snapshot,
            &e.variance.snapshot,
            &e.optimization.snapshot,
            &e.causal.snapshot,
        ]
        .into_iter()
        .all(|source| source == snapshot),
        name,
        "snapshot lineage",
    )?;
    let mut earlier = snapshot.clone();
    earlier.sequence = 2;
    let (start, end) = domain.process_window_ms;
    ensure(
        ocel::project(&earlier, &domain.transitions, start, end).is_err(),
        name,
        "future transition",
    )?;
    let mut replay = domain.transitions.clone();
    replay.extend_from_slice(&domain.transitions);
    ensure(
        ocel::project(snapshot, &replay, start, end).is_err(),
        name,
        "duplicate transition",
    )?;
    let bounded = blast_radius::project(snapshot, &domain.nodes, &domain.links, &domain.origin, 1)?;
    ensure(
        matches!(bounded.evidence.downstream.as_slice(), [step] if step.object.object_id == "first" && step.hops == 1),
        name,
        "one-hop boundary",
    )?;
    let mut policy = domain.anomaly_policy.clone();
    policy.threshold_minor = 110;
    let screen = anomaly::project(
        snapshot,
        &policy,
        domain
            .valued_events
            .get(..2)
            .ok_or_else(|| mismatch(name, "pair"))?,
    )?;
    ensure(
        screen.evidence.structuring.is_empty(),
        name,
        "threshold equality",
    )?;
    let mut mixed = domain.slices.clone();
    "other".clone_into(
        &mut mixed
            .first_mut()
            .ok_or_else(|| mismatch(name, "slices"))?
            .scope
            .currency,
    );
    ensure(
        variance::project(snapshot, &mixed).is_err(),
        name,
        "currency boundary",
    )?;
    check_compliance(domain, &e.compliance.evidence)?;
    check_allocation(domain)
}

fn check_allocation(domain: &Domain) -> Result<(), IntelligenceError> {
    use optimize_compiler::{Diagnostic, LawRule};
    let name = domain.name.as_str();
    let snapshot = &domain.snapshot;
    for rule in [
        LawRule::MinimumCoverage {
            commitment_id: "cover".to_owned(),
            agents: 3,
        },
        LawRule::Unsupported {
            predicate: "nonlinear constraint".to_owned(),
        },
    ] {
        let unsupported = matches!(rule, LawRule::Unsupported { .. });
        let mut alloc = domain.allocation.clone();
        alloc
            .laws
            .first_mut()
            .ok_or_else(|| mismatch(name, "law"))?
            .rule = rule;
        let result = optimize_compiler::project(snapshot, &alloc)?.evidence;
        ensure(
            result.selected_assignments.is_empty()
                && matches!(
                    (unsupported, result.diagnostics.as_slice()),
                    (true, [Diagnostic::UnsupportedHardLaw { .. }])
                        | (
                            false,
                            [Diagnostic::SolveRefused {
                                status: "infeasible"
                            }]
                        )
                ),
            name,
            "allocation refusal",
        )?;
    }
    let mut alloc = domain.allocation.clone();
    if let Some(risk) = &mut alloc.tail_risk {
        risk.max_tail_loss = 4.0;
        let result = optimize_compiler::project(snapshot, &alloc)?;
        ensure(
            matches!(
                result.evidence.diagnostics.as_slice(),
                [Diagnostic::SolveRefused {
                    status: "infeasible"
                }]
            ),
            name,
            "tail limit",
        )?;
    }
    Ok(())
}

fn check_compliance(domain: &Domain, audit: &compliance::Audit) -> Result<(), IntelligenceError> {
    let name = domain.name.as_str();
    let [approval, execution] = domain.compliance_events.as_slice() else {
        return Err(mismatch(name, "compliance"));
    };
    ensure(
        (audit.checked_events, audit.checked_deadlines) == (2, 1) && audit.findings.is_empty(),
        name,
        "compliance",
    )?;
    let run = |policy, events: &[compliance::Event]| {
        compliance::project(
            &domain.snapshot,
            policy,
            events,
            &domain.deadlines,
            domain.compliance_cutoff_ms,
        )
    };
    let missing = run(&domain.compliance_policy, std::slice::from_ref(execution))?;
    ensure(
        matches!(
            missing.evidence.findings.as_slice(),
            [
                UnapprovedAction { .. },
                DeadlineBreach {
                    completion_event_id: None,
                    ..
                }
            ]
        ),
        name,
        "compliance",
    )?;
    let mut prior = approval.clone();
    prior.actor.clone_from(&execution.actor);
    let same_actor = run(
        &domain.compliance_policy,
        &[prior.clone(), execution.clone()],
    )?;
    let mut policy = domain.compliance_policy.clone();
    policy.privileged_actions.clear();
    prior.kind = compliance::EventKind::Action {
        approval_event_id: None,
        commitment_id: None,
    };
    let conflict = run(&policy, &[prior.clone(), execution.clone()])?;
    prior.sequence = 0;
    "prepare".clone_into(&mut prior.id);
    prior.action.clone_from(&prior.id);
    prior.actor.clone_from(&approval.actor);
    let mut policy = domain.compliance_policy.clone();
    policy
        .segregation_of_duties
        .insert(("prepare".to_owned(), "approve".to_owned()));
    let tainted = run(&policy, &[prior, approval.clone(), execution.clone()])?;
    for a in [same_actor, tainted] {
        ensure(
            matches!(
                a.evidence.findings.as_slice(),
                [
                    SegregationOfDuties { .. },
                    UnapprovedAction { .. },
                    DeadlineBreach {
                        completion_event_id: None,
                        ..
                    }
                ]
            ),
            name,
            "compliance",
        )?;
    }
    ensure(
        matches!(
            conflict.evidence.findings.as_slice(),
            [
                SegregationOfDuties { .. },
                DeadlineBreach {
                    completion_event_id: None,
                    ..
                }
            ]
        ),
        name,
        "compliance",
    )
}

/// Reopening a terminal object must cite the later call even at a timestamp tie.
fn check_reopen(domain: &Domain) -> Result<(), IntelligenceError> {
    use crate::intelligence::ocel_trace as trace;
    use std::collections::BTreeSet;
    let name = domain.name.as_str();
    let first = domain
        .transitions
        .first()
        .ok_or_else(|| mismatch(name, "terminal reopening"))?;
    let lifecycle = norn_ir::RuntimeValue::from_json_text(
        r#"{"property":"status","initial":["new"],"terminal":["done"],"transitions":[{"id":"start","from":["new"],"to":"active"},{"id":"finish","from":["active"],"to":"done"}]}"#,
    )
    .map_err(|e| mismatch(name, &e.to_string()))?;
    let mut model = trace::ConformanceModel::default();
    model.lifecycles.insert(
        first.object.object_type.clone(),
        norn_ir::runtime::decode(&lifecycle).map_err(super::invalid)?,
    );
    let calls: Vec<_> = domain
        .transitions
        .iter()
        .map(|t| trace::CellActionTrace {
            action_id: t.activity.clone(),
            call_id: t.event_id.clone(),
            committed_at_ms: t.timestamp_ms,
            actor_id: t.actor.clone(),
            outcome: trace::TraceOutcome::Committed,
            pinned_objects: t.linked_objects.clone(),
            latency_us: 0,
            consumed_objects: BTreeSet::new(),
            produced_objects: BTreeSet::new(),
            read_paths: BTreeSet::new(),
            markings: BTreeSet::new(),
            transitions: vec![trace::ObjectTransition {
                object: t.object.clone(),
                from_state: Some(t.from_state.clone()),
                to_state: t.to_state.clone(),
            }],
        })
        .collect();
    let report = trace::discover(&domain.snapshot, &calls, &model, &BTreeSet::new())?
        .evidence
        .conformance;
    ensure(
        report.checked_transitions == 3
            && matches!(report.violations.as_slice(), [v] if v.witness_call_ids == ["a-reopen"]),
        name,
        "terminal reopening",
    )
}
