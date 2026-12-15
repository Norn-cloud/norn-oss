//! Decider composition ([`Product`], [`Neutral`], [`Either`]) for the monoid law.

use std::convert::Infallible;
use std::fmt;

use hegel::TestCase;
use norn_kernel::{
    Command, CommandId, Decider, Decision, DecisionOf, Effect, Observations, Timer, TimerId, step,
};

use crate::draw;
use crate::laws::{Checkable, EffectOf, Trace, drive, law_eq};
use crate::model::{DeciderModel, EventOf, InputOf, Prediction, StateOf, Turn};

/// A value from the left or the right component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Either<L, R> {
    Left(L),
    Right(R),
}

impl<L, R> Either<L, R> {
    pub fn left(self) -> Option<L> {
        match self {
            Self::Left(l) => Some(l),
            Self::Right(_) => None,
        }
    }
    pub fn right(self) -> Option<R> {
        match self {
            Self::Left(_) => None,
            Self::Right(r) => Some(r),
        }
    }
}

impl<L: fmt::Display, R: fmt::Display> fmt::Display for Either<L, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Left(l) => write!(f, "left: {l}"),
            Self::Right(r) => write!(f, "right: {r}"),
        }
    }
}

impl<L: std::error::Error, R: std::error::Error> std::error::Error for Either<L, R> {}

/// Which side of a [`Product`] a value belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    const fn prefix(self) -> &'static str {
        match self {
            Self::Left => "l/",
            Self::Right => "r/",
        }
    }
}

/// Re-tags one component effect as a product effect with namespaced command/timer ids.
pub fn lift_effect<C, I, PC, PI>(
    side: Side,
    effect: Effect<C, I>,
    command: impl FnOnce(C) -> PC,
    input: impl FnOnce(I) -> PI,
) -> Effect<PC, PI> {
    let p = side.prefix();
    match effect {
        Effect::Perform(c) => Effect::Perform(Command {
            id: CommandId(format!("{p}{}", c.id.0)),
            generation: c.generation,
            idempotency_key: c.idempotency_key,
            freshness: c.freshness,
            deadline: c.deadline,
            payload: command(c.payload),
        }),
        Effect::Schedule(t) => Effect::Schedule(Timer {
            id: TimerId(format!("{p}{}", t.id.0)),
            due: t.due,
            payload: input(t.payload),
        }),
        Effect::CancelTimer(id) => Effect::CancelTimer(TimerId(format!("{p}{}", id.0))),
    }
}

pub fn lift_left<A: Decider, B: Decider>(effect: EffectOf<A>) -> EffectOf<Product<A, B>> {
    lift_effect(Side::Left, effect, Either::Left, Either::Left)
}

pub fn lift_right<A: Decider, B: Decider>(effect: EffectOf<B>) -> EffectOf<Product<A, B>> {
    lift_effect(Side::Right, effect, Either::Right, Either::Right)
}

/// Two independent deciders side by side.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Product<A, B>(pub A, pub B);

impl<A: Decider, B: Decider> Decider for Product<A, B> {
    type State = (A::State, B::State);
    type Input = Either<A::Input, B::Input>;
    type Event = Either<A::Event, B::Event>;
    type Command = Either<A::Command, B::Command>;
    type Rejection = Either<A::Rejection, B::Rejection>;

    fn initial_state(&self) -> Self::State {
        (self.0.initial_state(), self.1.initial_state())
    }

    fn decide(
        &self,
        state: &Self::State,
        input: &Self::Input,
        obs: &Observations,
    ) -> Result<DecisionOf<Self>, Self::Rejection> {
        match input {
            Either::Left(i) => {
                let Decision { events, effects } =
                    self.0.decide(&state.0, i, obs).map_err(Either::Left)?;
                Ok(Decision {
                    events: events.into_iter().map(Either::Left).collect(),
                    effects: effects.into_iter().map(lift_left::<A, B>).collect(),
                })
            }
            Either::Right(i) => {
                let Decision { events, effects } =
                    self.1.decide(&state.1, i, obs).map_err(Either::Right)?;
                Ok(Decision {
                    events: events.into_iter().map(Either::Right).collect(),
                    effects: effects.into_iter().map(lift_right::<A, B>).collect(),
                })
            }
        }
    }

    fn evolve(&self, state: &Self::State, event: &Self::Event) -> Self::State {
        match event {
            Either::Left(e) => (self.0.evolve(&state.0, e), state.1.clone()),
            Either::Right(e) => (state.0.clone(), self.1.evolve(&state.1, e)),
        }
    }
}

/// The identity of [`Product`]: no inputs, no events, unit state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Neutral;

impl Decider for Neutral {
    type State = ();
    type Input = Infallible;
    type Event = Infallible;
    type Command = Infallible;
    type Rejection = Infallible;

    fn initial_state(&self) {}
    fn decide(
        &self,
        (): &(),
        input: &Infallible,
        _: &Observations,
    ) -> Result<DecisionOf<Self>, Infallible> {
        match *input {}
    }
    fn evolve(&self, (): &(), event: &Infallible) {
        match *event {}
    }
}

/// The reference model of `Product<MA::Decider, MB::Decider>`.
pub struct ProductModel<MA, MB>(std::marker::PhantomData<fn() -> (MA, MB)>);

impl<MA: DeciderModel, MB: DeciderModel> DeciderModel for ProductModel<MA, MB>
where
    MA::Decider: Checkable,
    MB::Decider: Checkable,
    StateOf<MA>: Clone,
    StateOf<MB>: Clone,
{
    type Decider = Product<MA::Decider, MB::Decider>;
    type Model = (MA::Model, MB::Model);

    fn decider() -> Self::Decider {
        Product(MA::decider(), MB::decider())
    }
    fn initial_model() -> Self::Model {
        (MA::initial_model(), MB::initial_model())
    }
    fn inputs(model: &Self::Model, tc: &TestCase) -> InputOf<Self> {
        if draw::pick(tc, &[1, 1]) == 0 {
            Either::Left(MA::inputs(&model.0, tc))
        } else {
            Either::Right(MB::inputs(&model.1, tc))
        }
    }
    fn predict(
        model: &Self::Model,
        input: &InputOf<Self>,
        obs: &Observations,
    ) -> Prediction<Self::Model> {
        match input {
            Either::Left(i) => match MA::predict(&model.0, i, obs) {
                Prediction::Accept { next, shape } => Prediction::Accept {
                    next: (next, model.1.clone()),
                    shape,
                },
                Prediction::Reject => Prediction::Reject,
            },
            Either::Right(i) => match MB::predict(&model.1, i, obs) {
                Prediction::Accept { next, shape } => Prediction::Accept {
                    next: (model.0.clone(), next),
                    shape,
                },
                Prediction::Reject => Prediction::Reject,
            },
        }
    }
    fn project(state: &StateOf<Self>) -> Self::Model {
        (MA::project(&state.0), MB::project(&state.1))
    }
    fn input_label(input: &InputOf<Self>) -> &'static str {
        match input {
            Either::Left(i) => MA::input_label(i),
            Either::Right(i) => MB::input_label(i),
        }
    }
    fn event_label(event: &EventOf<Self>) -> &'static str {
        match event {
            Either::Left(e) => MA::event_label(e),
            Either::Right(e) => MB::event_label(e),
        }
    }
}

fn component_turns<I: Clone, T>(turns: &[Turn<I>], pick: impl Fn(&I) -> Option<T>) -> Vec<Turn<T>> {
    turns
        .iter()
        .filter_map(|t| {
            pick(&t.input).map(|input| Turn {
                input,
                observations: t.observations.clone(),
                limits: t.limits,
            })
        })
        .collect()
}

fn component_prefix<D: Decider>(trace: &Trace<D>, done: usize) -> (&D::State, &[D::Event]) {
    let Some(last) = done.checked_sub(1) else {
        return (&trace.initial, &[]);
    };
    let state = trace.states.get(last).unwrap_or(&trace.initial);
    let len = trace.turns.get(last).map_or(0, |r| r.ledger_len);
    (state, trace.ledger.get(..len).unwrap_or_default())
}

fn effects_per_turn<D: Decider>(trace: &Trace<D>) -> Vec<&[EffectOf<D>]> {
    let mut start = 0;
    trace
        .turns
        .iter()
        .map(|r| {
            let slice = trace.effects.get(start..r.effects_len).unwrap_or_default();
            start = r.effects_len;
            slice
        })
        .collect()
}

/// **Composition (monoid) law**: `product` behaves as `a` and `b` run independently.
///
/// # Errors
/// Returns the first difference.
pub fn product_is_interleaving<A, B, P>(
    product: &P,
    a: &A,
    b: &B,
    initial: &(A::State, B::State),
    turns: &[Turn<Either<A::Input, B::Input>>],
) -> Result<(), String>
where
    A: Checkable,
    B: Checkable,
    P: Checkable
        + Decider<
            State = (A::State, B::State),
            Input = Either<A::Input, B::Input>,
            Event = Either<A::Event, B::Event>,
            Command = Either<A::Command, B::Command>,
        >,
    A::Command: Clone,
    B::Command: Clone,
{
    let whole = drive(step::<P>, product, initial.clone(), turns);
    let left = drive(
        step::<A>,
        a,
        initial.0.clone(),
        &component_turns(turns, |i| i.clone().left()),
    );
    let right = drive(
        step::<B>,
        b,
        initial.1.clone(),
        &component_turns(turns, |i| i.clone().right()),
    );
    let mut lt = left.turns.iter().zip(effects_per_turn(&left));
    let mut rt = right.turns.iter().zip(effects_per_turn(&right));
    let (mut ldone, mut rdone, mut exp_eff) = (0_usize, 0_usize, Vec::new());
    for (ix, ((turn, rec), state)) in turns
        .iter()
        .zip(&whole.turns)
        .zip(&whole.states)
        .enumerate()
    {
        let comp = match &turn.input {
            Either::Left(_) => lt.next().map(|(c, eff)| {
                ldone = ldone.saturating_add(1);
                exp_eff.extend(eff.iter().cloned().map(lift_left::<A, B>));
                c.accepted
            }),
            Either::Right(_) => rt.next().map(|(c, eff)| {
                rdone = rdone.saturating_add(1);
                exp_eff.extend(eff.iter().cloned().map(lift_right::<A, B>));
                c.accepted
            }),
        };
        law_eq!(
            Some(rec.accepted),
            comp,
            "law violated (composition): the product and its component disagree on turn {ix} ({turn:?})"
        );
        let (ls, ll) = component_prefix(&left, ldone);
        let (rs, rl) = component_prefix(&right, rdone);
        law_eq!(
            state,
            &(ls.clone(), rs.clone()),
            "law violated (composition): after turn {ix} the product's state is not the pair of component states ({turn:?})"
        );
        let ledger = whole.ledger.get(..rec.ledger_len).unwrap_or_default();
        let l_left: Vec<_> = ledger.iter().cloned().filter_map(Either::left).collect();
        let l_right: Vec<_> = ledger.iter().cloned().filter_map(Either::right).collect();
        law_eq!(
            l_left.as_slice(),
            ll,
            "law violated (composition): after turn {ix} the product's left ledger differs from the left component's"
        );
        law_eq!(
            l_right.as_slice(),
            rl,
            "law violated (composition): after turn {ix} the product's right ledger differs from the right component's"
        );
        law_eq!(
            whole.effects.get(..rec.effects_len).unwrap_or_default(),
            exp_eff.as_slice(),
            "law violated (composition): after turn {ix} the product's effects are not the components' re-tagged effects"
        );
    }
    Ok(())
}
