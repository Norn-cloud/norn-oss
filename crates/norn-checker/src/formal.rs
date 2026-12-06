//! Ring-0 formal-methods structural guarantees (`norn-checker`).
//!
//! Self-contained, deterministic, WASM-compatible (`wasm32-unknown-unknown`)
//! verification engines with zero external SMT solver dependencies:
//!
//! - [`crate::formal::octagon`]: Exact integer Octagon Abstract Domain
//!   (`±x ± y ≤ c`) backed by a canonical `2n × 2n` Difference-Bound Matrix
//!   with Floyd-Warshall + integer tightening closure, lattice join/meet,
//!   widening, and guard lowering.
//! - [`crate::formal::minimization`]: Myhill-Nerode / Hopcroft
//!   partition-refinement state minimization for declared
//!   [`norn_ir::Lifecycle`]s and generic deterministic LTSs.
//! - [`crate::formal::stuttering`]: Stuttering simulation verification for safe
//!   live lifecycle/flow upgrades (`HotUpgradeable` vs `MigrationRequired` with
//!   counterexample traces).
//! - [`crate::formal::termination`]: Lee-Jones-Ben-Amram size-change
//!   termination and strong-fairness Büchi liveness via iterated Tarjan SCC
//!   decomposition with concrete fair lasso counterexamples.
//! - [`crate::formal::law_lock`]: Semantic law-weakening lock (`Kept`, `Weaker`
//!   with concrete counterexample, or fail-closed `Unknown`) over Ring-0
//!   octagons and [`norn_ir::LawIR`] sets.
//! - [`crate::formal::agreement`]: Concrete symbolic-vs-runtime agreement
//!   verification (`Agreed`, `Violated`, `Unconfirmed`, `Misread`) replayed
//!   against the real [`norn_expr::Expression`] runtime evaluator.

pub(crate) mod admission;
pub mod agreement;
pub mod law_lock;
mod lifecycle_ranges;
pub mod minimization;
pub mod octagon;
pub mod stuttering;
pub mod termination;

#[cfg(test)]
mod tests;

pub use agreement::{
    AgreementReport, AgreementVerdict, MisreadDetail, SymbolicWitness, extract_integer_model,
    verify_octagon_witness, verify_symbolic_agreement,
};
pub use law_lock::{
    LawLockApproval, LawLockReport, LawLockVerdict, LawSetEntryStatus, LawSetLockEntry,
    LawSetLockReport, LockEvidence, MAX_DNF_BRANCHES, check_law_set_lock,
    check_law_set_lock_with_approvals, check_law_weakening,
};

pub use minimization::{
    DeterministicLts, MinimalMachine, MinimizationReport, QuotientTransition, RedundantStateGroup,
    StateObservation, TransitionModeKey, TransitionSignature, TransitionTriggerKey,
    minimize_lifecycle, minimize_lts,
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

mod upgrade;
pub use upgrade::check_upgrade;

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
        remediation: Some(crate::DiagnosticRemediation::FixDefinition),
    }
}

/// Propagate finite labels through a document's directed edges under the admission work profile.
/// # Errors
/// Returns the evaluator refusal if the result cannot be established within that profile.
pub fn propagate_labels<'a>(
    seeds: impl IntoIterator<Item = (&'a str, &'a str)>,
    edges: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<std::collections::BTreeMap<String, std::collections::BTreeSet<String>>, String> {
    norn_datalog::dataflow::propagate(seeds, edges, norn_datalog::ExecBudget::default())
        .map_err(|error| format!("{:?}", error.code))
}
