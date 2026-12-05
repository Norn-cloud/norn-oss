//! Size-Change Termination (Lee-Jones-Ben-Amram) and Fair Büchi Liveness.
//!
//! Provides two complementary progress/termination verifiers:
//! - [`check_size_change_termination`]: computes the exact transitive closure
//!   of size-change graphs (`Down` `<` and `DownEq` `<=` ranking-measure edges)
//!   and checks every idempotent self-loop `G; G == G` for a strict `i ->_↓ i`
//!   descent edge. Catches infinite retry, automation, and rule-cascade loops.
//! - [`check_fair_liveness`]: runs iterated non-recursive Tarjan SCC
//!   decomposition over reachable non-terminal states under strong fairness
//!   (compassion) on declared fair edges (timers / external responses).
//!   Distinguishes benign fair-exit retry loops from inescapable non-terminal
//!   livelock cycles and produces concrete fair lasso counterexamples
//!   (`prefix + cycle`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::{Lifecycle, LifecycleOutcome};

/// Hard cap on distinct size-change graphs generated during transitive closure
/// to keep Ring-0 WASM admission bounded.
pub const MAX_SIZE_CHANGE_CLOSURE: usize = 4_096;

// ---------------------------------------------------------------------------
// Size-Change Termination (Lee-Jones-Ben-Amram, POPL 2001)
// ---------------------------------------------------------------------------

/// Well-founded order relation between a source ranking measure and a target
/// ranking measure across one transition or call edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SizeChange {
    /// Strict decrease (`dst < src`) in a well-founded order.
    Down,
    /// Non-increase (`dst <= src`) in a well-founded order.
    DownEq,
}

impl SizeChange {
    /// Sequential composition of two size-change edges (`r1 ; r2`).
    #[must_use]
    pub const fn compose(self, other: Self) -> Self {
        match (self, other) {
            (Self::Down, Self::Down | Self::DownEq) | (Self::DownEq, Self::Down) => Self::Down,
            (Self::DownEq, Self::DownEq) => Self::DownEq,
        }
    }

    /// Combines two parallel paths between the same parameter pair, retaining
    /// the strictly stronger guarantee (`Down` over `DownEq`).
    #[must_use]
    pub const fn strengthen(self, other: Self) -> Self {
        match (self, other) {
            (Self::Down, Self::Down | Self::DownEq) | (Self::DownEq, Self::Down) => Self::Down,
            (Self::DownEq, Self::DownEq) => Self::DownEq,
        }
    }
}

/// One directed transition/call edge carrying parameter size-change arcs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeChangeGraph {
    /// Source node (state, rule, or flow step).
    pub from: String,
    /// Destination node.
    pub to: String,
    /// Human-readable edge/transition identifier for counterexample witnesses.
    pub label: String,
    /// Map `(src_param, dst_param) -> relation`.
    pub edges: BTreeMap<(usize, usize), SizeChange>,
}

impl SizeChangeGraph {
    /// Constructs a size-change graph from a slice of `(src_param, relation, dst_param)` triples.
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
                .and_modify(|existing| *existing = existing.strengthen(rel))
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

/// Verdict returned by [`check_size_change_termination`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminationVerdict {
    /// Every idempotent cycle strictly decreases at least one well-founded
    /// ranking measure: no infinite transition chain is possible.
    Terminating {
        /// Total distinct graphs in the transitive closure.
        closure_size: usize,
    },
    /// Found an idempotent self-loop `G: node -> node` (`G; G == G`) lacking
    /// any strict `i ->_↓ i` descent edge.
    NonTerminating {
        /// Node on the potentially non-terminating cycle.
        node: String,
        /// Sequence of transition/call labels forming the idempotent cycle.
        witness_cycle: Vec<String>,
        /// Composed size-change edges of the witnessing idempotent graph.
        idempotent_edges: BTreeMap<(usize, usize), SizeChange>,
    },
    /// Transitive closure hit [`MAX_SIZE_CHANGE_CLOSURE`] before stabilization
    /// (fails closed).
    BudgetExceeded {
        /// Maximum closure size permitted.
        limit: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ClosureKey {
    from: String,
    to: String,
    edges: BTreeMap<(usize, usize), SizeChange>,
}

/// Checks exact size-change termination (Lee-Jones-Ben-Amram criterion) over a
/// set of [`SizeChangeGraph`]s.
#[must_use]
pub fn check_size_change_termination(graphs: &[SizeChangeGraph]) -> TerminationVerdict {
    let mut closure: BTreeMap<ClosureKey, Vec<String>> = BTreeMap::new();
    let mut queue: VecDeque<ClosureKey> = VecDeque::new();

    for graph in graphs {
        let key = ClosureKey {
            from: graph.from.clone(),
            to: graph.to.clone(),
            edges: graph.edges.clone(),
        };
        if !closure.contains_key(&key) {
            if closure.len() >= MAX_SIZE_CHANGE_CLOSURE {
                return TerminationVerdict::BudgetExceeded {
                    limit: MAX_SIZE_CHANGE_CLOSURE,
                };
            }
            closure.insert(key.clone(), vec![graph.label.clone()]);
            queue.push_back(key);
        }
    }

    // Index base graphs by source node so each expansion composes `cur ; base`.
    let mut base_by_from: BTreeMap<&str, Vec<&SizeChangeGraph>> = BTreeMap::new();
    for graph in graphs {
        base_by_from
            .entry(graph.from.as_str())
            .or_default()
            .push(graph);
    }

    while let Some(cur) = queue.pop_front() {
        let Some(cur_witness) = closure.get(&cur).cloned() else {
            continue;
        };
        let Some(nexts) = base_by_from.get(cur.to.as_str()) else {
            continue;
        };
        for next in nexts {
            let composed_edges = compose_edges(&cur.edges, &next.edges);
            let composed_key = ClosureKey {
                from: cur.from.clone(),
                to: next.to.clone(),
                edges: composed_edges,
            };
            if !closure.contains_key(&composed_key) {
                if closure.len() >= MAX_SIZE_CHANGE_CLOSURE {
                    return TerminationVerdict::BudgetExceeded {
                        limit: MAX_SIZE_CHANGE_CLOSURE,
                    };
                }
                let mut witness = cur_witness.clone();
                witness.push(next.label.clone());
                closure.insert(composed_key.clone(), witness);
                queue.push_back(composed_key);
            }
        }
    }

    for (key, witness) in &closure {
        if key.from == key.to {
            let squared = compose_edges(&key.edges, &key.edges);
            if squared == key.edges && !has_strict_self_descent(&key.edges) {
                return TerminationVerdict::NonTerminating {
                    node: key.from.clone(),
                    witness_cycle: witness.clone(),
                    idempotent_edges: key.edges.clone(),
                };
            }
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
        for (&(mid2, dst), &r2) in second {
            if mid == mid2 {
                let combined = r1.compose(r2);
                out.entry((src, dst))
                    .and_modify(|existing| *existing = existing.strengthen(combined))
                    .or_insert(combined);
            }
        }
    }
    out
}

fn has_strict_self_descent(edges: &BTreeMap<(usize, usize), SizeChange>) -> bool {
    edges
        .iter()
        .any(|(&(src, dst), &rel)| src == dst && rel == SizeChange::Down)
}

// ---------------------------------------------------------------------------
// Fair Büchi Liveness (Strong Fairness / Compassion via Iterated Tarjan SCC)
// ---------------------------------------------------------------------------

/// One directed transition edge in a [`LivenessGraph`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LivenessEdge {
    /// Transition identifier.
    pub id: String,
    /// Source state.
    pub from: String,
    /// Destination state.
    pub to: String,
    /// Whether strong fairness applies to this edge (e.g. a timer deadline or
    /// fair external `perform` response): if `from` is visited infinitely
    /// often, this edge must be taken infinitely often.
    pub is_fair: bool,
}

/// Directed state graph with terminal/accepting states and strong-fairness
/// annotations for [`check_fair_liveness`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LivenessGraph {
    /// Declared state universe.
    pub states: BTreeSet<String>,
    /// Initial states.
    pub initial: BTreeSet<String>,
    /// Terminal or resting ending states (good progress targets).
    pub terminal: BTreeSet<String>,
    /// Directed transitions with fairness flags.
    pub edges: Vec<LivenessEdge>,
}

impl LivenessGraph {
    /// Lowers a declared [`norn_ir::Lifecycle`] into a [`LivenessGraph`].
    ///
    /// Timer and external-event triggered transitions are marked `is_fair = true`;
    /// terminal states and declared `resting` endings form the target ending set.
    #[must_use]
    pub fn from_lifecycle(lifecycle: &Lifecycle) -> Self {
        let mut states = BTreeSet::new();
        states.extend(lifecycle.initial.iter().cloned());
        states.extend(lifecycle.terminal.iter().cloned());
        let mut terminal: BTreeSet<String> = lifecycle.terminal.iter().cloned().collect();
        for ending in &lifecycle.endings {
            states.insert(ending.state.clone());
            if ending.outcome == LifecycleOutcome::Resting {
                terminal.insert(ending.state.clone());
            }
        }
        let mut edges = Vec::new();
        for tr in &lifecycle.transitions {
            let is_fair = tr.trigger.is_some();
            states.insert(tr.to.clone());
            for from in &tr.from {
                states.insert(from.clone());
                edges.push(LivenessEdge {
                    id: tr.id.0.clone(),
                    from: from.clone(),
                    to: tr.to.clone(),
                    is_fair,
                });
            }
        }
        Self {
            states,
            initial: lifecycle.initial.iter().cloned().collect(),
            terminal,
            edges,
        }
    }
}

/// One step in a lasso counterexample (`prefix` or `cycle`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LassoStep {
    /// Transition id taken at this step.
    pub edge_id: String,
    /// Source state.
    pub from: String,
    /// Target state.
    pub to: String,
}

/// Concrete strongly-fair non-terminal livelock lasso (`prefix` from an initial
/// state into `scc_states`, followed by a closed `cycle` inside `scc_states`
/// that traverses every internal fair edge and never visits a terminal state).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FairLivelockLasso {
    /// States in the inescapable fair non-terminal SCC (sorted).
    pub scc_states: Vec<String>,
    /// Finite path from an initial state into the cycle's entry state.
    pub prefix: Vec<LassoStep>,
    /// Non-empty closed walk inside `scc_states` returning to the entry state.
    pub cycle: Vec<LassoStep>,
}

/// Verdict returned by [`check_fair_liveness`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LivenessVerdict {
    /// Under strong fairness on declared fair edges, no reachable non-terminal
    /// cycle can loop forever without reaching a terminal state.
    Live {
        /// Number of non-terminal SCCs broken solely because a fair edge exits
        /// the component.
        fairly_broken_cycles: usize,
    },
    /// At least one reachable non-terminal SCC can loop forever even under
    /// strong fairness.
    Livelock {
        /// Concrete fair lasso counterexamples (one per maximal inescapable
        /// non-terminal SCC).
        lassos: Vec<FairLivelockLasso>,
        /// Number of other non-terminal cycles broken by fair exits.
        fairly_broken_cycles: usize,
    },
}

/// Checks strong-fairness Büchi liveness on `graph` using iterated Tarjan SCC
/// decomposition.
#[must_use]
pub fn check_fair_liveness(graph: &LivenessGraph) -> LivenessVerdict {
    let mut edges = graph.edges.clone();
    edges.sort();
    edges.dedup();

    let reachable = reachable_states(graph, &edges);
    let non_terminal: BTreeSet<String> = reachable
        .iter()
        .filter(|s| !graph.terminal.contains(*s))
        .cloned()
        .collect();

    let mut livelock_sccs: Vec<BTreeSet<String>> = Vec::new();
    let mut fairly_broken_cycles = 0_usize;
    let mut worklist: VecDeque<BTreeSet<String>> = VecDeque::new();
    if !non_terminal.is_empty() {
        worklist.push_back(non_terminal);
    }

    while let Some(region) = worklist.pop_front() {
        let sccs = tarjan_sccs(&region, &edges);
        for scc in sccs {
            if !is_nontrivial_scc(&scc, &edges) {
                continue;
            }
            // Under strong fairness, any state with a fair edge leaving `scc`
            // cannot be visited infinitely often while remaining in `scc`.
            let escaping: BTreeSet<String> = edges
                .iter()
                .filter(|e| e.is_fair && scc.contains(&e.from) && !scc.contains(&e.to))
                .map(|e| e.from.clone())
                .collect();

            if escaping.is_empty() {
                livelock_sccs.push(scc);
            } else {
                fairly_broken_cycles = fairly_broken_cycles.saturating_add(1);
                let remainder: BTreeSet<String> =
                    scc.into_iter().filter(|s| !escaping.contains(s)).collect();
                if !remainder.is_empty() {
                    worklist.push_back(remainder);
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
        .map(|scc| build_fair_lasso(graph, &edges, &scc))
        .collect();
    LivenessVerdict::Livelock {
        lassos,
        fairly_broken_cycles,
    }
}

fn reachable_states(graph: &LivenessGraph, edges: &[LivenessEdge]) -> BTreeSet<String> {
    let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in edges {
        adj.entry(edge.from.as_str())
            .or_default()
            .push(edge.to.as_str());
    }
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    for init in &graph.initial {
        if graph.states.contains(init) && visited.insert(init.clone()) {
            queue.push_back(init.clone());
        }
    }
    while let Some(cur) = queue.pop_front() {
        if let Some(nexts) = adj.get(cur.as_str()) {
            for &nxt in nexts {
                if graph.states.contains(nxt) && visited.insert(nxt.to_owned()) {
                    queue.push_back(nxt.to_owned());
                }
            }
        }
    }
    visited
}

fn is_nontrivial_scc(scc: &BTreeSet<String>, edges: &[LivenessEdge]) -> bool {
    if scc.len() > 1 {
        return true;
    }
    let Some(single) = scc.iter().next() else {
        return false;
    };
    edges.iter().any(|e| e.from == *single && e.to == *single)
}

/// Iterative (non-recursive) Tarjan SCC algorithm on the subgraph induced by
/// `nodes`.
fn tarjan_sccs(nodes: &BTreeSet<String>, edges: &[LivenessEdge]) -> Vec<BTreeSet<String>> {
    let node_list: Vec<&String> = nodes.iter().collect();
    let id_of: BTreeMap<&str, usize> = node_list
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i))
        .collect();

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); node_list.len()];
    for edge in edges {
        if let (Some(&u), Some(&v)) = (id_of.get(edge.from.as_str()), id_of.get(edge.to.as_str()))
            && let Some(list) = adj.get_mut(u)
        {
            list.push(v);
        }
    }
    for list in &mut adj {
        list.sort_unstable();
        list.dedup();
    }

    let mut state = TarjanState::new(node_list.len());
    for root in 0..node_list.len() {
        if state.index.get(root).copied().flatten().is_none() {
            state.visit(root, &adj);
        }
    }

    state
        .sccs
        .into_iter()
        .map(|comp| {
            comp.into_iter()
                .filter_map(|idx| node_list.get(idx).map(|s| (*s).clone()))
                .collect()
        })
        .collect()
}

struct TarjanState {
    next_index: usize,
    index: Vec<Option<usize>>,
    lowlink: Vec<usize>,
    on_stack: Vec<bool>,
    tarjan_stack: Vec<usize>,
    sccs: Vec<Vec<usize>>,
}

impl TarjanState {
    fn new(n: usize) -> Self {
        Self {
            next_index: 0,
            index: vec![None; n],
            lowlink: vec![0; n],
            on_stack: vec![false; n],
            tarjan_stack: Vec::new(),
            sccs: Vec::new(),
        }
    }

    fn visit(&mut self, root: usize, adj: &[Vec<usize>]) {
        let mut frames: Vec<(usize, usize)> = Vec::new();
        self.enter(root);
        frames.push((root, 0));

        while let Some((u, edge_pos)) = frames.last_mut() {
            let u_val = *u;
            let next_target = adj.get(u_val).and_then(|list| list.get(*edge_pos)).copied();
            if let Some(w) = next_target {
                *edge_pos = edge_pos.saturating_add(1);
                if self.index.get(w).copied().flatten().is_none() {
                    self.enter(w);
                    frames.push((w, 0));
                } else if self.on_stack.get(w).copied().unwrap_or(false)
                    && let Some(w_idx) = self.index.get(w).copied().flatten()
                    && let Some(u_low) = self.lowlink.get_mut(u_val)
                {
                    *u_low = (*u_low).min(w_idx);
                }
            } else {
                let _ = frames.pop();
                let u_idx = self.index.get(u_val).copied().flatten().unwrap_or(0);
                let u_low = self.lowlink.get(u_val).copied().unwrap_or(0);
                if u_low == u_idx {
                    let mut comp = Vec::new();
                    while let Some(member) = self.tarjan_stack.pop() {
                        if let Some(slot) = self.on_stack.get_mut(member) {
                            *slot = false;
                        }
                        comp.push(member);
                        if member == u_val {
                            break;
                        }
                    }
                    self.sccs.push(comp);
                }
                if let Some(&(parent, _)) = frames.last()
                    && let Some(p_low) = self.lowlink.get_mut(parent)
                {
                    *p_low = (*p_low).min(u_low);
                }
            }
        }
    }

    fn enter(&mut self, u: usize) {
        let idx = self.next_index;
        self.next_index = self.next_index.saturating_add(1);
        if let Some(slot) = self.index.get_mut(u) {
            *slot = Some(idx);
        }
        if let Some(slot) = self.lowlink.get_mut(u) {
            *slot = idx;
        }
        if let Some(slot) = self.on_stack.get_mut(u) {
            *slot = true;
        }
        self.tarjan_stack.push(u);
    }
}

fn build_fair_lasso(
    graph: &LivenessGraph,
    edges: &[LivenessEdge],
    scc: &BTreeSet<String>,
) -> FairLivelockLasso {
    let (entry, prefix) = shortest_prefix_to_scc(graph, edges, scc);
    let cycle = covering_cycle_in_scc(&entry, scc, edges);
    FairLivelockLasso {
        scc_states: scc.iter().cloned().collect(),
        prefix,
        cycle,
    }
}

fn shortest_prefix_to_scc(
    graph: &LivenessGraph,
    edges: &[LivenessEdge],
    scc: &BTreeSet<String>,
) -> (String, Vec<LassoStep>) {
    let mut adj: BTreeMap<&str, Vec<&LivenessEdge>> = BTreeMap::new();
    for edge in edges {
        adj.entry(edge.from.as_str()).or_default().push(edge);
    }
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut parent: BTreeMap<String, LassoStep> = BTreeMap::new();
    let mut queue = VecDeque::new();

    for init in &graph.initial {
        if scc.contains(init) {
            return (init.clone(), Vec::new());
        }
        if graph.states.contains(init) && visited.insert(init.clone()) {
            queue.push_back(init.clone());
        }
    }

    while let Some(cur) = queue.pop_front() {
        if let Some(outgoing) = adj.get(cur.as_str()) {
            for edge in outgoing {
                if !visited.insert(edge.to.clone()) {
                    continue;
                }
                parent.insert(
                    edge.to.clone(),
                    LassoStep {
                        edge_id: edge.id.clone(),
                        from: edge.from.clone(),
                        to: edge.to.clone(),
                    },
                );
                if scc.contains(&edge.to) {
                    return (edge.to.clone(), reconstruct_path(&edge.to, &parent));
                }
                queue.push_back(edge.to.clone());
            }
        }
    }

    let fallback = scc.iter().next().cloned().unwrap_or_default();
    (fallback, Vec::new())
}

fn covering_cycle_in_scc(
    entry: &str,
    scc: &BTreeSet<String>,
    edges: &[LivenessEdge],
) -> Vec<LassoStep> {
    let internal_edges: Vec<&LivenessEdge> = edges
        .iter()
        .filter(|e| scc.contains(&e.from) && scc.contains(&e.to))
        .collect();

    let mut cycle = Vec::new();
    let mut cur = entry.to_owned();

    // Traverse every internal fair edge so the lasso witness explicitly
    // satisfies strong fairness inside the livelock SCC.
    for edge in internal_edges.iter().filter(|e| e.is_fair) {
        if cur != edge.from {
            cycle.extend(shortest_internal_path(&cur, &edge.from, &internal_edges));
        }
        cycle.push(LassoStep {
            edge_id: edge.id.clone(),
            from: edge.from.clone(),
            to: edge.to.clone(),
        });
        cur.clone_from(&edge.to);
    }

    // If no fair internal edges exist, take one outgoing internal step from entry.
    if cycle.is_empty()
        && let Some(first) = internal_edges.iter().find(|e| e.from == cur)
    {
        cycle.push(LassoStep {
            edge_id: first.id.clone(),
            from: first.from.clone(),
            to: first.to.clone(),
        });
        cur.clone_from(&first.to);
    }

    if cur != entry {
        cycle.extend(shortest_internal_path(&cur, entry, &internal_edges));
    }
    cycle
}

fn shortest_internal_path(
    start: &str,
    goal: &str,
    internal_edges: &[&LivenessEdge],
) -> Vec<LassoStep> {
    if start == goal {
        return Vec::new();
    }
    let mut adj: BTreeMap<&str, Vec<&LivenessEdge>> = BTreeMap::new();
    for &edge in internal_edges {
        adj.entry(edge.from.as_str()).or_default().push(edge);
    }
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut parent: BTreeMap<String, LassoStep> = BTreeMap::new();
    let mut queue = VecDeque::new();
    visited.insert(start.to_owned());
    queue.push_back(start.to_owned());

    while let Some(cur) = queue.pop_front() {
        if let Some(outgoing) = adj.get(cur.as_str()) {
            for &edge in outgoing {
                if !visited.insert(edge.to.clone()) {
                    continue;
                }
                parent.insert(
                    edge.to.clone(),
                    LassoStep {
                        edge_id: edge.id.clone(),
                        from: edge.from.clone(),
                        to: edge.to.clone(),
                    },
                );
                if edge.to == goal {
                    return reconstruct_path(goal, &parent);
                }
                queue.push_back(edge.to.clone());
            }
        }
    }
    Vec::new()
}

fn reconstruct_path(goal: &str, parent: &BTreeMap<String, LassoStep>) -> Vec<LassoStep> {
    let mut rev = Vec::new();
    let mut cur = goal;
    let mut guard = 0_usize;
    let limit = parent.len().saturating_add(1);
    while let Some(step) = parent.get(cur) {
        rev.push(step.clone());
        cur = step.from.as_str();
        guard = guard.saturating_add(1);
        if guard > limit {
            break;
        }
    }
    rev.reverse();
    rev
}
