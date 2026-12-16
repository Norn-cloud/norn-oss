#![doc = " `norn-mc`: a bounded explicit-state temporal and workflow model checker"]
#![doc = " over Norn's own action contracts, with no translation to another"]
#![doc = " modelling language."]
#![doc = ""]
#![doc = " A [`McModel`] holds object types with their"]
#![doc = " [`norn_ir::ConsumptionMode`], lifecycles derived from"]
#![doc = " [`norn_ir::Lifecycle`] (with cell-clock timers as ticks), bounded fields,"]
#![doc = " ground actions and global laws. Guards, computed writes and invariants"]
#![doc = " are [`norn_ir::v2::core::CoreProgram`]s admitted and evaluated by"]
#![doc = " `norn-core`. Each action's [`ActionFrame`] is derived: the paths its guard"]
#![doc = " and writes read, the paths it writes, and its claim frame."]
#![doc = ""]
#![doc = " [`check`] explores the state space breadth first from the initial state"]
#![doc = " within [`McConfig`] and reports, in this order:"]
#![doc = ""]
#![doc = " - bad states and steps: a law violated by a reachable state, a claim-discipline fault"]
#![doc = "   (double consume, consume of a pinned claim, resurrection, use after"]
#![doc = "   consume), a write outside its field domain, or a program trap, on any"]
#![doc = "   enabled step of any explored state;"]
#![doc = " - deadlock: a reachable state with no enabled step that is not settled"]
#![doc = "   (some unconsumed lifecycle object outside a terminal state), and a"]
#![doc = "   stuck state that strands a live linear claim;"]
#![doc = " - liveness: a fair lasso (under [`FairnessMode`]) on which a live linear"]
#![doc = "   claim is never consumed."]
#![doc = ""]
#![doc = " Every violation is a shortest [`CounterexampleTrace`] that [`replay`]"]
#![doc = " re-fires step by step. Without a violation the verdict is"]
#![doc = " [`McOutcome::VerifiedBounded`] only when the reachable graph closed within"]
#![doc = " `max_depth`; otherwise [`McOutcome::BoundedExhausted`], and passing"]
#![doc = " `max_states` is [`McOutcome::BudgetExceeded`]. Neither is a proof beyond"]
#![doc = " the explored bound."]
#![doc = ""]
#![doc = " A `store_gated` [`ActionModel`] answers claims that do not line up the"]
#![doc = " way the v2 claim store does, and its refusals disable it while they hold;"]
#![doc = " [`LawSpec::WhilePresent`] binds a v2 object invariant to one object. This"]
#![doc = " is the shape `norn-checker` lowers v2 domains into."]
#![doc = ""]
#![doc = " Timers are per-object untimed clocks: each object's clock advances by its"]
#![doc = " own tick step, an over-approximation of shared real time."]
#![doc = ""]
#![doc = " Partial-order reduction (see `por`) uses ground frame independence and is"]
#![doc = " applied to safety, deadlock and unfair liveness; fairness verdicts always"]
#![doc = " explore the full graph."]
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
