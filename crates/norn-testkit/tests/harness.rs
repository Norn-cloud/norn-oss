//! Self-tests for the harness: a correct toy decider passes with full kernel
//! coverage and a reproducible seed, and deliberate mutants are each caught and shrunk.

use std::cell::Cell;
use std::fmt;

use norn_kernel::{
    Command, CommandId, Decider, Decision, Effect, FreshnessPolicy, Generation, IdempotencyKey,
    Observations, Timer, TimerId,
};
use norn_testkit::hegel::TestCase;
use norn_testkit::hegel::generators::integers;
use norn_testkit::{DeciderModel, DecisionShape, KERNEL_OUTCOMES, Prediction, Settings, StateOf};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Input {
    Inc,
    Dec,
    Ping,
}
#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    Incremented,
    Decremented,
    Pinged,
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pong;
#[derive(Debug, Clone, PartialEq, Eq)]
struct BelowZero;
impl fmt::Display for BelowZero {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("counter is already zero")
    }
}
impl std::error::Error for BelowZero {}

#[derive(Debug, Clone, PartialEq, Eq)]
struct State {
    count: u32,
    pings: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mutant {
    None,
    EvolveDropsDecrementAtThree,
    NondeterministicPing,
    AcceptsDecrementAtZero,
    NondeterministicWhenHistorical,
}

struct Counter {
    mutant: Mutant,
    flip: Cell<bool>,
}

impl Decider for Counter {
    type State = State;
    type Input = Input;
    type Event = Event;
    type Command = Pong;
    type Rejection = BelowZero;

    fn initial_state(&self) -> State {
        State { count: 0, pings: 0 }
    }

    fn decide(
        &self,
        state: &State,
        input: &Input,
        obs: &Observations,
    ) -> Result<Decision<Event, Pong, Input>, BelowZero> {
        if self.mutant == Mutant::NondeterministicWhenHistorical
            && !obs.world.is_writable()
            && self.flip.replace(!self.flip.get())
        {
            return Ok(Decision::events(vec![Event::Pinged, Event::Pinged]));
        }
        match input {
            Input::Inc => Ok(Decision::events(vec![Event::Incremented])),
            Input::Dec if state.count == 0 => {
                if self.mutant == Mutant::AcceptsDecrementAtZero {
                    Ok(Decision::none())
                } else {
                    Err(BelowZero)
                }
            }
            Input::Dec => Ok(Decision::events(vec![Event::Decremented])),
            Input::Ping => {
                let id = format!("ping-{}", state.pings);
                let cmd = Command {
                    id: CommandId(id.clone()),
                    generation: Generation::default(),
                    idempotency_key: IdempotencyKey(id.clone()),
                    freshness: FreshnessPolicy::AppendOnly,
                    deadline: None,
                    payload: Pong,
                };
                let timer = Timer {
                    id: TimerId(id),
                    due: obs.now,
                    payload: Input::Ping,
                };
                let mut dec = Decision::events(vec![Event::Pinged])
                    .with_effect(Effect::Perform(cmd))
                    .with_effect(Effect::Schedule(timer));
                if self.mutant == Mutant::NondeterministicPing
                    && self.flip.replace(!self.flip.get())
                {
                    dec = dec.with_event(Event::Pinged);
                }
                Ok(dec)
            }
        }
    }

    fn evolve(&self, state: &State, event: &Event) -> State {
        let mut next = state.clone();
        match event {
            Event::Incremented => next.count = next.count.saturating_add(1),
            Event::Decremented
                if self.mutant == Mutant::EvolveDropsDecrementAtThree && state.count >= 3 => {}
            Event::Decremented => next.count = next.count.saturating_sub(1),
            Event::Pinged => next.pings = next.pings.saturating_add(1),
        }
        next
    }
}

struct CounterModel<const M: u8>;

const fn mutant(tag: u8) -> Mutant {
    match tag {
        1 => Mutant::EvolveDropsDecrementAtThree,
        2 => Mutant::NondeterministicPing,
        3 => Mutant::AcceptsDecrementAtZero,
        4 => Mutant::NondeterministicWhenHistorical,
        _ => Mutant::None,
    }
}

const ONE_EVENT: DecisionShape = DecisionShape {
    events: 1,
    performs: 0,
    timers: 0,
};

impl<const M: u8> DeciderModel for CounterModel<M> {
    type Decider = Counter;
    type Model = u32;
    fn decider() -> Counter {
        Counter {
            mutant: mutant(M),
            flip: Cell::new(false),
        }
    }
    fn initial_model() -> u32 {
        0
    }
    fn inputs(_: &u32, tc: &TestCase) -> Input {
        match tc.draw_silent(integers::<u8>().max_value(2)) {
            0 => Input::Dec,
            1 => Input::Inc,
            _ => Input::Ping,
        }
    }
    fn predict(count: &u32, input: &Input, _: &Observations) -> Prediction<u32> {
        match input {
            Input::Inc => Prediction::Accept {
                next: count.saturating_add(1),
                shape: ONE_EVENT,
            },
            Input::Dec if *count == 0 => Prediction::Reject,
            Input::Dec => Prediction::Accept {
                next: count.saturating_sub(1),
                shape: ONE_EVENT,
            },
            Input::Ping => Prediction::Accept {
                next: *count,
                shape: DecisionShape {
                    events: 1,
                    performs: 1,
                    timers: 1,
                },
            },
        }
    }
    fn project(state: &StateOf<Self>) -> u32 {
        state.count
    }
    fn input_label(input: &Input) -> &'static str {
        match input {
            Input::Inc => "inc",
            Input::Dec => "dec",
            Input::Ping => "ping",
        }
    }
    fn event_label(event: &Event) -> &'static str {
        match event {
            Event::Incremented => "incremented",
            Event::Decremented => "decremented",
            Event::Pinged => "pinged",
        }
    }
}

fn catch_mutant<const M: u8>()
-> Result<norn_testkit::Failure<norn_testkit::TurnOf<CounterModel<M>>>, &'static str> {
    norn_testkit::run::<CounterModel<M>>(&Settings::new(file!()).without_persistence())
        .err()
        .ok_or("mutant must be caught")
}

#[test]
fn correct_decider_passes_with_full_kernel_coverage() {
    let coverage = norn_testkit::check::<CounterModel<0>>(&Settings::new(file!()));
    coverage.assert_covered(KERNEL_OUTCOMES);
    coverage.assert_covered(&[
        "input:inc",
        "input:dec",
        "input:ping",
        "event:incremented",
        "event:decremented",
        "event:pinged",
        "effect:perform",
        "effect:schedule",
        "world:main",
        "world:fork",
        "world:historical",
    ]);
}

#[test]
fn mutant_evolve_is_caught_and_shrunk_to_minimal_sequence() -> Result<(), &'static str> {
    let f = catch_mutant::<1>()?;
    let inputs: Vec<_> = f.transitions.iter().map(|t| t.input.clone()).collect();
    assert_eq!(
        inputs,
        [Input::Inc, Input::Inc, Input::Inc, Input::Dec],
        "{f}"
    );
    assert!(f.reason.contains("refine the model"), "{f}");
    Ok(())
}

#[test]
fn mutant_nondeterministic_decide_is_caught() -> Result<(), &'static str> {
    let f = catch_mutant::<2>()?;
    assert_eq!(f.transitions.len(), 1, "{f}");
    assert_eq!(f.transitions[0].input, Input::Ping, "{f}");
    assert!(f.reason.contains("not deterministic"), "{f}");
    Ok(())
}

#[test]
fn mutant_accepting_a_rejection_is_caught() -> Result<(), &'static str> {
    let f = catch_mutant::<3>()?;
    assert_eq!(f.transitions.len(), 1, "{f}");
    assert_eq!(f.transitions[0].input, Input::Dec, "{f}");
    assert!(f.reason.contains("disagree on the verdict"));
    Ok(())
}

#[test]
fn mutant_nondeterministic_only_in_historical_world_is_caught() -> Result<(), &'static str> {
    let f = catch_mutant::<4>()?;
    assert_eq!(f.transitions.len(), 1, "{f}");
    assert!(
        matches!(
            f.transitions[0].observations.world,
            norn_kernel::World::Historical { .. }
        ),
        "{f}"
    );
    assert!(f.reason.contains("decide is not deterministic"));
    Ok(())
}
