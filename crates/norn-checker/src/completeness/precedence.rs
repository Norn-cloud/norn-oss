//! Reviewed decisions and committed effects must descend from the same trigger.
//! Compare original positions, independent of delivery or assertion order.
use super::{
    Analysis, Applicability, Assertion, Assertions, Cardinality, Finding, Observation,
    Observations, Reason, Verdict, effect_kind, follows,
};
use norn_ir::completeness::DecisionGate;
use std::collections::BTreeMap;

fn compatible(before: &Assertion, after: &Assertion, gate: &DecisionGate) -> bool {
    before.analysis == Analysis::Decision
        && after.analysis == Analysis::TransactionEffect
        && before.trigger == after.trigger
        && before.deadline_commit == after.deadline_commit
        && after.keys.is_subset(&before.keys)
        && [before, after].iter().all(|a| {
            a.cardinality == Cardinality::ExactlyOne && a.applicability == Applicability::Applicable
        })
        && gate
            .required_keys
            .iter()
            .all(|(k, v)| before.keys.contains(k) && !v.trim().is_empty())
}

/// An exactly-one verdict has already established coverage and correlation.
/// Refuse conflicting positions for a replay of a single decision receipt.
fn position<'a>(
    events: &Observations<'a>,
    trigger: &str,
    a: &Assertion,
) -> Option<&'a Observation> {
    let kind = effect_kind(a.analysis)?;
    let mut matching =
        events.effects.get(trigger)?.iter().copied().filter(|e| {
            e.action == a.effect && e.kind == kind && e.commit_seq <= a.deadline_commit
        });
    let first = matching.next()?;
    matching
        .all(|e| {
            e.commit_seq == first.commit_seq
                && e.commit_ref == first.commit_ref
                && e.keys == first.keys
        })
        .then_some(first)
}

type CheckedGates<'a> =
    BTreeMap<(&'a String, &'a String), (&'a DecisionGate, &'a Assertion, &'a Assertion)>;

fn validate_gates<'a>(
    assertions: &Assertions<'a>,
    gates: &'a [DecisionGate],
) -> Result<CheckedGates<'a>, &'static str> {
    let mut checked = BTreeMap::new();
    for gate in gates {
        let id = (&gate.requirement_id, &gate.effect_assertion);
        let &before = assertions
            .get(&(&gate.requirement_id, &gate.decision_assertion))
            .ok_or("unknown decision assertion")?;
        let &after = assertions.get(&id).ok_or("unknown effect assertion")?;
        if !compatible(before, after, gate) || checked.insert(id, (gate, before, after)).is_some() {
            return Err("invalid decision gate");
        }
    }
    Ok(checked)
}

fn witnessed_effect(f: &Finding) -> bool {
    f.analysis == Analysis::TransactionEffect
        && f.trigger_ref.is_some()
        && (f.verdict == Verdict::Satisfied
            || (f.verdict == Verdict::MissingEvidence && f.reason == Reason::IncompleteWindow))
}

fn outcome(
    gate: &DecisionGate,
    decision: &Finding,
    effect_complete: bool,
    decision_pos: Option<&Observation>,
    effect_pos: Option<&Observation>,
) -> Option<(Verdict, Reason)> {
    let decision_seen = decision.verdict == Verdict::Satisfied
        || (decision.verdict == Verdict::MissingEvidence
            && decision.reason == Reason::IncompleteWindow);
    if decision_seen
        && decision_pos.is_some_and(|d| {
            !gate
                .required_keys
                .iter()
                .all(|(k, v)| d.keys.get(k) == Some(v))
        })
    {
        return Some((Verdict::Counterexample, Reason::KeyMismatch));
    }
    let pair = decision_pos.zip(effect_pos);
    if decision_seen && pair.is_some_and(|(d, e)| !follows(d, e)) {
        return Some((Verdict::Counterexample, Reason::UnlinkedEffect));
    }
    match decision.verdict {
        Verdict::ProvenAbsence => Some((Verdict::Counterexample, Reason::UnlinkedEffect)),
        Verdict::Counterexample => Some((Verdict::Counterexample, decision.reason)),
        Verdict::Satisfied if effect_complete && pair.is_some() => {
            Some((Verdict::Satisfied, Reason::Matched))
        }
        Verdict::Satisfied
        | Verdict::MissingEvidence
        | Verdict::NotTriggered
        | Verdict::Excluded => {
            effect_complete.then_some((Verdict::MissingEvidence, Reason::UnlinkedEffect))
        }
    }
}

pub(super) fn apply(
    assertions: &Assertions<'_>,
    gates: &[DecisionGate],
    events: &Observations<'_>,
    findings: &mut [Finding],
) -> Result<(), &'static str> {
    if gates.is_empty() {
        return Ok(());
    }
    let checked = validate_gates(assertions, gates)?;
    let mut decisions = BTreeMap::new();
    let mut effects = Vec::new();
    for f in findings {
        if f.analysis == Analysis::Decision {
            let decision = &*f;
            if let Some(trigger) = &decision.trigger_ref {
                decisions.insert(
                    (&decision.requirement_id, &decision.assertion_id, trigger),
                    decision,
                );
            }
        } else if witnessed_effect(f) {
            effects.push(f);
        }
    }
    for f in effects {
        let Some((gate, before, after)) = checked.get(&(&f.requirement_id, &f.assertion_id)) else {
            continue;
        };
        let trigger = f.trigger_ref.as_ref().ok_or("missing effect trigger")?;
        let decision = decisions
            .get(&(&gate.requirement_id, &gate.decision_assertion, trigger))
            .ok_or("missing decision finding")?;
        let effect_complete = f.verdict == Verdict::Satisfied;
        let decision_pos = position(events, trigger, before);
        let effect_pos = position(events, trigger, after);
        let Some((verdict, reason)) =
            outcome(gate, decision, effect_complete, decision_pos, effect_pos)
        else {
            continue;
        };
        f.evidence.extend(decision.evidence.iter().cloned());
        f.verdict = verdict;
        f.reason = reason;
        if verdict != Verdict::Satisfied {
            f.remediation = format!(
                "Require {} before {} for the same trigger. {}",
                before.assertion_id, after.assertion_id, before.remediation
            );
        }
    }
    Ok(())
}
