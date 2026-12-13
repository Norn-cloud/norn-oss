//! Synchronous, metered JDM rule evaluation behind the Norn-owned
//! `decide(slice, event) -> { facts, commands, timers }` API.
//!
//! A Norn-owned graph engine runs admitted `RuleIR` v2 graphs whose executable
//! slots carry typed [`CoreProgram`](norn_ir::v2::core::CoreProgram)s executed
//! by `norn_core`: no JavaScript, HTTP, JSON Schema, text expression fallback,
//! or OS randomness, strict errors, ordered maps, and one shared fuel meter.
//! Callers consume only [`AdmittedDecision`], [`ValidatedSlice`],
//! [`TypedEvent`], [`EvaluationBudget`](crate::EvaluationBudget),
//! [`Evaluated`] (the canonical `norn_ir::DecisionOutput` plus the units used),
//! [`AssignmentFuel`], [`FuelBound`], and [`DecisionError`].
//!
//! - [`AdmittedDecision::admit`] loads a `RuleIR` v2 `decide` graph and its
//!   exact sub-decision closure, admitting every typed Core program and
//!   strict field path (fail closed).
//! - [`AdmittedDecision::validate_slice`] / [`AdmittedDecision::type_event`]
//!   check the inputs against the decide input schema.
//! - [`evaluate`] runs the graph once, synchronously, under a shared fuel
//!   budget, and validates the output against the declared output schema
//!   (fact-change, command, and timer item records, including the string
//!   enums that declare write sets and lifecycle transitions).
//!
//! Values are exact: numbers are decimals and never pass through `f64` or
//! serde ([`value_from_canonical`] and [`value_to_canonical`] bridge the
//! canonical JSON wire; [`value_from_runtime`] and [`value_to_runtime`]
//! bridge the exact runtime values). The canonical `norn_ir::DecisionOutput`
//! carries exact runtime values: an output decimal is never narrowed or
//! rounded. Numeric output defaults are taken from the rule's source text
//! ([`AdmittedDecision::admit_with_defaults`]). Evaluation reads no clock for
//! its result, does no IO, and builds for `wasm32-unknown-unknown`.
//!
//! The kernel commits validated decision outputs (`norn_kernel::commit_decision`),
//! while `norn-checker` owns admission-time type checking, the profile corpus,
//! and static table checks.

mod admit;
mod aggregate;
mod compile;
mod contract;
mod convert;
mod core_eval;
mod engine;
mod error;
mod evaluate;
mod fold;
mod principal;
mod schema;
mod step;

pub use admit::{
    AdmittedDecision, AssignmentFuel, DecisionBinding, ENGINE_TAG, FuelBound,
    MAX_SUB_DECISION_CLOSURE, MAX_SUB_DECISION_DEPTH,
};
pub use aggregate::{AggregateError, fold_aggregate};
pub use convert::{value_from_canonical, value_from_runtime, value_to_canonical, value_to_runtime};
pub use error::{AdmissionError, DecisionError, StrictSite};
pub use evaluate::{
    Evaluated, MatchedRow, TypedEvent, ValidatedSlice, evaluate, evaluate_explained,
    evaluate_explained_in, evaluate_explained_with_fact_check,
    evaluate_explained_with_fact_check_in, evaluate_in, lower_fact_record,
};
