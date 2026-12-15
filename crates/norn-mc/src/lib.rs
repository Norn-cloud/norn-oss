//! `norn-mc`: a bounded explicit-state temporal and workflow model checker
//! over Norn's own action contracts, with no translation to another
//! modelling language.
//!
//! A [`McModel`] holds object types with their
//! [`norn_ir::ConsumptionMode`], lifecycles derived from
//! [`norn_ir::Lifecycle`] (with cell-clock timers as ticks), bounded fields,
//! ground actions and global laws. Guards, computed writes and invariants
//! are [`norn_ir::v2::core::CoreProgram`]s admitted and evaluated by
//! `norn-core`. Each action's [`ActionFrame`] is derived: the paths its guard
//! and writes read, the paths it writes, and its claim frame.
//!
//! [`check`] explores the state space breadth first from the initial state
//! within [`McConfig`] and reports, in this order:
//!
//! - bad states and steps: a law violated by a reachable state, a claim-discipline fault
//!   (double consume, consume of a pinned claim, resurrection, use after
//!   consume), a write outside its field domain, or a program trap, on any
//!   enabled step of any explored state;
//! - deadlock: a reachable state with no enabled step that is not settled
//!   (some unconsumed lifecycle object outside a terminal state), and a
//!   stuck state that strands a live linear claim;
//! - liveness: a fair lasso (under [`FairnessMode`]) on which a live linear
//!   claim is never consumed.
//!
//! Every violation is a shortest [`CounterexampleTrace`] that [`replay`]
//! re-fires step by step. Without a violation the verdict is
//! [`McOutcome::VerifiedBounded`] only when the reachable graph closed within
//! `max_depth`; otherwise [`McOutcome::BoundedExhausted`], and passing
//! `max_states` is [`McOutcome::BudgetExceeded`]. Neither is a proof beyond
//! the explored bound.
//!
//! A `store_gated` [`ActionModel`] answers claims that do not line up the
//! way the v2 claim store does, and its refusals disable it while they hold;
//! [`LawSpec::WhilePresent`] binds a v2 object invariant to one object. This
//! is the shape `norn-checker` lowers v2 domains into.
//!
//! Timers are per-object untimed clocks: each object's clock advances by its
//! own tick step, an over-approximation of shared real time.
//!
//! Partial-order reduction (see `por`) uses ground frame independence and is
//! applied to safety, deadlock and unfair liveness; fairness verdicts always
//! explore the full graph.

#![forbid(unsafe_code)]
#![deny(clippy::disallowed_types)]

mod bitset;
mod compact;
mod explore;
mod liveness;
mod model;
mod por;
mod state;
mod trace;

pub use explore::{McOutcome, McReport, McStats, PreparedModel, check};
pub use model::{
    ActionFrame, ActionModel, CORE_FUEL, ClaimFrame, FairnessMode, FieldDomain, FieldSpec,
    FieldValue, LawSpec, LifecycleModel, McConfig, McError, McModel, McProgram, ObjectTypeModel,
    TransitionModel, Update, Write,
};
pub use por::independent;
pub use state::{ClaimStatus, Instance, McState};
pub use trace::{
    ClaimFault, CounterexampleTrace, Property, StepLabel, TraceStep, ViolationKind, replay,
};
