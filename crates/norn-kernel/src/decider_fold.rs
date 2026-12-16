pub(crate) trait Evolve {
    type State;
    type Event;

    fn initial_state(&self) -> Self::State;

    fn evolve(&self, state: &Self::State, event: &Self::Event) -> Self::State;
}

pub(crate) fn fold_events<D: Evolve>(
    decider: &D,
    state: D::State,
    events: &[D::Event],
) -> D::State {
    let mut state = state;
    let mut index: usize = 0;
    while let Some(event) = events.get(index) {
        state = decider.evolve(&state, event);
        let Some(next) = index.checked_add(1) else {
            break;
        };
        index = next;
    }
    state
}

pub(crate) fn replay_events<D: Evolve>(decider: &D, events: &[D::Event]) -> D::State {
    fold_events(decider, decider.initial_state(), events)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnvelopeCap {
    Events,
    Commands,
    Timers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) events: u64,
    pub(crate) commands: u64,
    pub(crate) timers: u64,
}

pub(crate) const fn count_of(counts: Counts, cap: EnvelopeCap) -> u64 {
    match cap {
        EnvelopeCap::Events => counts.events,
        EnvelopeCap::Commands => counts.commands,
        EnvelopeCap::Timers => counts.timers,
    }
}

pub(crate) const fn exceeded_cap(caps: Counts, counts: Counts) -> Option<EnvelopeCap> {
    if counts.events > caps.events {
        return Some(EnvelopeCap::Events);
    }
    if counts.commands > caps.commands {
        return Some(EnvelopeCap::Commands);
    }
    if counts.timers > caps.timers {
        return Some(EnvelopeCap::Timers);
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TurnExceeded {
    pub(crate) cap: EnvelopeCap,
    pub(crate) actual: u64,
}

const fn turn_overflow(used: u64, cap: u64, added: u64) -> Option<u64> {
    match used.checked_add(added) {
        None => Some(u64::MAX),
        Some(total) => {
            if total > cap {
                Some(total)
            } else {
                None
            }
        }
    }
}

pub(crate) const fn exceeded_turn_cap(
    used: Counts,
    caps: Counts,
    added: Counts,
) -> Option<TurnExceeded> {
    if let Some(actual) = turn_overflow(used.events, caps.events, added.events) {
        return Some(TurnExceeded {
            cap: EnvelopeCap::Events,
            actual,
        });
    }
    if let Some(actual) = turn_overflow(used.commands, caps.commands, added.commands) {
        return Some(TurnExceeded {
            cap: EnvelopeCap::Commands,
            actual,
        });
    }
    if let Some(actual) = turn_overflow(used.timers, caps.timers, added.timers) {
        return Some(TurnExceeded {
            cap: EnvelopeCap::Timers,
            actual,
        });
    }
    None
}

pub(crate) trait StepTurn: Evolve {
    type Decision;
    type Rejection;

    fn writable(&self) -> bool;
    fn may_perform(&self) -> bool;
    fn decide(&self, state: &Self::State) -> Result<Self::Decision, Self::Rejection>;
    fn counts(&self, decision: &Self::Decision) -> Counts;
    fn caps(&self) -> Counts;
    fn events<'d>(&self, decision: &'d Self::Decision) -> &'d [Self::Event];
    fn clone_state(&self, state: &Self::State) -> Self::State;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepRefusal<R> {
    ReadOnlyWorld,
    Rejected(R),
    EnvelopeExceeded { cap: EnvelopeCap, actual: u64 },
    PerformOutsideMain { commands: u64 },
}

pub(crate) type StepOutcome<T> = Result<
    (<T as Evolve>::State, <T as StepTurn>::Decision),
    StepRefusal<<T as StepTurn>::Rejection>,
>;

pub(crate) fn run_step<T: StepTurn>(turn: &T, state: &T::State) -> StepOutcome<T> {
    if !turn.writable() {
        return Err(StepRefusal::ReadOnlyWorld);
    }
    let decision = match turn.decide(state) {
        Ok(decision) => decision,
        Err(rejection) => return Err(StepRefusal::Rejected(rejection)),
    };
    let counts = turn.counts(&decision);
    if let Some(cap) = exceeded_cap(turn.caps(), counts) {
        return Err(StepRefusal::EnvelopeExceeded {
            cap,
            actual: count_of(counts, cap),
        });
    }
    if counts.commands > 0 && !turn.may_perform() {
        return Err(StepRefusal::PerformOutsideMain {
            commands: counts.commands,
        });
    }
    let next = fold_events(turn, turn.clone_state(state), turn.events(&decision));
    Ok((next, decision))
}
