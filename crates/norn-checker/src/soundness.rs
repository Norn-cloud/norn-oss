#![doc = " \"No dead ends\" (LIFE-SOUND-1): option to complete over a modal transition graph."]
#![doc = ""]
#![doc = " One core for both kinds of machine Norn checks: backend lifecycles"]
#![doc = " (`lifecycle_soundness`, `obligations/lifecycle/soundness`) and UI page statecharts"]
#![doc = " (UI-MACHINE-1). Each caller lowers its machine to a [`Net`], calls [`analyse`], and maps"]
#![doc = " the per-state [`StateVerdict`] to its own codes and pointers."]
#![doc = ""]
#![doc = " Workflow-net soundness's option to complete is the CTL property `AG EF ending`, which no"]
#![doc = " LTL tool can state, so it is computed here as two fixpoints, written"]
#![doc = " in the notation of the `// rule:` comments so they can move to `norn-datalog` unchanged:"]
#![doc = ""]
#![doc = " ```text"]
#![doc = " reach(S)    :- init(S)."]
#![doc = " reach(T)    :- reach(S), edge(S, _, T).               // may or must"]
#![doc = " exit(S)     :- ending(S)."]
#![doc = " exit(S)     :- must_edge(S, _, T), exit(T)."]
#![doc = " may_exit(S) :- ending(S)."]
#![doc = " may_exit(S) :- edge(S, _, T), may_exit(T)."]
#![doc = " stuck(S)    :- reach(S), not exit(S)."]
#![doc = " unknown(S)  :- stuck(S), may_exit(S).                  // an exit exists only along may edges"]
#![doc = " trap(S)     :- stuck(S), not may_exit(S)."]
#![doc = " deadlock(S) :- not final(S), not leaves(S).            // leaves: an edge to another state"]
#![doc = " ```"]
#![doc = ""]
#![doc = " `reach` over-approximates (may edges count), so no stuck state is missed; `exit`"]
#![doc = " under-approximates (only must edges discharge), so a state is never passed on an edge that"]
#![doc = " might be disabled. A state with an exit only along may edges is [`Completion::Unknown`],"]
#![doc = " never a pass. Everything is linear in the size of the net."]

use std::collections::VecDeque;

pub mod compose;

#[doc = " What reaching a state means for a run."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    #[doc = " A good final ending (a lifecycle's `completed` or unclassified terminal; a UI `terminal`)."]
    Good,
    #[doc = " A final ending after every dispatched effect was compensated."]
    Compensated,
    #[doc = " A final ending before any uncompensated effect."]
    Cancelled,
    #[doc = " A final ending with a visible breach and a remedy owed."]
    BreachedVisible,
    #[doc = " A state a run may rest in indefinitely; not final, so it still needs an exit"]
    #[doc = " (a perpetual object's resting state; a UI `idle` state)."]
    Resting,
}

impl Ending {
    #[doc = " Final endings need no exit; a resting one does."]
    #[must_use]
    pub const fn is_final(self) -> bool {
        !matches!(self, Self::Resting)
    }
}

#[doc = " Whether an edge is enabled for every concrete valuation the abstract state stands for"]
#[doc = " (`Must`) or only for some (`May`: a guard the analysis does not decide, an abstracted law)."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modality {
    #[doc = " Enabled in every valuation; discharges option to complete."]
    Must,
    #[doc = " Enabled in some valuation; counts for reachability only."]
    May,
}

#[doc = " One edge of a [`Net`]. Built only through [`NetEdge::unguarded`], [`NetEdge::guarded`] or"]
#[doc = " [`NetEdge::evaluated`]: a caller says what it knows about the edge's guard and the core"]
#[doc = " decides the modality, so a guard that may never be enabled can never discharge option to"]
#[doc = " complete."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetEdge {
    #[doc = " Source state index."]
    pub from: usize,
    #[doc = " Target state index."]
    pub to: usize,
    #[doc = " The caller's label for the edge (a transition index), echoed in witnesses."]
    pub label: usize,
    #[doc = " Driven by an input (a person, an external event, a server outcome) rather than time alone."]
    pub input: bool,
    modality: Modality,
}

impl NetEdge {
    #[doc = " An edge with no guard: enabled whenever its source state holds (must)."]
    #[must_use]
    pub const fn unguarded(from: usize, to: usize, label: usize, input: bool) -> Self {
        Self {
            from,
            to,
            label,
            input,
            modality: Modality::Must,
        }
    }

    #[doc = " An edge whose guard the caller has not decided (may): it counts for reachability, never"]
    #[doc = " for completion. This is the only constructor for a guarded edge over abstract states."]
    #[must_use]
    pub const fn guarded(from: usize, to: usize, label: usize, input: bool) -> Self {
        Self {
            from,
            to,
            label,
            input,
            modality: Modality::May,
        }
    }

    #[doc = " An edge of a graph over exact valuations whose guards and laws were evaluated true on"]
    #[doc = " this source valuation (the PROOF-LIFECYCLE-3 rows): must, because the evaluation is the"]
    #[doc = " proof that the guard is enabled there."]
    #[must_use]
    pub const fn evaluated(from: usize, to: usize, label: usize, input: bool) -> Self {
        Self {
            from,
            to,
            label,
            input,
            modality: Modality::Must,
        }
    }

    #[doc = " Must or may, as decided by the constructor."]
    #[must_use]
    pub const fn modality(&self) -> Modality {
        self.modality
    }
}

#[doc = " A finite machine: states `0..states`, initial states, endings and edges."]
#[derive(Debug, Clone, Default)]
pub struct Net {
    #[doc = " Number of states."]
    pub states: usize,
    #[doc = " Initial state indices."]
    pub initial: Vec<usize>,
    #[doc = " The ending of each state, if it is one (length `states`)."]
    pub endings: Vec<Option<Ending>>,
    #[doc = " Edges; a self-loop never counts as leaving its state."]
    pub edges: Vec<NetEdge>,
}

#[doc = " Whether some ending is reachable from a state."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    #[doc = " Along must edges: proved."]
    Must,
    #[doc = " Only along paths that use a may edge: Unknown, never a pass."]
    Unknown,
    #[doc = " Along no path at all: refuted."]
    None,
}

#[doc = " Whether a state is reachable from an initial state along any edge."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateReachability {
    #[doc = " No path from any initial state reaches this state."]
    Unreachable,
    #[doc = " At least one path from an initial state reaches this state."]
    Reachable,
}

#[doc = " Whether a non-final state has an outgoing transition to another state."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateExit {
    #[doc = " Final ending or has an outgoing edge to a different state."]
    HasExit,
    #[doc = " Not a final ending and no edge leaves it for another state (absorbing)."]
    Deadlock,
}

#[doc = " The verdict for one state."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateVerdict {
    #[doc = " Reachability from an initial state along any edge."]
    pub reachability: StateReachability,
    #[doc = " Whether the state is absorbing (deadlocked)."]
    pub exit: StateExit,
    #[doc = " Whether an ending is reachable from it."]
    pub completion: Completion,
}

impl StateVerdict {
    #[doc = " Reachable from an initial state along any edge."]
    #[must_use]
    pub const fn is_reachable(self) -> bool {
        matches!(self.reachability, StateReachability::Reachable)
    }

    #[doc = " Not a final ending and no edge leaves it for another state (absorbing)."]
    #[must_use]
    pub const fn is_deadlock(self) -> bool {
        matches!(self.exit, StateExit::Deadlock)
    }

    #[doc = " Reachable and refuted: a deadlock, or a trap (it has exits but no ending is reachable)."]
    #[must_use]
    pub const fn stuck(self) -> bool {
        self.is_reachable() && (self.is_deadlock() || matches!(self.completion, Completion::None))
    }
}

#[doc = " The analysis of a [`Net`]."]
#[derive(Debug, Clone)]
pub struct Verdict {
    #[doc = " One verdict per state, by index."]
    pub states: Vec<StateVerdict>,
}

fn closure(seeds: impl IntoIterator<Item = usize>, next: &[Vec<usize>]) -> Vec<bool> {
    adjacent_closure(seeds, next)
}

fn adjacent_closure(seeds: impl IntoIterator<Item = usize>, next: &[Vec<usize>]) -> Vec<bool> {
    let mut seen = vec![false; next.len()];
    let mut queue = VecDeque::new();
    for seed in seeds {
        if let Some(slot) = seen.get_mut(seed)
            && !*slot
        {
            *slot = true;
            queue.push_back(seed);
        }
    }
    while let Some(state) = queue.pop_front() {
        for &successor in next.get(state).into_iter().flatten() {
            if let Some(slot) = seen.get_mut(successor)
                && !*slot
            {
                *slot = true;
                queue.push_back(successor);
            }
        }
    }
    seen
}

fn adjacency(net: &Net, keep: impl Fn(&NetEdge) -> bool, backward: bool) -> Vec<Vec<usize>> {
    let mut successors = vec![Vec::new(); net.states];
    for edge in net.edges.iter().filter(|edge| keep(edge)) {
        let (from, to) = if backward {
            (edge.to, edge.from)
        } else {
            (edge.from, edge.to)
        };
        if let Some(list) = successors.get_mut(from)
            && to < net.states
        {
            list.push(to);
        }
    }
    successors
}

#[doc = " Option to complete, deadlock and reachability for every state of `net`."]
#[must_use]
pub fn analyse(net: &Net) -> Verdict {
    let endings = || {
        net.endings
            .iter()
            .enumerate()
            .filter(|(_, ending)| ending.is_some())
            .map(|(state, _)| state)
    };
    let reach = closure(
        net.initial.iter().copied(),
        &adjacency(net, |_| true, false),
    );
    let exit = closure(
        endings(),
        &adjacency(net, |edge| edge.modality() == Modality::Must, true),
    );
    let may_exit = closure(endings(), &adjacency(net, |_| true, true));
    let mut leaves = vec![false; net.states];
    for edge in &net.edges {
        if edge.from != edge.to
            && edge.to < net.states
            && let Some(slot) = leaves.get_mut(edge.from)
        {
            *slot = true;
        }
    }
    let states = (0..net.states)
        .map(|state| {
            let ending = net.endings.get(state).copied().flatten();
            StateVerdict {
                reachability: if reach.get(state).copied().unwrap_or(false) {
                    StateReachability::Reachable
                } else {
                    StateReachability::Unreachable
                },
                exit: if !ending.is_some_and(Ending::is_final)
                    && !leaves.get(state).copied().unwrap_or(false)
                {
                    StateExit::Deadlock
                } else {
                    StateExit::HasExit
                },
                completion: if exit.get(state).copied().unwrap_or(false) {
                    Completion::Must
                } else if may_exit.get(state).copied().unwrap_or(false) {
                    Completion::Unknown
                } else {
                    Completion::None
                },
            }
        })
        .collect();
    Verdict { states }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WitnessParent {
    Unseen,
    Initial,
    Edge(usize),
}

#[doc = " Build the full BFS shortest-path parent tree from `net.initial` in `O(V + E)`."]
#[doc = " Each reachable state stores `Initial` or `Edge(edge_index)` with declaration-order tie breaking."]
pub(crate) fn witness_parents(net: &Net) -> Vec<WitnessParent> {
    let mut outgoing: Vec<Vec<(usize, usize)>> = vec![Vec::new(); net.states];
    for (index, edge) in net.edges.iter().enumerate() {
        if let Some(list) = outgoing.get_mut(edge.from)
            && edge.to < net.states
        {
            list.push((index, edge.to));
        }
    }
    let mut parent = vec![WitnessParent::Unseen; net.states];
    let mut queue = VecDeque::new();
    for &state in &net.initial {
        if let Some(slot) = parent.get_mut(state)
            && *slot == WitnessParent::Unseen
        {
            *slot = WitnessParent::Initial;
            queue.push_back(state);
        }
    }
    while let Some(state) = queue.pop_front() {
        for &(index, to) in outgoing.get(state).into_iter().flatten() {
            if let Some(slot) = parent.get_mut(to)
                && *slot == WitnessParent::Unseen
            {
                *slot = WitnessParent::Edge(index);
                queue.push_back(to);
            }
        }
    }
    parent
}

pub(crate) fn reconstruct_witness(
    net: &Net,
    parent: &[WitnessParent],
    target: usize,
) -> Option<Vec<usize>> {
    if matches!(
        parent.get(target).copied(),
        None | Some(WitnessParent::Unseen)
    ) {
        return None;
    }
    let mut run = Vec::new();
    let mut current = target;
    while let Some(WitnessParent::Edge(edge)) = parent.get(current).copied() {
        run.push(edge);
        current = net.edges.get(edge)?.from;
    }
    run.reverse();
    Some(run)
}

#[doc = " A shortest run from an initial state to `target`, as edge indices into `net.edges`"]
#[doc = " (declaration order breaks ties). `None` when `target` is unreachable."]
#[must_use]
pub fn witness(net: &Net, target: usize) -> Option<Vec<usize>> {
    let mut outgoing: Vec<Vec<(usize, usize)>> = vec![Vec::new(); net.states];
    for (index, edge) in net.edges.iter().enumerate() {
        if let Some(list) = outgoing.get_mut(edge.from)
            && edge.to < net.states
        {
            list.push((index, edge.to));
        }
    }
    let mut parent = vec![WitnessParent::Unseen; net.states];
    let mut queue = VecDeque::new();
    for &state in &net.initial {
        if let Some(slot) = parent.get_mut(state)
            && *slot == WitnessParent::Unseen
        {
            *slot = WitnessParent::Initial;
            queue.push_back(state);
        }
    }
    while let Some(state) = queue.pop_front() {
        if state == target {
            return reconstruct_witness(net, &parent, target);
        }
        for &(index, to) in outgoing.get(state).into_iter().flatten() {
            if let Some(slot) = parent.get_mut(to)
                && *slot == WitnessParent::Unseen
            {
                *slot = WitnessParent::Edge(index);
                queue.push_back(to);
            }
        }
    }
    None
}

#[doc = " States on a cycle of edges no input drives (a loop that runs on time alone). A self-loop"]
#[doc = " is a cycle."]
#[must_use]
pub fn input_free_cycles(net: &Net) -> Vec<bool> {
    let timed = adjacency(net, |edge| !edge.input, false);
    let n = net.states;
    let mut on_cycle = vec![false; n];
    let mut index_of = vec![usize::MAX; n];
    let mut lowlink = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut tarjan_stack: Vec<usize> = Vec::new();
    let mut call_stack: Vec<(usize, usize)> = Vec::new();
    let mut next_index: usize = 0;

    for start in 0..n {
        if index_of.get(start).copied().unwrap_or(0) != usize::MAX {
            continue;
        }
        if let Some(slot) = index_of.get_mut(start) {
            *slot = next_index;
        }
        if let Some(slot) = lowlink.get_mut(start) {
            *slot = next_index;
        }
        next_index = next_index.saturating_add(1);
        tarjan_stack.push(start);
        if let Some(slot) = on_stack.get_mut(start) {
            *slot = true;
        }
        call_stack.push((start, 0));

        while let Some(&(u, edge_pos)) = call_stack.last() {
            let next_v = timed.get(u).and_then(|adj| adj.get(edge_pos)).copied();
            if let Some(v) = next_v {
                if let Some(top) = call_stack.last_mut() {
                    top.1 = edge_pos.saturating_add(1);
                }
                if v == u
                    && let Some(slot) = on_cycle.get_mut(u)
                {
                    *slot = true;
                }
                let v_index = index_of.get(v).copied().unwrap_or(0);
                if v_index == usize::MAX {
                    if let Some(slot) = index_of.get_mut(v) {
                        *slot = next_index;
                    }
                    if let Some(slot) = lowlink.get_mut(v) {
                        *slot = next_index;
                    }
                    next_index = next_index.saturating_add(1);
                    tarjan_stack.push(v);
                    if let Some(slot) = on_stack.get_mut(v) {
                        *slot = true;
                    }
                    call_stack.push((v, 0));
                } else if on_stack.get(v).copied().unwrap_or(false)
                    && let Some(slot) = lowlink.get_mut(u)
                {
                    *slot = (*slot).min(v_index);
                }
            } else {
                call_stack.pop();
                let u_low = lowlink.get(u).copied().unwrap_or(0);
                if let Some(&(p, _)) = call_stack.last()
                    && let Some(p_low) = lowlink.get_mut(p)
                {
                    *p_low = (*p_low).min(u_low);
                }
                let u_index = index_of.get(u).copied().unwrap_or(0);
                if u_low == u_index {
                    let mut members = Vec::new();
                    while let Some(w) = tarjan_stack.pop() {
                        if let Some(slot) = on_stack.get_mut(w) {
                            *slot = false;
                        }
                        members.push(w);
                        if w == u {
                            break;
                        }
                    }
                    if members.len() >= 2 {
                        for w in members {
                            if let Some(slot) = on_cycle.get_mut(w) {
                                *slot = true;
                            }
                        }
                    }
                }
            }
        }
    }
    on_cycle
}
