use std::fmt;
use std::marker::PhantomData;

use serde::{Deserialize, Serialize};

#[allow(dead_code, reason = "turn cap helpers retained for host metering")]
#[path = "decider_fold.rs"]
pub(crate) mod decider_fold;

use self::decider_fold::{
    Counts, EnvelopeCap, Evolve, StepRefusal, StepTurn, fold_events, replay_events, run_step,
};
use crate::effect::Effect;
use crate::envelope::{decision_cap, decision_caps, wide};
use crate::limits::EnvelopeLimits;
use crate::observations::Observations;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision<E, C, T> {
    pub events: Vec<E>,
    pub effects: Vec<Effect<C, T>>,
}

impl<E, C, T> Decision<E, C, T> {
    #[must_use]
    pub const fn none() -> Self {
        Self {
            events: Vec::new(),
            effects: Vec::new(),
        }
    }

    #[must_use]
    pub const fn events(events: Vec<E>) -> Self {
        Self {
            events,
            effects: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_event(mut self, event: E) -> Self {
        self.events.push(event);
        self
    }

    #[must_use]
    pub fn with_effect(mut self, effect: Effect<C, T>) -> Self {
        self.effects.push(effect);
        self
    }
}

impl<E, C, T> Default for Decision<E, C, T> {
    fn default() -> Self {
        Self::none()
    }
}

pub type DecisionOf<D> =
    Decision<<D as Decider>::Event, <D as Decider>::Command, <D as Decider>::Input>;

pub trait Decider {
    type State: Clone;
    type Input;
    type Event;
    type Command;
    type Rejection: std::error::Error;

    fn initial_state(&self) -> Self::State;

    fn decide(
        &self,
        state: &Self::State,
        input: &Self::Input,
        observations: &Observations,
    ) -> Result<DecisionOf<Self>, Self::Rejection>;

    fn evolve(&self, state: &Self::State, event: &Self::Event) -> Self::State;
}

struct Ledger<'d, 'a, D: ?Sized + Decider>(&'d D, PhantomData<&'a D::Event>);

impl<'a, D: Decider + ?Sized> Evolve for Ledger<'_, 'a, D> {
    type State = D::State;
    type Event = &'a D::Event;

    fn initial_state(&self) -> D::State {
        self.0.initial_state()
    }

    fn evolve(&self, state: &D::State, event: &&'a D::Event) -> D::State {
        self.0.evolve(state, event)
    }
}

pub fn fold<'a, D, I>(decider: &D, state: D::State, events: I) -> D::State
where
    D: Decider + ?Sized,
    D::Event: 'a,
    I: IntoIterator<Item = &'a D::Event>,
{
    let events: Vec<&'a D::Event> = events.into_iter().collect();
    fold_events(&Ledger(decider, PhantomData), state, &events)
}

pub fn replay<'a, D, I>(decider: &D, events: I) -> D::State
where
    D: Decider + ?Sized,
    D::Event: 'a,
    I: IntoIterator<Item = &'a D::Event>,
{
    let events: Vec<&'a D::Event> = events.into_iter().collect();
    replay_events(&Ledger(decider, PhantomData), &events)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvelopeKind {
    Events,
    Commands,
    Timers,
}

impl From<EnvelopeCap> for EnvelopeKind {
    fn from(cap: EnvelopeCap) -> Self {
        match cap {
            EnvelopeCap::Events => Self::Events,
            EnvelopeCap::Commands => Self::Commands,
            EnvelopeCap::Timers => Self::Timers,
        }
    }
}

impl fmt::Display for EnvelopeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Events => "events",
            Self::Commands => "commands",
            Self::Timers => "timers",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StepError<R> {
    #[error("decision rejected")]
    Rejected(#[source] R),
    #[error("historical worlds are read-only")]
    ReadOnlyWorld,
    #[error("only the main world may perform; {count} perform effect(s) requested in a fork")]
    PerformOutsideMain { count: usize },
    #[error("decision emitted {actual} {kind}, limit is {limit}")]
    EnvelopeExceeded {
        kind: EnvelopeKind,
        limit: u32,
        actual: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step<S, E, C, T> {
    pub state: S,
    pub events: Vec<E>,
    pub effects: Vec<Effect<C, T>>,
}

pub type StepOf<D> = Step<
    <D as Decider>::State,
    <D as Decider>::Event,
    <D as Decider>::Command,
    <D as Decider>::Input,
>;

pub type StepResult<D> = Result<StepOf<D>, StepError<<D as Decider>::Rejection>>;

struct Turn<'t, D: Decider + ?Sized> {
    decider: &'t D,
    input: &'t D::Input,
    observations: &'t Observations,
    limits: &'t EnvelopeLimits,
}

impl<D: Decider + ?Sized> Evolve for Turn<'_, D> {
    type State = D::State;
    type Event = D::Event;

    fn initial_state(&self) -> D::State {
        self.decider.initial_state()
    }

    fn evolve(&self, state: &D::State, event: &D::Event) -> D::State {
        self.decider.evolve(state, event)
    }
}

impl<D: Decider + ?Sized> StepTurn for Turn<'_, D> {
    type Decision = DecisionOf<D>;
    type Rejection = D::Rejection;

    fn writable(&self) -> bool {
        self.observations.world.is_writable()
    }

    fn may_perform(&self) -> bool {
        self.observations.world.may_perform()
    }

    fn decide(&self, state: &D::State) -> Result<DecisionOf<D>, D::Rejection> {
        self.decider.decide(state, self.input, self.observations)
    }

    fn counts(&self, decision: &DecisionOf<D>) -> Counts {
        let effects = &decision.effects;
        Counts {
            events: wide(decision.events.len()),
            commands: wide(effects.iter().filter(|effect| effect.is_perform()).count()),
            timers: wide(effects.iter().filter(|effect| effect.is_timer()).count()),
        }
    }

    fn caps(&self) -> Counts {
        decision_caps(self.limits)
    }

    fn events<'d>(&self, decision: &'d DecisionOf<D>) -> &'d [D::Event] {
        &decision.events
    }

    fn clone_state(&self, state: &D::State) -> D::State {
        state.clone()
    }
}

fn narrow(count: u64) -> usize {
    usize::try_from(count).unwrap_or(usize::MAX)
}

pub fn step<D>(
    decider: &D,
    state: &D::State,
    input: &D::Input,
    observations: &Observations,
    limits: &EnvelopeLimits,
) -> StepResult<D>
where
    D: Decider + ?Sized,
{
    let turn = Turn {
        decider,
        input,
        observations,
        limits,
    };
    match run_step(&turn, state) {
        Ok((next, Decision { events, effects })) => Ok(Step {
            state: next,
            events,
            effects,
        }),
        Err(StepRefusal::ReadOnlyWorld) => Err(StepError::ReadOnlyWorld),
        Err(StepRefusal::Rejected(rejection)) => Err(StepError::Rejected(rejection)),
        Err(StepRefusal::EnvelopeExceeded { cap, actual }) => {
            let kind = EnvelopeKind::from(cap);
            Err(StepError::EnvelopeExceeded {
                kind,
                limit: decision_cap(limits, cap),
                actual: narrow(actual),
            })
        }
        Err(StepRefusal::PerformOutsideMain { commands }) => Err(StepError::PerformOutsideMain {
            count: narrow(commands),
        }),
    }
}
