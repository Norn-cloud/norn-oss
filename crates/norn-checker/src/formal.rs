//! Ring-0 formal-methods structural guarantees (`norn-checker`).
//!
//! Self-contained, deterministic, WASM-compatible (`wasm32-unknown-unknown`)
//! verification engines with zero external SMT solver dependencies:
//! - [`crate::formal::octagon`]: Exact integer Octagon Abstract Domain (`±x ± y ≤ c`)
//! - [`crate::formal::minimization`]: Myhill-Nerode / Hopcroft state minimization
//! - [`crate::formal::stuttering`]: Stuttering simulation verification for live upgrades
//! - [`crate::formal::termination`]: Size-change termination and fair Büchi liveness
//! - [`crate::formal::law_lock`]: Semantic law-weakening lock over octagons and `LawIR`
//! - [`crate::formal::agreement`]: Symbolic-vs-runtime agreement verification

use std::collections::{BTreeSet, VecDeque};

pub(crate) mod admission;
pub mod agreement;
pub mod law_lock;
mod lifecycle_ranges;
pub mod minimization;
pub mod octagon;
pub mod stuttering;
pub mod termination;
mod upgrade;

pub use agreement::{
    AgreementReport, AgreementVerdict, MisreadDetail, MisreadDirection, SymbolicWitness,
    extract_integer_model, verify_octagon_witness, verify_symbolic_agreement,
};
pub use law_lock::{
    LawLockApproval, LawLockReport, LawLockVerdict, LawSetEntryStatus, LawSetLockEntry,
    LawSetLockReport, LockEvidence, MAX_DNF_BRANCHES, check_law_set_lock,
    check_law_set_lock_with_approvals, check_law_weakening,
};
pub use minimization::{
    DeterministicLts, MinimalMachine, MinimizationReport, QuotientTransition, RedundantStateGroup,
    StateLiveness, StateMutability, StateObservation, TransitionModeKey, TransitionSignature,
    TransitionTriggerKey, minimize_lifecycle, minimize_lts,
};
pub use octagon::{
    AllenRelation, Bound, GuardEntailment, GuardLoweringResult, GuardSatResult, MAX_OCTAGON_VARS,
    OctagonConstraint, OctagonDomain, OctagonError, VarId, add_allen_relation,
    check_guard_entailment, check_guard_satisfiable, check_guards_overlap, lower_guard_conjunction,
};
pub use stuttering::{
    BrokenTransition, StrandedReason, StrandedState, TraceStep, UpgradeLts, UpgradeTransition,
    UpgradeVerdict, check_lifecycle_upgrade, check_stuttering_simulation,
};
pub use termination::{
    FairLivelockLasso, LassoStep, LivenessEdge, LivenessGraph, LivenessVerdict,
    MAX_SIZE_CHANGE_CLOSURE, SizeChange, SizeChangeGraph, TerminationVerdict, check_fair_liveness,
    check_size_change_termination,
};
pub use upgrade::check_upgrade;

/// Bounded relational verification primitives shared with document admission.
pub use norn_datalog as datalog;

fn finding(
    code: &str,
    severity: crate::DiagnosticSeverity,
    id: &str,
    pointer: &str,
    message: String,
) -> crate::Diagnostic {
    crate::Diagnostic {
        code: crate::DiagnosticCode::new(code),
        severity,
        artifact_id: Some(id.into()),
        span: Some(crate::Span::pointer(pointer)),
        message,
        witness: None,
        remediation: crate::RemediationHint::Suggested(crate::DiagnosticRemediation::FixDefinition),
    }
}

pub(super) fn lifecycle_states(
    lifecycle: &norn_ir::Lifecycle,
    extra: &[&[String]],
) -> BTreeSet<String> {
    let mut states = BTreeSet::new();
    for slice in extra {
        states.extend(slice.iter().cloned());
    }
    states.extend(lifecycle.initial.iter().cloned());
    states.extend(lifecycle.terminal.iter().cloned());
    states.extend(lifecycle.endings.iter().map(|e| e.state.clone()));
    for tr in &lifecycle.transitions {
        states.extend(tr.from.iter().cloned());
        states.insert(tr.to.clone());
    }
    states
}

pub(super) fn has_in<T, Q>(set: &BTreeSet<T>, key: &Q) -> bool
where
    T: Ord + std::borrow::Borrow<Q>,
    Q: ?Sized + Ord,
{
    set.contains(key)
}

pub(super) fn bfs_reachable<'a>(
    universe: &'a BTreeSet<String>,
    seeds: impl IntoIterator<Item = &'a str>,
    mut neighbors: impl FnMut(&str) -> Vec<&'a str>,
) -> BTreeSet<String> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    for seed in seeds {
        if has_in(universe, seed) && visited.insert(seed.to_owned()) {
            queue.push_back(seed);
        }
    }
    while let Some(cur) = queue.pop_front() {
        for nxt in neighbors(cur) {
            if has_in(universe, nxt) && visited.insert(nxt.to_owned()) {
                queue.push_back(nxt);
            }
        }
    }
    visited
}
