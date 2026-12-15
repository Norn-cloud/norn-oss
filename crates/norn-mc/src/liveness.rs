//! Bounded liveness: every linear claim, once live, is eventually consumed.
//!
//! For each linear claim the explored graph is restricted to the states where
//! it is still undischarged, and split into strongly connected components
//! (iterative Tarjan). A non-trivial component is a starvation witness when
//! it admits a fair cycle:
//!
//! - no fairness: any cycle;
//! - weak fairness: every step enabled in all of its states is taken inside
//!   it (a cycle through every state then keeps every such step taken);
//! - strong fairness: every step enabled in any of its states is taken
//!   inside it; otherwise the states enabling a starved step are removed and
//!   the rest is split again.
//!
//! The witness is a lasso: the shortest explored path to the component's
//! shallowest state, then a cycle through it. Every edge is a real step, so a
//! lasso found in a partly explored graph is still a real counterexample.

use std::collections::VecDeque;

use norn_ir::v2::claims::ClaimRef;

use crate::bitset::BitSet;
use crate::explore::{Compiled, Graph, Hop};
use crate::model::{FairnessMode, McError};
use crate::state::undischarged;
use crate::trace::{CounterexampleTrace, Property, ViolationKind, hops_trace};

struct Scc {
    min_node: usize,
    len: usize,
    nodes: BitSet,
}

struct Tarjan<'g> {
    graph: &'g Graph,
    nodes: &'g BitSet,
    index: Vec<usize>,
    low: Vec<usize>,
    next_id: usize,
    stack: Vec<usize>,
    on_stack: BitSet,
    found: Vec<Scc>,
}

impl Tarjan<'_> {
    fn open(&mut self, node: usize) {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        if let Some(slot) = self.index.get_mut(node) {
            *slot = id;
        }
        if let Some(slot) = self.low.get_mut(node) {
            *slot = id;
        }
        self.stack.push(node);
        self.on_stack.insert(node);
    }

    fn lower(&mut self, node: usize, to: usize) {
        if let Some(low) = self.low.get_mut(node) {
            *low = (*low).min(to);
        }
    }

    fn close(&mut self, node: usize) {
        let mut nodes = BitSet::empty();
        let mut min_node = usize::MAX;
        let mut len = 0_usize;
        while let Some(top) = self.stack.pop() {
            self.on_stack.remove(top);
            nodes.insert(top);
            min_node = min_node.min(top);
            len = len.saturating_add(1);
            if top == node {
                break;
            }
        }
        self.found.push(Scc {
            min_node,
            len,
            nodes,
        });
    }

    fn visit(&mut self, root: usize) {
        self.open(root);
        let mut work = vec![(root, 0_usize)];
        while let Some(&(node, position)) = work.last() {
            let Some(&(_, target)) = self.graph.edges(node).get(position) else {
                work.pop();
                let low = self.low.get(node).copied().unwrap_or(usize::MAX);
                if let Some(&(parent, _)) = work.last() {
                    self.lower(parent, low);
                }
                if self.index.get(node).copied() == Some(low) {
                    self.close(node);
                }
                continue;
            };
            if let Some(top) = work.last_mut() {
                top.1 = position.saturating_add(1);
            }
            if !self.nodes.has(target) {
                continue;
            }
            let seen = self.index.get(target).copied().unwrap_or(usize::MAX);
            if seen == usize::MAX {
                self.open(target);
                work.push((target, 0));
            } else if self.on_stack.has(target) {
                self.lower(node, seen);
            }
        }
    }
}

/// The strongly connected components of `graph` restricted to `nodes`,
/// ordered by their smallest state.
fn components(graph: &Graph, nodes: &BitSet) -> Vec<Scc> {
    let mut tarjan = Tarjan {
        graph,
        nodes,
        index: vec![usize::MAX; graph.len()],
        low: vec![usize::MAX; graph.len()],
        next_id: 0,
        stack: Vec::new(),
        on_stack: BitSet::empty(),
        found: Vec::new(),
    };
    for root in nodes.iter_ones() {
        if tarjan.index.get(root).copied() == Some(usize::MAX) {
            tarjan.visit(root);
        }
    }
    let mut found = tarjan.found;
    found.sort_by_key(|component| component.min_node);
    found
}

fn inner_edges<'g>(graph: &'g Graph, within: &'g BitSet) -> impl Iterator<Item = Hop> + 'g {
    within.iter_ones().flat_map(move |from| {
        graph
            .edges(from)
            .iter()
            .filter(|(_, to)| within.has(*to))
            .map(move |&(step, to)| Hop { from, step, to })
    })
}

fn cyclic(graph: &Graph, component: &Scc) -> bool {
    component.len > 1 || inner_edges(graph, &component.nodes).next().is_some()
}

fn taken(graph: &Graph, component: &BitSet) -> BitSet {
    let mut steps = BitSet::empty();
    for hop in inner_edges(graph, component) {
        steps.insert(hop.step);
    }
    steps
}

fn always_enabled(graph: &Graph, component: &BitSet) -> BitSet {
    let mut iter = component.iter_ones();
    let Some(first) = iter.next() else {
        return BitSet::empty();
    };
    let mut always = graph.enabled(first).cloned().unwrap_or_default();
    for node in iter {
        if let Some(enabled) = graph.enabled(node) {
            always.intersect_with(enabled);
        } else {
            return BitSet::empty();
        }
    }
    always
}

fn ever_enabled(graph: &Graph, component: &BitSet) -> BitSet {
    let mut ever = BitSet::empty();
    for node in component.iter_ones() {
        if let Some(enabled) = graph.enabled(node) {
            ever.union_with(enabled);
        }
    }
    ever
}

fn fair(graph: &Graph, nodes: &BitSet, fairness: FairnessMode) -> Option<BitSet> {
    for component in components(graph, nodes) {
        if !cyclic(graph, &component) {
            continue;
        }
        let taken = taken(graph, &component.nodes);
        match fairness {
            FairnessMode::None => return Some(component.nodes),
            FairnessMode::WeakFairness => {
                if always_enabled(graph, &component.nodes).is_subset_of(&taken) {
                    return Some(component.nodes);
                }
            }
            FairnessMode::StrongFairness => {
                let starved = ever_enabled(graph, &component.nodes).difference(&taken);
                if starved.is_empty() {
                    return Some(component.nodes);
                }
                let mut rest = BitSet::empty();
                for node in component.nodes.iter_ones() {
                    if graph
                        .enabled(node)
                        .is_none_or(|set| !set.intersects(&starved))
                    {
                        rest.insert(node);
                    }
                }
                if let Some(found) = fair(graph, &rest, fairness) {
                    return Some(found);
                }
            }
        }
    }
    None
}

/// The shortest explored path from `from` to `to` inside `within`; at least
/// one step when `nonempty`.
fn route(
    graph: &Graph,
    within: &BitSet,
    from: usize,
    to: usize,
    nonempty: bool,
) -> Option<Vec<Hop>> {
    if from == to && !nonempty {
        return Some(Vec::new());
    }
    let mut reached: Vec<Option<Hop>> = vec![None; graph.len()];
    let mut queue = VecDeque::from([from]);
    while let Some(node) = queue.pop_front() {
        for &(step, target) in graph.edges(node) {
            if !within.has(target) || reached.get(target).copied().flatten().is_some() {
                continue;
            }
            if let Some(slot) = reached.get_mut(target) {
                *slot = Some(Hop {
                    from: node,
                    step,
                    to: target,
                });
            }
            if target == to {
                let mut hops = Vec::new();
                let mut at = to;
                while let Some(hop) = reached.get(at).copied().flatten() {
                    hops.push(hop);
                    at = hop.from;
                    if at == from {
                        break;
                    }
                }
                hops.reverse();
                return Some(hops);
            }
            queue.push_back(target);
        }
    }
    None
}

fn edge_for_step(graph: &Graph, component: &BitSet, step: usize) -> Option<Hop> {
    inner_edges(graph, component).find(|hop| hop.step == step)
}

/// A cycle from `entry` inside `component`: the shortest one without
/// fairness, else one taking every inner step label and visiting every state.
fn cycle(
    graph: &Graph,
    component: &BitSet,
    entry: usize,
    fairness: FairnessMode,
) -> Option<Vec<Hop>> {
    if fairness == FairnessMode::None {
        return route(graph, component, entry, entry, true);
    }
    let mut hops: Vec<Hop> = Vec::new();
    let mut at = entry;
    for step in taken(graph, component).iter_ones() {
        let edge = edge_for_step(graph, component, step)?;
        hops.extend(route(graph, component, at, edge.from, false)?);
        hops.push(edge);
        at = edge.to;
    }
    let mut visited = BitSet::empty();
    for hop in &hops {
        visited.insert(hop.to);
    }
    visited.insert(entry);
    for node in component.iter_ones() {
        if !visited.has(node) {
            let path = route(graph, component, at, node, false)?;
            for hop in &path {
                visited.insert(hop.to);
            }
            hops.extend(path);
            at = node;
        }
    }
    hops.extend(route(graph, component, at, entry, hops.is_empty())?);
    Some(hops)
}

fn lasso(
    compiled: &Compiled<'_>,
    graph: &Graph,
    claim: &ClaimRef,
    component: &BitSet,
    fairness: FairnessMode,
) -> Option<CounterexampleTrace> {
    let entry = component
        .iter_ones()
        .min_by_key(|&node| (graph.depth(node), node))?;
    let mut hops = graph.path_to(entry);
    let start = hops.len();
    hops.extend(cycle(graph, component, entry, fairness)?);
    let mut trace = hops_trace(
        compiled,
        graph,
        &hops,
        ViolationKind::Liveness,
        Property::Discharge {
            claim: claim.clone(),
        },
    );
    trace.lasso_start = Some(start);
    Some(trace)
}

/// The first linear claim, in claim order, with a fair starvation lasso.
pub(crate) fn starvation(
    compiled: &Compiled<'_>,
    graph: &Graph,
    fairness: FairnessMode,
) -> Result<Option<CounterexampleTrace>, McError> {
    for claim in &compiled.linear {
        let mut nodes = BitSet::empty();
        for node in 0..graph.len() {
            if graph
                .state(node)
                .is_some_and(|state| undischarged(state, claim))
            {
                nodes.insert(node);
            }
        }
        if let Some(component) = fair(graph, &nodes, fairness) {
            return lasso(compiled, graph, claim, &component, fairness)
                .map(Some)
                .ok_or_else(|| McError::Invalid("no lasso through a fair component".into()));
        }
    }
    Ok(None)
}
