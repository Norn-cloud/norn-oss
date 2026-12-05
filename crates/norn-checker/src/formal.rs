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

pub mod minimization;
pub mod octagon;
pub mod stuttering;
pub mod termination;

#[cfg(test)]
mod tests;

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
