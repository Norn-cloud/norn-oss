//! Structural invariant checks for single-report client parity.
//! Only the full probe can establish the underlying facts and coverage.

use norn_ir::completeness::{
    Analysis, BindingStatus, Capability, Finding, Grade, Pins, Reason, Report, Verdict,
};
use std::collections::{BTreeMap, BTreeSet};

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

pub(super) fn projection_pins(p: &Pins) -> [&str; 6] {
    [
        &p.profile_revision,
        &p.definition_revision,
        &p.binding_revision,
        &p.run_ref,
        &p.scope_ref,
        &p.window_ref,
    ]
}

pub(super) fn same_report_pins(report: &Report, pins: &Pins) -> bool {
    report.origin == pins.origin && report_pins(report) == projection_pins(pins)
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
pub(super) fn valid_reference(report: &Report) -> bool {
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
    let has_ids = !f.implementation_ids.is_empty();
    let has_missing = !f.missing_bindings.is_empty();
    matches!(
        (f.binding_status, has_ids, has_missing),
        (BindingStatus::Unresolved, false, true)
            | (BindingStatus::Partial, true, true)
            | (BindingStatus::Complete, true, false)
    ) && (f.capability != Capability::Present || f.binding_status == BindingStatus::Complete)
        && (f.capability != Capability::Absent
            || (f.verdict == Verdict::ProvenAbsence && f.reason == Reason::UnsupportedTransition))
}

fn missing_evidence_reason(f: &Finding) -> bool {
    let complete = f.binding_status == BindingStatus::Complete;
    let triggered = f.trigger_ref.is_some();
    match f.reason {
        Reason::UnknownApplicability => !triggered,
        Reason::UnresolvedBinding => !triggered && !complete,
        Reason::UnknownCapability => {
            complete
                && if triggered {
                    f.analysis == Analysis::CapabilityGap
                } else {
                    f.capability == Capability::Unknown
                }
        }
        Reason::IncompleteWindow => {
            complete
                && if triggered {
                    f.analysis != Analysis::CapabilityGap
                } else {
                    f.capability == Capability::Present
                }
        }
        Reason::UnlinkedEffect => triggered,
        Reason::Matched
        | Reason::NoTrigger
        | Reason::KeyMismatch
        | Reason::DuplicateCommit
        | Reason::OutstandingPastDeadline
        | Reason::CompleteWindow
        | Reason::UnsupportedTransition
        | Reason::OutOfScope => false,
    }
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
