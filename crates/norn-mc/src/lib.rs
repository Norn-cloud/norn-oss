#![forbid(unsafe_code)]
#![deny(clippy::disallowed_types)]

mod bitset;
mod compact;
mod compact_core;
pub mod conformance;
mod explore;
mod liveness;
mod memo;
mod model;
mod packed;
mod por;
pub mod radar;
mod state;
mod trace;

pub use conformance::{ConformanceReport, ConformanceVerdict, ObservedStep};
pub use explore::{
    LeadsToOutcome, LeadsToReport, McOutcome, McReport, McStats, PreparedModel, check,
};
pub use model::{
    ActionFrame, ActionModel, CORE_FUEL, ClaimFrame, FairnessMode, FieldDomain, FieldSpec,
    FieldValue, LawSpec, LifecycleModel, McConfig, McError, McModel, McProgram, ObjectTypeModel,
    TransitionModel, Update, Write,
};
pub use por::independent;
pub use radar::{NearMissAlert, OperationalSnapshot, RadarConfig, RadarReport, RejectedSnapshot};
pub use state::{ClaimStatus, Instance, McState};
pub use trace::{
    ClaimFault, CounterexampleTrace, Property, StepLabel, TraceStep, ViolationKind, replay,
};
