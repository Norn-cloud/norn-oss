//! `norn-testkit`: shared property-test harness for Norn Deciders (dev-only).
//!
//! Provides [`DeciderMachine`], [`DeciderModel`], model-free [`laws`], [`compose::Product`],
//! reference [`cell_host`], and deterministic Hegel runners ([`run`], [`check`],
//! [`run_property`], [`check_property`], [`hegel_settings`], [`assert_hegel`]).

pub mod cell_host;
pub mod compose;
pub mod core_program;
mod coverage;
pub mod dpor;
mod draw;
pub mod finite {
    pub fn check_property<T>(domain: impl IntoIterator<Item = T>, law: impl FnMut(T)) {
        let mut cases = domain.into_iter().peekable();
        assert!(cases.peek().is_some(), "empty property domain");
        cases.for_each(law);
    }
    pub fn check_oracle<T, E>(
        domain: impl IntoIterator<Item = T>,
        law: impl FnMut(T) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut cases = domain.into_iter().peekable();
        assert!(cases.peek().is_some(), "empty oracle domain");
        cases.try_for_each(law)
    }
}
pub mod laws;
mod machine;
mod model;
pub mod pack_mbt;
mod runner;
pub mod strategy;

pub use coverage::{Coverage, KERNEL_OUTCOMES};
pub use machine::{DeciderMachine, ReferenceState, SystemUnderTest};
pub use model::{
    DeciderModel, DecisionShape, EventOf, InputOf, Outcome, Prediction, StateOf, Turn, TurnOf,
};
pub use runner::{
    DEFAULT_CASES, DEFAULT_SEED, Failure, Settings, TestProfile, assert_hegel, check,
    check_property, effective_cases, hegel_settings, run, run_property,
};

/// Property and stateful tests powered by Hegel.
pub use hegel;
/// Golden snapshot assertions for test suites.
pub use insta;
