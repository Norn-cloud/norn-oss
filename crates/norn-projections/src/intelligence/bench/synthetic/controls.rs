//! Counterexamples for the synthetic benchmark. Only the supplied population
//! is covered. No live ledger completeness or signature validation is implied.

use super::{
    Compilers, Domain, IntelligenceError, Receipt, anomaly, blast_radius, compliance, mismatch,
    ocel, optimize_compiler, variance,
};
use compliance::Finding::{DeadlineBreach, SegregationOfDuties, UnapprovedAction};

/// Strict excess excludes equality (60 + 50 = 110). Both resources are
/// mandatory, so the worst tenth of the two equiprobable losses costs 5.
pub(super) fn check(domain: &Domain, report: &Receipt<Compilers>) -> Result<(), IntelligenceError> {
    let fail = |engine| mismatch(&domain.name, engine);
    let snapshot = &domain.snapshot;
    let e = &report.evidence;
    if [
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
    .any(|source| source != snapshot)
    {
        return Err(fail("snapshot lineage"));
    }
    let mut earlier = snapshot.clone();
    earlier.sequence = 2;
    let (start, end) = domain.process_window_ms;
    if ocel::project(&earlier, &domain.transitions, start, end).is_ok() {
        return Err(fail("future transition"));
    }
    let mut replay = domain.transitions.clone();
    replay.extend_from_slice(&domain.transitions);
    if ocel::project(snapshot, &replay, start, end).is_ok() {
        return Err(fail("duplicate transition"));
    }
    let bounded = blast_radius::project(snapshot, &domain.nodes, &domain.links, &domain.origin, 1)?;
    if !matches!(bounded.evidence.downstream.as_slice(), [step] if step.object.object_id == "first" && step.hops == 1)
    {
        return Err(fail("one-hop boundary"));
    }
    let mut policy = domain.anomaly_policy.clone();
    policy.threshold_minor = 110;
    let screen = anomaly::project(
        snapshot,
        &policy,
        domain.valued_events.get(..2).ok_or_else(|| fail("pair"))?,
    )?;
    if !screen.evidence.structuring.is_empty() {
        return Err(fail("threshold equality"));
    }
    let mut mixed = domain.slices.clone();
    let left = mixed.first_mut().ok_or_else(|| fail("slices"))?;
    "other".clone_into(&mut left.scope.currency);
    if variance::project(snapshot, &mixed).is_ok() {
        return Err(fail("currency boundary"));
    }
    check_compliance(domain, &e.compliance.evidence)?;
    check_allocation(domain)
}

fn check_allocation(domain: &Domain) -> Result<(), IntelligenceError> {
    use optimize_compiler::{Diagnostic, LawRule};
    let fail = |engine| mismatch(&domain.name, engine);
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
        let mut allocation = domain.allocation.clone();
        allocation.laws.first_mut().ok_or_else(|| fail("law"))?.rule = rule;
        let result = optimize_compiler::project(snapshot, &allocation)?.evidence;
        if !result.selected_assignments.is_empty()
            || !matches!(
                (unsupported, result.diagnostics.as_slice()),
                (true, [Diagnostic::UnsupportedHardLaw { .. }])
                    | (
                        false,
                        [Diagnostic::SolveRefused {
                            status: "infeasible"
                        }]
                    )
            )
        {
            return Err(fail("allocation refusal"));
        }
    }
    let mut allocation = domain.allocation.clone();
    if let Some(risk) = &mut allocation.tail_risk {
        risk.max_tail_loss = 4.0;
        let result = optimize_compiler::project(snapshot, &allocation)?;
        if !matches!(
            result.evidence.diagnostics.as_slice(),
            [optimize_compiler::Diagnostic::SolveRefused {
                status: "infeasible"
            }]
        ) {
            return Err(fail("tail limit"));
        }
    }
    Ok(())
}

fn check_compliance(domain: &Domain, audit: &compliance::Audit) -> Result<(), IntelligenceError> {
    let fail = || mismatch(&domain.name, "compliance");
    let [approval, execution] = domain.compliance_events.as_slice() else {
        return Err(fail());
    };
    if (audit.checked_events, audit.checked_deadlines) != (2, 1) || !audit.findings.is_empty() {
        return Err(fail());
    }
    let project = |policy, events: &[compliance::Event]| {
        compliance::project(
            &domain.snapshot,
            policy,
            events,
            &domain.deadlines,
            domain.compliance_cutoff_ms,
        )
    };
    let missing = project(&domain.compliance_policy, std::slice::from_ref(execution))?;
    if !matches!(
        missing.evidence.findings.as_slice(),
        [
            UnapprovedAction { .. },
            DeadlineBreach {
                completion_event_id: None,
                ..
            }
        ]
    ) {
        return Err(fail());
    }
    let mut prior = approval.clone();
    prior.actor.clone_from(&execution.actor);
    let same_actor = project(
        &domain.compliance_policy,
        &[prior.clone(), execution.clone()],
    )?;
    let mut policy = domain.compliance_policy.clone();
    policy.privileged_actions.clear();
    prior.kind = compliance::EventKind::Action {
        approval_event_id: None,
        commitment_id: None,
    };
    let conflict = project(&policy, &[prior.clone(), execution.clone()])?;
    prior.sequence = 0;
    "prepare".clone_into(&mut prior.id);
    prior.action.clone_from(&prior.id);
    prior.actor.clone_from(&approval.actor);
    let mut policy = domain.compliance_policy.clone();
    policy
        .segregation_of_duties
        .insert(("prepare".to_owned(), "approve".to_owned()));
    let tainted = project(&policy, &[prior, approval.clone(), execution.clone()])?;
    for audit in [same_actor, tainted] {
        if !matches!(
            audit.evidence.findings.as_slice(),
            [
                SegregationOfDuties { .. },
                UnapprovedAction { .. },
                DeadlineBreach {
                    completion_event_id: None,
                    ..
                }
            ]
        ) {
            return Err(fail());
        }
    }
    if !matches!(
        conflict.evidence.findings.as_slice(),
        [
            SegregationOfDuties { .. },
            DeadlineBreach {
                completion_event_id: None,
                ..
            }
        ]
    ) {
        return Err(fail());
    }
    Ok(())
}
