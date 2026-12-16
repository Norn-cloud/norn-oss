use std::collections::VecDeque;

pub mod compose;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    Good,
    Compensated,
    Cancelled,
    BreachedVisible,
    Resting,
}

impl Ending {
    #[must_use]
    pub const fn is_final(self) -> bool {
        !matches!(self, Self::Resting)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modality {
    Must,
    May,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetEdge {
    pub from: usize,
    pub to: usize,
    pub label: usize,
    pub input: bool,
    modality: Modality,
}

impl NetEdge {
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

    #[must_use]
    pub const fn modality(&self) -> Modality {
        self.modality
    }
}

#[derive(Debug, Clone, Default)]
pub struct Net {
    pub states: usize,
    pub initial: Vec<usize>,
    pub endings: Vec<Option<Ending>>,
    pub edges: Vec<NetEdge>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    Must,
    Unknown,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateReachability {
    Unreachable,
    Reachable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateExit {
    HasExit,
    Deadlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateVerdict {
    pub reachability: StateReachability,
    pub exit: StateExit,
    pub completion: Completion,
}

impl StateVerdict {
    #[must_use]
    pub const fn is_reachable(self) -> bool {
        matches!(self.reachability, StateReachability::Reachable)
    }

    #[must_use]
    pub const fn is_deadlock(self) -> bool {
        matches!(self.exit, StateExit::Deadlock)
    }

    #[must_use]
    pub const fn stuck(self) -> bool {
        self.is_reachable() && (self.is_deadlock() || matches!(self.completion, Completion::None))
    }
}

#[derive(Debug, Clone)]
pub struct Verdict {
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
