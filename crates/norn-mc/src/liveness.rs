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

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::v2::claims::ClaimRef;

use crate::explore::{Compiled, Graph, Hop};
use crate::model::{FairnessMode, McError, holds};
use crate::state::undischarged;
use crate::trace::{CounterexampleTrace, Property, ViolationKind, hops_trace};

struct Tarjan<'g> {
    graph: &'g Graph,
    nodes: &'g BTreeSet<usize>,
    index: BTreeMap<usize, usize>,
    low: BTreeMap<usize, usize>,
    stack: Vec<usize>,
    on_stack: BTreeSet<usize>,
    found: Vec<BTreeSet<usize>>,
}

impl Tarjan<'_> {
    fn open(&mut self, node: usize) {
        let id = self.index.len();
        self.index.insert(node, id);
        self.low.insert(node, id);
        self.stack.push(node);
        self.on_stack.insert(node);
    }

    fn lower(&mut self, node: usize, to: usize) {
        if let Some(low) = self.low.get_mut(&node) {
            *low = (*low).min(to);
        }
    }

    fn close(&mut self, node: usize) {
        let mut component = BTreeSet::new();
        while let Some(top) = self.stack.pop() {
            self.on_stack.remove(&top);
            component.insert(top);
            if top == node {
                break;
            }
        }
        self.found.push(component);
    }

    fn visit(&mut self, root: usize) {
        self.open(root);
        let mut work = vec![(root, 0_usize)];
        while let Some(&(node, position)) = work.last() {
            let Some(&(_, target)) = self.graph.edges(node).get(position) else {
                work.pop();
                let low = self.low.get(&node).copied().unwrap_or_default();
                if let Some(&(parent, _)) = work.last() {
                    self.lower(parent, low);
                }
                if self.index.get(&node) == Some(&low) {
                    self.close(node);
                }
                continue;
            };
            if let Some(top) = work.last_mut() {
                top.1 = position.saturating_add(1);
            }
            if !holds(self.nodes, &target) {
                continue;
            }
            match self.index.get(&target) {
                Some(&seen) if holds(&self.on_stack, &target) => self.lower(node, seen),
                Some(_) => {}
                None => {
                    self.open(target);
                    work.push((target, 0));
                }
            }
        }
    }
}

/// The strongly connected components of `graph` restricted to `nodes`,
/// ordered by their smallest state.
fn components(graph: &Graph, nodes: &BTreeSet<usize>) -> Vec<BTreeSet<usize>> {
    let mut tarjan = Tarjan {
        graph,
        nodes,
        index: BTreeMap::new(),
        low: BTreeMap::new(),
        stack: Vec::new(),
        on_stack: BTreeSet::new(),
        found: Vec::new(),
    };
    for &root in nodes {
        if !tarjan.index.contains_key(&root) {
            tarjan.visit(root);
        }
    }
    let mut found = tarjan.found;
    found.sort_by_key(|component| component.first().copied());
    found
}

fn inner_edges<'g>(
    graph: &'g Graph,
    within: &'g BTreeSet<usize>,
) -> impl Iterator<Item = Hop> + 'g {
    within.iter().flat_map(move |&from| {
        graph
            .edges(from)
            .iter()
            .filter(|(_, to)| holds(within, to))
            .map(move |&(step, to)| Hop { from, step, to })
    })
}

fn cyclic(graph: &Graph, component: &BTreeSet<usize>) -> bool {
    component.len() > 1 || inner_edges(graph, component).next().is_some()
}

fn taken(graph: &Graph, component: &BTreeSet<usize>) -> BTreeSet<usize> {
    inner_edges(graph, component).map(|hop| hop.step).collect()
}

fn enabled_sets<'g>(
    graph: &'g Graph,
    component: &'g BTreeSet<usize>,
) -> impl Iterator<Item = BTreeSet<usize>> + 'g {
    component
        .iter()
        .map(|&node| graph.enabled(node).cloned().unwrap_or_default())
}

fn fair(graph: &Graph, nodes: &BTreeSet<usize>, fairness: FairnessMode) -> Option<BTreeSet<usize>> {
    for component in components(graph, nodes) {
        if !cyclic(graph, &component) {
            continue;
        }
        let taken = taken(graph, &component);
        match fairness {
            FairnessMode::None => return Some(component),
            FairnessMode::WeakFairness => {
                let mut sets = enabled_sets(graph, &component);
                let first = sets.next().unwrap_or_default();
                let always = sets.fold(first, |always, set| &always & &set);
                if always.is_subset(&taken) {
                    return Some(component);
                }
            }
            FairnessMode::StrongFairness => {
                let ever =
                    enabled_sets(graph, &component).fold(BTreeSet::new(), |ever, set| &ever | &set);
                let starved: BTreeSet<usize> = ever.difference(&taken).copied().collect();
                if starved.is_empty() {
                    return Some(component);
                }
                let rest: BTreeSet<usize> = component
                    .iter()
                    .copied()
                    .filter(|&node| {
                        graph
                            .enabled(node)
                            .is_none_or(|set| set.is_disjoint(&starved))
                    })
                    .collect();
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
    within: &BTreeSet<usize>,
    from: usize,
    to: usize,
    nonempty: bool,
) -> Option<Vec<Hop>> {
    if from == to && !nonempty {
        return Some(Vec::new());
    }
    let mut reached: BTreeMap<usize, Hop> = BTreeMap::new();
    let mut queue = VecDeque::from([from]);
    while let Some(node) = queue.pop_front() {
        for &(step, target) in graph.edges(node) {
            if !holds(within, &target) || reached.contains_key(&target) {
                continue;
            }
            reached.insert(
                target,
                Hop {
                    from: node,
                    step,
                    to: target,
                },
            );
            if target == to {
                let mut hops = Vec::new();
                let mut at = to;
                while let Some(hop) = reached.get(&at) {
                    hops.push(*hop);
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

/// A cycle from `entry` inside `component`: the shortest one without
/// fairness, else one taking every inner step label and visiting every state.
fn cycle(
    graph: &Graph,
    component: &BTreeSet<usize>,
    entry: usize,
    fairness: FairnessMode,
) -> Option<Vec<Hop>> {
    if fairness == FairnessMode::None {
        return route(graph, component, entry, entry, true);
    }
    let mut hops: Vec<Hop> = Vec::new();
    let mut at = entry;
    for step in taken(graph, component) {
        let edge = inner_edges(graph, component).find(|hop| hop.step == step)?;
        hops.extend(route(graph, component, at, edge.from, false)?);
        hops.push(edge);
        at = edge.to;
    }
    let mut visited: BTreeSet<usize> = hops.iter().map(|hop| hop.to).collect();
    visited.insert(entry);
    for &node in component {
        if !holds(&visited, &node) {
            let path = route(graph, component, at, node, false)?;
            visited.extend(path.iter().map(|hop| hop.to));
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
    component: &BTreeSet<usize>,
    fairness: FairnessMode,
) -> Option<CounterexampleTrace> {
    let entry = component
        .iter()
        .copied()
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
        let nodes: BTreeSet<usize> = (0..graph.len())
            .filter(|&node| {
                graph
                    .state(node)
                    .is_some_and(|state| undischarged(state, claim))
            })
            .collect();
        if let Some(component) = fair(graph, &nodes, fairness) {
            return lasso(compiled, graph, claim, &component, fairness)
                .map(Some)
                .ok_or_else(|| McError::Invalid("no lasso through a fair component".into()));
        }
    }
    Ok(None)
}
