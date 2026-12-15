//! Model-free Decider laws over a driven turn sequence (`step`, `decide`, `evolve`, replay).

use std::convert::Infallible;
use std::fmt;

use norn_kernel::{
    Decider, Decision, DecisionOf, Effect, EnvelopeKind, StepError, StepResult, fold,
};

use crate::model::{DecisionShape, Turn};

macro_rules! law_eq {
    ($left:expr, $right:expr, $($message:tt)+) => {{
        let (left, right) = (&$left, &$right);
        if left != right {
            return Err(format!("{}\n  left: {left:?}\n right: {right:?}", format!($($message)+)));
        }
    }};
}

macro_rules! law {
    ($cond:expr, $($message:tt)+) => {
        if !$cond {
            return Err(format!($($message)+));
        }
    };
}

pub(crate) use law_eq;

/// A decider whose data can be compared and printed, as every law needs.
pub trait Checkable:
    Decider<
        State: fmt::Debug + PartialEq,
        Input: Clone + fmt::Debug + PartialEq,
        Event: Clone + fmt::Debug + PartialEq,
        Command: fmt::Debug + PartialEq,
        Rejection: PartialEq,
    >
{
}

impl<D> Checkable for D where
    D: Decider<
            State: fmt::Debug + PartialEq,
            Input: Clone + fmt::Debug + PartialEq,
            Event: Clone + fmt::Debug + PartialEq,
            Command: fmt::Debug + PartialEq,
            Rejection: PartialEq,
        >
{
}

/// The signature of [`norn_kernel::step`]; laws take it as a parameter.
pub type StepFn<D> = fn(
    &D,
    &<D as Decider>::State,
    &<D as Decider>::Input,
    &norn_kernel::Observations,
    &norn_kernel::EnvelopeLimits,
) -> StepResult<D>;

/// The effects type of decider `D`.
pub type EffectOf<D> = Effect<<D as Decider>::Command, <D as Decider>::Input>;

pub(crate) fn exceeds(actual: usize, limit: u32) -> bool {
    u32::try_from(actual).map_or(true, |n| n > limit)
}

/// Independent oracle for [`norn_kernel::step`].
///
/// # Errors
/// Returns the [`StepError`] `step` must return for this turn.
pub fn kernel_rules<D: Decider + ?Sized>(
    decider: &D,
    before: &D::State,
    turn: &Turn<D::Input>,
    outcome: Result<DecisionOf<D>, D::Rejection>,
) -> StepResult<D> {
    let world = &turn.observations.world;
    if !world.is_writable() {
        return Err(StepError::ReadOnlyWorld);
    }
    let decision = outcome.map_err(StepError::Rejected)?;
    let shape = DecisionShape::of(&decision);
    let limits = &turn.limits;
    for (kind, actual, limit) in [
        (EnvelopeKind::Events, shape.events, limits.max_events),
        (EnvelopeKind::Commands, shape.performs, limits.max_commands),
        (EnvelopeKind::Timers, shape.timers, limits.max_timers),
    ] {
        if exceeds(actual, limit) {
            return Err(StepError::EnvelopeExceeded {
                kind,
                limit,
                actual,
            });
        }
    }
    if shape.performs > 0 && !world.may_perform() {
        return Err(StepError::PerformOutsideMain {
            count: shape.performs,
        });
    }
    let Decision { events, effects } = decision;
    let state = events
        .iter()
        .fold(before.clone(), |s, e| decider.evolve(&s, e));
    Ok(norn_kernel::Step {
        state,
        events,
        effects,
    })
}

/// What one driven turn did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRecord {
    pub accepted: bool,
    pub ledger_len: usize,
    pub effects_len: usize,
}

/// The committed result of driving a turn sequence through `step`.
pub struct Trace<D: Decider> {
    pub initial: D::State,
    pub states: Vec<D::State>,
    pub turns: Vec<TurnRecord>,
    pub ledger: Vec<D::Event>,
    pub effects: Vec<EffectOf<D>>,
}

impl<D: Decider> Trace<D> {
    pub fn last_state(&self) -> &D::State {
        self.states.last().unwrap_or(&self.initial)
    }
}

impl<D: Checkable> fmt::Debug for Trace<D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Trace")
            .field("initial", &self.initial)
            .field("states", &self.states)
            .field("turns", &self.turns)
            .field("ledger", &self.ledger)
            .field("effects", &self.effects)
            .finish()
    }
}

/// Drives `turns` through `step` from `initial` and records what a host would commit.
pub fn drive<D: Decider>(
    step: StepFn<D>,
    decider: &D,
    initial: D::State,
    turns: &[Turn<D::Input>],
) -> Trace<D> {
    match drive_checked::<D, Infallible>(step, decider, initial, turns, |_, _, _| Ok(())) {
        Ok(trace) => trace,
        Err(never) => match never {},
    }
}

/// **Step law**: `step` equals `decide` followed by [`kernel_rules`].
///
/// # Errors
/// Returns the first turn whose `step` result differs from the oracle.
pub fn step_law<D: Checkable>(
    step: StepFn<D>,
    decider: &D,
    initial: D::State,
    turns: &[Turn<D::Input>],
) -> Result<Trace<D>, String> {
    drive_checked(step, decider, initial, turns, |before, turn, actual| {
        let outcome = decider.decide(before, &turn.input, &turn.observations);
        let expected = kernel_rules(decider, before, turn, outcome);
        law_eq!(
            actual,
            &expected,
            "law violated (step): step differs from decide → world check → caps → perform-outside-main → evolve\nstate: {before:?}\nturn: {turn:?}"
        );
        Ok(())
    })
}

fn drive_checked<D: Decider, X>(
    step: StepFn<D>,
    decider: &D,
    initial: D::State,
    turns: &[Turn<D::Input>],
    mut check: impl FnMut(&D::State, &Turn<D::Input>, &StepResult<D>) -> Result<(), X>,
) -> Result<Trace<D>, X> {
    let mut trace: Trace<D> = Trace {
        initial,
        states: Vec::with_capacity(turns.len()),
        turns: Vec::with_capacity(turns.len()),
        ledger: Vec::new(),
        effects: Vec::new(),
    };
    for turn in turns {
        let before = trace.last_state().clone();
        let actual = step(
            decider,
            &before,
            &turn.input,
            &turn.observations,
            &turn.limits,
        );
        check(&before, turn, &actual)?;
        let accepted = actual.is_ok();
        let after = match actual {
            Ok(ok) => {
                trace.ledger.extend(ok.events);
                trace.effects.extend(ok.effects);
                ok.state
            }
            Err(_) => before,
        };
        trace.states.push(after);
        trace.turns.push(TurnRecord {
            accepted,
            ledger_len: trace.ledger.len(),
            effects_len: trace.effects.len(),
        });
    }
    Ok(trace)
}

/// **Replay law**: materialized state is `fold(evolve)` over the ledger and splits commute.
///
/// # Errors
/// Returns the first turn or split where the equation fails.
pub fn replay_is_fold<D: Checkable>(decider: &D, trace: &Trace<D>) -> Result<(), String> {
    for (ix, (state, rec)) in trace.states.iter().zip(&trace.turns).enumerate() {
        let replayed = fold(
            decider,
            trace.initial.clone(),
            trace.ledger.get(..rec.ledger_len).unwrap_or_default(),
        );
        law_eq!(
            &replayed,
            state,
            "law violated (replay): fold(evolve) over the ledger != materialized state after turn {ix}"
        );
    }
    let whole = fold(decider, trace.initial.clone(), &trace.ledger);
    law_eq!(
        &whole,
        trace.last_state(),
        "law violated (replay): replay(ledger) != materialized state"
    );
    for split in 0..=trace.ledger.len() {
        let (prefix, suffix) = trace.ledger.split_at(split);
        let resumed = fold(
            decider,
            fold(decider, trace.initial.clone(), prefix),
            suffix,
        );
        law_eq!(
            &resumed,
            &whole,
            "law violated (replay): fold(fold(s, ledger[..{split}]), ledger[{split}..]) != fold(s, ledger)"
        );
    }
    Ok(())
}

/// **Purity law**: `decide` is a pure function of `(state, input, observations)`.
///
/// # Errors
/// Returns the first turn with differing results.
pub fn decide_is_pure<D: Checkable>(
    make: &dyn Fn() -> D,
    state: &D::State,
    turns: &[Turn<D::Input>],
) -> Result<(), String> {
    let (first, second) = (make(), make());
    for turn in turns {
        let a = first.decide(state, &turn.input, &turn.observations);
        let again = first.decide(state, &turn.input, &turn.observations);
        let b = second.decide(state, &turn.input, &turn.observations);
        law_eq!(
            &a,
            &again,
            "law violated (purity): decide is not deterministic on one instance\nturn: {turn:?}"
        );
        law_eq!(
            &a,
            &b,
            "law violated (purity): decide differs between fresh instances\nturn: {turn:?}"
        );
    }
    Ok(())
}

/// **Rejection law**: a refused turn is invisible.
///
/// # Errors
/// Returns any difference between the full and accepted-only runs.
pub fn rejection_is_transparent<D: Checkable>(
    step: StepFn<D>,
    make: &dyn Fn() -> D,
    initial: &D::State,
    turns: &[Turn<D::Input>],
) -> Result<(), String> {
    let full = drive(step, &make(), initial.clone(), turns);
    let kept: Vec<_> = turns
        .iter()
        .zip(&full.turns)
        .filter(|(_, r)| r.accepted)
        .map(|(t, _)| t.clone())
        .collect();
    let filtered = drive(step, &make(), initial.clone(), &kept);
    law!(
        filtered.turns.iter().all(|r| r.accepted),
        "law violated (rejection): an accepted turn is refused once the refused turns are removed\nfull: {full:?}\nfiltered: {filtered:?}"
    );
    law_eq!(
        &full.ledger,
        &filtered.ledger,
        "law violated (rejection): refused turns changed the ledger"
    );
    law_eq!(
        &full.effects,
        &filtered.effects,
        "law violated (rejection): refused turns changed the effect queue"
    );
    law_eq!(
        full.last_state(),
        filtered.last_state(),
        "law violated (rejection): refused turns changed state"
    );
    Ok(())
}
