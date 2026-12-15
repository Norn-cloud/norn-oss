//! Size-Change Termination (Lee-Jones-Ben-Amram) and Fair Büchi Liveness.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::{Lifecycle, LifecycleOutcome};

use super::{bfs_reachable, has_in, lifecycle_states};

pub const MAX_SIZE_CHANGE_CLOSURE: usize = 4_096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SizeChange {
    Down,
    DownEq,
}

impl SizeChange {
    #[must_use]
    pub const fn compose(self, other: Self) -> Self {
        match (self, other) {
            (Self::Down, Self::Down | Self::DownEq) | (Self::DownEq, Self::Down) => Self::Down,
            (Self::DownEq, Self::DownEq) => Self::DownEq,
        }
    }

    #[must_use]
    pub const fn strengthen(self, other: Self) -> Self {
        self.compose(other)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeChangeGraph {
    pub from: String,
    pub to: String,
    pub label: String,
    pub edges: BTreeMap<(usize, usize), SizeChange>,
}

impl SizeChangeGraph {
    #[must_use]
    pub fn new(
        from: impl Into<String>,
        to: impl Into<String>,
        label: impl Into<String>,
        arcs: &[(usize, SizeChange, usize)],
    ) -> Self {
        let mut edges: BTreeMap<(usize, usize), SizeChange> = BTreeMap::new();
        for &(src, rel, dst) in arcs {
            edges
                .entry((src, dst))
                .and_modify(|e| *e = e.strengthen(rel))
                .or_insert(rel);
        }
        Self {
            from: from.into(),
            to: to.into(),
            label: label.into(),
            edges,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminationVerdict {
    Terminating {
        closure_size: usize,
    },
    NonTerminating {
        node: String,
        witness_cycle: Vec<String>,
        idempotent_edges: BTreeMap<(usize, usize), SizeChange>,
    },
    BudgetExceeded {
        limit: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ClosureKey {
    from: String,
    to: String,
    edges: BTreeMap<(usize, usize), SizeChange>,
}

fn push_closure(
    closure: &mut BTreeMap<ClosureKey, Vec<String>>,
    queue: &mut VecDeque<ClosureKey>,
    key: ClosureKey,
    witness: Vec<String>,
) -> bool {
    if closure.contains_key(&key) {
        return true;
    }
    if closure.len() >= MAX_SIZE_CHANGE_CLOSURE {
        return false;
    }
    closure.insert(key.clone(), witness);
    queue.push_back(key);
    true
}

#[must_use]
pub fn check_size_change_termination(graphs: &[SizeChangeGraph]) -> TerminationVerdict {
    let (mut closure, mut queue) = (BTreeMap::<ClosureKey, Vec<String>>::new(), VecDeque::new());
    let mut by_from: BTreeMap<&str, Vec<&SizeChangeGraph>> = BTreeMap::new();
    for g in graphs {
        by_from.entry(g.from.as_str()).or_default().push(g);
        let key = ClosureKey {
            from: g.from.clone(),
            to: g.to.clone(),
            edges: g.edges.clone(),
        };
        if !push_closure(&mut closure, &mut queue, key, vec![g.label.clone()]) {
            return TerminationVerdict::BudgetExceeded {
                limit: MAX_SIZE_CHANGE_CLOSURE,
            };
        }
    }
    while let Some(cur) = queue.pop_front() {
        let (Some(cw), Some(nexts)) = (closure.get(&cur).cloned(), by_from.get(cur.to.as_str()))
        else {
            continue;
        };
        for next in nexts {
            let key = ClosureKey {
                from: cur.from.clone(),
                to: next.to.clone(),
                edges: compose_edges(&cur.edges, &next.edges),
            };
            let mut w = cw.clone();
            w.push(next.label.clone());
            if !push_closure(&mut closure, &mut queue, key, w) {
                return TerminationVerdict::BudgetExceeded {
                    limit: MAX_SIZE_CHANGE_CLOSURE,
                };
            }
        }
    }
    for (key, witness) in &closure {
        if key.from == key.to
            && compose_edges(&key.edges, &key.edges) == key.edges
            && !key
                .edges
                .iter()
                .any(|(&(s, d), &r)| s == d && r == SizeChange::Down)
        {
            return TerminationVerdict::NonTerminating {
                node: key.from.clone(),
                witness_cycle: witness.clone(),
                idempotent_edges: key.edges.clone(),
            };
        }
    }
    TerminationVerdict::Terminating {
        closure_size: closure.len(),
    }
}

fn compose_edges(
    first: &BTreeMap<(usize, usize), SizeChange>,
    second: &BTreeMap<(usize, usize), SizeChange>,
) -> BTreeMap<(usize, usize), SizeChange> {
    let mut out: BTreeMap<(usize, usize), SizeChange> = BTreeMap::new();
    for (&(src, mid), &r1) in first {
        for (&(_, dst), &r2) in second.range((mid, 0)..=(mid, usize::MAX)) {
            let combined = r1.compose(r2);
            out.entry((src, dst))
                .and_modify(|e| *e = e.strengthen(combined))
                .or_insert(combined);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LivenessEdge {
    pub id: String,
    pub from: String,
    pub to: String,
    pub is_fair: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LivenessGraph {
    pub states: BTreeSet<String>,
    pub initial: BTreeSet<String>,
    pub terminal: BTreeSet<String>,
    pub edges: Vec<LivenessEdge>,
}

impl LivenessGraph {
    #[must_use]
    pub fn from_lifecycle(lifecycle: &Lifecycle) -> Self {
        let mut terminal: BTreeSet<_> = lifecycle.terminal.iter().cloned().collect();
        terminal.extend(
            lifecycle
                .endings
                .iter()
                .filter(|e| e.outcome == LifecycleOutcome::Resting)
                .map(|e| e.state.clone()),
        );
        let mut edges = Vec::new();
        for tr in &lifecycle.transitions {
            for from in &tr.from {
                edges.push(LivenessEdge {
                    id: tr.id.0.clone(),
                    from: from.clone(),
                    to: tr.to.clone(),
                    is_fair: tr.trigger.is_some(),
                });
            }
        }
        Self {
            states: lifecycle_states(lifecycle, &[]),
            initial: lifecycle.initial.iter().cloned().collect(),
            terminal,
            edges,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LassoStep {
    pub edge_id: String,
    pub from: String,
    pub to: String,
}

impl LassoStep {
    fn from_edge(e: &LivenessEdge) -> Self {
        Self {
            edge_id: e.id.clone(),
            from: e.from.clone(),
            to: e.to.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FairLivelockLasso {
    pub scc_states: Vec<String>,
    pub prefix: Vec<LassoStep>,
    pub cycle: Vec<LassoStep>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LivenessVerdict {
    Live {
        fairly_broken_cycles: usize,
    },
    Livelock {
        lassos: Vec<FairLivelockLasso>,
        fairly_broken_cycles: usize,
    },
}

#[must_use]
pub fn check_fair_liveness(graph: &LivenessGraph) -> LivenessVerdict {
    let mut edges = graph.edges.clone();
    edges.sort();
    edges.dedup();
    let mut adj: BTreeMap<&str, Vec<&LivenessEdge>> = BTreeMap::new();
    for edge in &edges {
        adj.entry(edge.from.as_str()).or_default().push(edge);
    }
    let reachable = bfs_reachable(
        &graph.states,
        graph.initial.iter().map(String::as_str),
        |cur| {
            adj.get(cur)
                .map_or_default(|list| list.iter().map(|e| e.to.as_str()).collect())
        },
    );
    let non_terminal: BTreeSet<_> = reachable
        .into_iter()
        .filter(|s| !has_in(&graph.terminal, s))
        .collect();
    let (mut livelock_sccs, mut fairly_broken_cycles, mut worklist) =
        (Vec::new(), 0_usize, VecDeque::new());
    if !non_terminal.is_empty() {
        worklist.push_back(non_terminal);
    }
    while let Some(region) = worklist.pop_front() {
        for scc in tarjan_sccs(&region, &edges) {
            if !is_nontrivial_scc(&scc, &edges) {
                continue;
            }
            let escaping: BTreeSet<_> = edges
                .iter()
                .filter(|e| e.is_fair && has_in(&scc, &e.from) && !has_in(&scc, &e.to))
                .map(|e| e.from.clone())
                .collect();
            if escaping.is_empty() {
                livelock_sccs.push(scc);
            } else {
                fairly_broken_cycles = fairly_broken_cycles.saturating_add(1);
                let rem: BTreeSet<_> = scc.into_iter().filter(|s| !has_in(&escaping, s)).collect();
                if !rem.is_empty() {
                    worklist.push_back(rem);
                }
            }
        }
    }
    if livelock_sccs.is_empty() {
        return LivenessVerdict::Live {
            fairly_broken_cycles,
        };
    }
    livelock_sccs.sort();
    let lassos = livelock_sccs
        .into_iter()
        .map(|scc| {
            let (entry, prefix) = bfs_lasso_path(
                graph
                    .initial
                    .iter()
                    .filter(|s| has_in(&graph.states, *s))
                    .map(String::as_str),
                &adj,
                |s| has_in(&scc, s),
            )
            .unwrap_or_else(|| (scc.iter().next().cloned().unwrap_or_default(), Vec::new()));
            let cycle = covering_cycle_in_scc(&entry, &scc, &edges);
            FairLivelockLasso {
                scc_states: scc.into_iter().collect(),
                prefix,
                cycle,
            }
        })
        .collect();
    LivenessVerdict::Livelock {
        lassos,
        fairly_broken_cycles,
    }
}

fn is_nontrivial_scc(scc: &BTreeSet<String>, edges: &[LivenessEdge]) -> bool {
    scc.len() > 1
        || scc
            .iter()
            .next()
            .is_some_and(|s| edges.iter().any(|e| e.from == *s && e.to == *s))
}

fn tarjan_sccs(nodes: &BTreeSet<String>, edges: &[LivenessEdge]) -> Vec<BTreeSet<String>> {
    let list: Vec<_> = nodes.iter().collect();
    let id_of: BTreeMap<_, _> = list
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i))
        .collect();
    let mut adj_sets = vec![BTreeSet::new(); list.len()];
    for e in edges {
        if let (Some(&u), Some(&v)) = (id_of.get(e.from.as_str()), id_of.get(e.to.as_str()))
            && let Some(set) = adj_sets.get_mut(u)
        {
            set.insert(v);
        }
    }
    let adj: Vec<Vec<_>> = adj_sets
        .into_iter()
        .map(|s| s.into_iter().collect())
        .collect();
    let mut st = Tarjan {
        next_idx: 0,
        index: vec![None; list.len()],
        low: vec![0; list.len()],
        on_stack: vec![false; list.len()],
        stack: Vec::new(),
        sccs: Vec::new(),
    };
    for root in 0..list.len() {
        if st.index.get(root).copied().flatten().is_none() {
            st.visit(root, &adj);
        }
    }
    st.sccs
        .into_iter()
        .map(|c| {
            c.into_iter()
                .filter_map(|i| list.get(i).map(|s| (*s).clone()))
                .collect()
        })
        .collect()
}

struct Tarjan {
    next_idx: usize,
    index: Vec<Option<usize>>,
    low: Vec<usize>,
    on_stack: Vec<bool>,
    stack: Vec<usize>,
    sccs: Vec<Vec<usize>>,
}

impl Tarjan {
    fn enter(&mut self, u: usize, frames: &mut Vec<(usize, usize)>) {
        if let Some(s) = self.index.get_mut(u) {
            *s = Some(self.next_idx);
        }
        if let Some(s) = self.low.get_mut(u) {
            *s = self.next_idx;
        }
        if let Some(s) = self.on_stack.get_mut(u) {
            *s = true;
        }
        self.next_idx = self.next_idx.saturating_add(1);
        self.stack.push(u);
        frames.push((u, 0));
    }

    fn visit(&mut self, root: usize, adj: &[Vec<usize>]) {
        let mut frames = Vec::new();
        self.enter(root, &mut frames);
        while let Some((u, ep)) = frames.last_mut() {
            let u = *u;
            if let Some(&w) = adj.get(u).and_then(|l| l.get(*ep)) {
                *ep = ep.saturating_add(1);
                if self.index.get(w).copied().flatten().is_none() {
                    self.enter(w, &mut frames);
                } else if self.on_stack.get(w).copied().unwrap_or(false)
                    && let (Some(wi), Some(ul)) =
                        (self.index.get(w).copied().flatten(), self.low.get_mut(u))
                {
                    *ul = (*ul).min(wi);
                }
            } else {
                let _ = frames.pop();
                let (ui, ul) = (
                    self.index.get(u).copied().flatten().unwrap_or(0),
                    self.low.get(u).copied().unwrap_or(0),
                );
                if ul == ui {
                    let mut comp = Vec::new();
                    while let Some(m) = self.stack.pop() {
                        if let Some(s) = self.on_stack.get_mut(m) {
                            *s = false;
                        }
                        comp.push(m);
                        if m == u {
                            break;
                        }
                    }
                    self.sccs.push(comp);
                }
                if let Some(&(p, _)) = frames.last()
                    && let Some(pl) = self.low.get_mut(p)
                {
                    *pl = (*pl).min(ul);
                }
            }
        }
    }
}

fn covering_cycle_in_scc(
    entry: &str,
    scc: &BTreeSet<String>,
    edges: &[LivenessEdge],
) -> Vec<LassoStep> {
    let internal: Vec<_> = edges
        .iter()
        .filter(|e| has_in(scc, &e.from) && has_in(scc, &e.to))
        .collect();
    let mut adj: BTreeMap<&str, Vec<&LivenessEdge>> = BTreeMap::new();
    for &e in &internal {
        adj.entry(e.from.as_str()).or_default().push(e);
    }
    let (mut cycle, mut cur) = (Vec::new(), entry.to_owned());
    for &edge in internal.iter().filter(|e| e.is_fair) {
        if cur != edge.from
            && let Some((_, path)) = bfs_lasso_path([cur.as_str()], &adj, |s| s == edge.from)
        {
            cycle.extend(path);
        }
        cycle.push(LassoStep::from_edge(edge));
        cur.clone_from(&edge.to);
    }
    if cycle.is_empty()
        && let Some(&first) = adj.get(cur.as_str()).and_then(|l| l.first())
    {
        cycle.push(LassoStep::from_edge(first));
        cur.clone_from(&first.to);
    }
    if cur != entry
        && let Some((_, path)) = bfs_lasso_path([cur.as_str()], &adj, |s| s == entry)
    {
        cycle.extend(path);
    }
    cycle
}

fn bfs_lasso_path<'a>(
    starts: impl IntoIterator<Item = &'a str>,
    adj: &BTreeMap<&'a str, Vec<&'a LivenessEdge>>,
    is_goal: impl Fn(&str) -> bool,
) -> Option<(String, Vec<LassoStep>)> {
    let (mut visited, mut parent, mut queue) = (
        BTreeSet::new(),
        BTreeMap::<&str, &LivenessEdge>::new(),
        VecDeque::new(),
    );
    for start in starts {
        if is_goal(start) {
            return Some((start.to_owned(), Vec::new()));
        }
        if visited.insert(start) {
            queue.push_back(start);
        }
    }
    while let Some(cur) = queue.pop_front() {
        for &edge in adj.get(cur).into_iter().flatten() {
            if !visited.insert(edge.to.as_str()) {
                continue;
            }
            parent.insert(edge.to.as_str(), edge);
            if is_goal(&edge.to) {
                let (mut rev, mut node, limit) =
                    (Vec::new(), edge.to.as_str(), parent.len().saturating_add(1));
                while let Some(&step) = parent.get(node) {
                    rev.push(LassoStep::from_edge(step));
                    node = step.from.as_str();
                    if rev.len() > limit {
                        break;
                    }
                }
                rev.reverse();
                return Some((edge.to.clone(), rev));
            }
            queue.push_back(edge.to.as_str());
        }
    }
    None
}
