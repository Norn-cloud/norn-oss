//! Lifecycle soundness net projection and LIFE-SOUND-9 cancellation gate.

use std::collections::{BTreeSet, VecDeque};

use norn_ir::{Lifecycle, LifecycleOutcome, TransitionTrigger};

use crate::lifecycles::{Edge, Machine};
use crate::soundness::{self, Completion, Ending, Modality, Net, NetEdge};

pub mod codes {
    pub const INVALID_ENDING: &str = "lifecycle.soundness.invalid_ending";
    pub const INVALID_EVENT: &str = "lifecycle.soundness.invalid_event";
    pub const INVALID_TRIGGER: &str = "lifecycle.soundness.invalid_trigger";
    pub const FACT_GUARDED: &str = "lifecycle.soundness.fact_guarded";
    pub const TRAP: &str = "lifecycle.soundness.trap";
    pub const COMPLETION_UNKNOWN: &str = "lifecycle.soundness.completion_unknown";
    pub const NO_ENDING: &str = "lifecycle.soundness.no_ending";
    pub const UNHANDLED_EVENT: &str = "lifecycle.soundness.unhandled_event";
    pub const WAIT_WITHOUT_DEADLINE: &str = "lifecycle.soundness.wait_without_deadline";
    pub const DEADLINE_WITHOUT_REMEDY: &str = "lifecycle.soundness.deadline_without_remedy";
    pub const TIMER_CYCLE: &str = "lifecycle.soundness.timer_cycle";
    pub const COMPENSATION_NOT_CLOSED: &str = "lifecycle.soundness.compensation_not_closed";
    pub const LAW_BLOCKED_EXIT: &str = "lifecycle.soundness.law_blocked_exit";
    pub const FACT_REFUSED: &str = "lifecycle.soundness.fact_refused";
    pub const CANCELLATION_DEAD_END: &str = "lifecycle.soundness.cancellation_dead_end";
}

fn index(machine: &Machine<'_>, state: &str) -> Option<usize> {
    machine.states.iter().position(|s| *s == state)
}

fn is_timer(edge: &Edge<'_>) -> bool {
    matches!(edge.trigger, Some(TransitionTrigger::Timer { .. }))
}

fn ending(machine: &Machine<'_>, state: &str) -> Option<(Ending, Option<LifecycleOutcome>)> {
    if let Some((_, outcome)) = machine.endings.iter().find(|(s, _)| *s == state) {
        let kind = match outcome {
            LifecycleOutcome::Completed => Ending::Good,
            LifecycleOutcome::Compensated => Ending::Compensated,
            LifecycleOutcome::Cancelled => Ending::Cancelled,
            LifecycleOutcome::BreachedVisible => Ending::BreachedVisible,
            LifecycleOutcome::Resting => Ending::Resting,
        };
        return Some((kind, Some(*outcome)));
    }
    machine
        .terminal
        .contains(state)
        .then_some((Ending::Good, None))
}

/// Lower an effective lifecycle [`Machine`] to a [`soundness::Net`].
#[must_use]
pub fn net(machine: &Machine<'_>) -> Net {
    let mut net = Net {
        states: machine.states.len(),
        initial: machine
            .states
            .iter()
            .enumerate()
            .filter(|(_, state)| machine.initial.contains(*state))
            .map(|(position, _)| position)
            .collect(),
        endings: machine
            .states
            .iter()
            .map(|state| ending(machine, state).map(|(ending, _)| ending))
            .collect(),
        edges: Vec::new(),
    };
    for (label, edge) in machine.transitions.iter().enumerate() {
        let Some(to) = index(machine, edge.to) else {
            continue;
        };
        for from in machine
            .states
            .iter()
            .filter(|state| edge.from.contains(*state))
        {
            if let Some(from) = index(machine, from) {
                let input = !is_timer(edge);
                net.edges.push(if edge.guards.is_empty() {
                    NetEdge::unguarded(from, to, label, input)
                } else {
                    NetEdge::guarded(from, to, label, input)
                });
            }
        }
    }
    net
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancellationRefusal {
    UnknownTrigger,
    DeadEnd(CancellationDeadEnd),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancellationDeadEnd {
    pub states: Vec<String>,
    pub unreachable: Vec<String>,
    pub blocking: Vec<String>,
}

impl CancellationDeadEnd {
    #[must_use]
    pub fn message(&self) -> String {
        let mut parts = vec![format!(
            "an exception can cancel the deadline in {:?}, from which no declared good or compensated ending is proved reachable",
            self.states
        )];
        if !self.unreachable.is_empty() {
            parts.push(format!(
                "{:?} reach no good or compensated ending at all",
                self.unreachable
            ));
        }
        if !self.blocking.is_empty() {
            parts.push(format!(
                "smallest blocking set: guarded {:?}",
                self.blocking
            ));
        }
        parts.join("; ")
    }
}

fn good_outcome(outcome: Option<LifecycleOutcome>) -> bool {
    matches!(
        outcome,
        Some(
            LifecycleOutcome::Completed | LifecycleOutcome::Compensated | LifecycleOutcome::Resting
        )
    )
}

/// LIFE-SOUND-9 cancellation gate over a declared lifecycle.
///
/// # Errors
/// Returns [`CancellationRefusal`] on unknown trigger or failing cancelling states.
pub fn cancellation_gate(
    lifecycle: &Lifecycle,
    states: &[String],
    trigger: &str,
) -> Result<(), CancellationRefusal> {
    let names: Vec<&str> = states.iter().map(String::as_str).collect();
    let machine = Machine::declared(lifecycle, names);
    let opening = machine
        .transitions
        .iter()
        .find(|edge| edge.id.as_str() == trigger)
        .ok_or(CancellationRefusal::UnknownTrigger)?;
    let start = index(&machine, opening.to).ok_or(CancellationRefusal::UnknownTrigger)?;
    let mut graph = net(&machine);
    graph.endings = machine
        .states
        .iter()
        .map(|state| {
            ending(&machine, state)
                .filter(|(_, outcome)| good_outcome(*outcome))
                .map(|(ending, _)| ending)
        })
        .collect();
    let verdict = soundness::analyse(&graph);
    let mut open = vec![false; graph.states];
    let mut queue = VecDeque::from([start]);
    if let Some(slot) = open.get_mut(start) {
        *slot = true;
    }
    while let Some(state) = queue.pop_front() {
        for edge in graph.edges.iter().filter(|edge| edge.from == state) {
            if let Some(slot) = open.get_mut(edge.to)
                && !*slot
            {
                *slot = true;
                queue.push_back(edge.to);
            }
        }
    }
    let mut failure = CancellationDeadEnd {
        states: Vec::new(),
        unreachable: Vec::new(),
        blocking: Vec::new(),
    };
    let mut blocking = BTreeSet::new();
    for (state, outcome) in verdict.states.iter().enumerate() {
        let name = machine.states.get(state).copied().unwrap_or_default();
        if !open.get(state).copied().unwrap_or(false)
            || outcome.completion == Completion::Must
            || machine.terminal.contains(name)
        {
            continue;
        }
        failure.states.push(name.to_owned());
        match fewest_guards(&graph, state) {
            Some(labels) => {
                blocking.extend(
                    labels
                        .into_iter()
                        .filter_map(|label| machine.transitions.get(label))
                        .map(|edge| edge.id.as_str().to_owned()),
                );
            }
            None => failure.unreachable.push(name.to_owned()),
        }
    }
    if failure.states.is_empty() {
        return Ok(());
    }
    failure.blocking = blocking.into_iter().collect();
    Err(CancellationRefusal::DeadEnd(failure))
}

fn fewest_guards(net: &Net, from: usize) -> Option<Vec<usize>> {
    let mut cost = vec![usize::MAX; net.states];
    let mut parent: Vec<Option<usize>> = vec![None; net.states];
    let mut queue = VecDeque::from([from]);
    *cost.get_mut(from)? = 0;
    while let Some(state) = queue.pop_front() {
        let here = cost.get(state).copied()?;
        if net.endings.get(state).copied().flatten().is_some() {
            let mut labels = Vec::new();
            let mut current = state;
            while let Some(edge) = parent.get(current).copied().flatten() {
                let edge = net.edges.get(edge)?;
                if edge.modality() == Modality::May {
                    labels.push(edge.label);
                }
                current = edge.from;
            }
            labels.reverse();
            return Some(labels);
        }
        for (position, edge) in net.edges.iter().enumerate() {
            if edge.from != state {
                continue;
            }
            let step = usize::from(edge.modality() == Modality::May);
            let total = here.saturating_add(step);
            if let Some(known) = cost.get_mut(edge.to)
                && total < *known
            {
                *known = total;
                if let Some(slot) = parent.get_mut(edge.to) {
                    *slot = Some(position);
                }
                if step == 0 {
                    queue.push_front(edge.to);
                } else {
                    queue.push_back(edge.to);
                }
            }
        }
    }
    None
}
