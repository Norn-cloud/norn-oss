//! The reference-model contract a test implements for one Decider.

use std::fmt;

use hegel::TestCase;
use norn_kernel::{Decider, Decision, EnvelopeKind, EnvelopeLimits, Observations};

use crate::strategy;

pub type InputOf<M> = <<M as DeciderModel>::Decider as Decider>::Input;
pub type EventOf<M> = <<M as DeciderModel>::Decider as Decider>::Event;
pub type StateOf<M> = <<M as DeciderModel>::Decider as Decider>::State;
pub type TurnOf<M> = Turn<InputOf<M>>;

/// One generated turn: the input plus host observations and envelope caps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn<I> {
    pub input: I,
    pub observations: Observations,
    pub limits: EnvelopeLimits,
}

/// Counts that characterize a decision without its payloads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DecisionShape {
    pub events: usize,
    pub performs: usize,
    pub timers: usize,
}

impl DecisionShape {
    #[must_use]
    pub fn of<E, C, T>(decision: &Decision<E, C, T>) -> Self {
        Self {
            events: decision.events.len(),
            performs: decision.effects.iter().filter(|e| e.is_perform()).count(),
            timers: decision.effects.iter().filter(|e| e.is_timer()).count(),
        }
    }
}

/// What the model predicts `decide` does, ignoring world and envelope rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prediction<S> {
    Accept { next: S, shape: DecisionShape },
    Reject,
}

/// The kernel-level outcome of one turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Outcome {
    Accepted,
    Rejected,
    ReadOnlyWorld,
    PerformOutsideMain,
    EnvelopeExceeded(EnvelopeKind),
}

impl Outcome {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Accepted => "outcome:accepted",
            Self::Rejected => "outcome:rejected",
            Self::ReadOnlyWorld => "outcome:read_only_world",
            Self::PerformOutsideMain => "outcome:perform_outside_main",
            Self::EnvelopeExceeded(EnvelopeKind::Events) => "outcome:envelope_exceeded:events",
            Self::EnvelopeExceeded(EnvelopeKind::Commands) => "outcome:envelope_exceeded:commands",
            Self::EnvelopeExceeded(EnvelopeKind::Timers) => "outcome:envelope_exceeded:timers",
        }
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// An independent reference model of one [`Decider`].
pub trait DeciderModel: 'static {
    type Decider: Decider<
            State: fmt::Debug + PartialEq,
            Input: Clone + fmt::Debug + PartialEq + 'static,
            Event: Clone + fmt::Debug + PartialEq,
            Command: fmt::Debug + PartialEq,
            Rejection: PartialEq,
        >;
    type Model: Clone + fmt::Debug + PartialEq + 'static;

    fn decider() -> Self::Decider;
    fn initial_model() -> Self::Model;
    fn inputs(model: &Self::Model, tc: &TestCase) -> InputOf<Self>;
    fn turns(model: &Self::Model, tc: &TestCase) -> TurnOf<Self> {
        Turn {
            input: Self::inputs(model, tc),
            observations: strategy::observations(tc),
            limits: strategy::limits(tc),
        }
    }
    fn predict(
        model: &Self::Model,
        input: &InputOf<Self>,
        observations: &Observations,
    ) -> Prediction<Self::Model>;
    fn project(state: &StateOf<Self>) -> Self::Model;
    fn input_label(input: &InputOf<Self>) -> &'static str;
    fn event_label(_event: &EventOf<Self>) -> &'static str {
        "event"
    }
}
