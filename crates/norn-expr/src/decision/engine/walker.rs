//! The graph topology and its dependency-ordered walk.
//!
//! [`Topology`] keeps node and edge indices stable under removal, and lists a
//! node's edges newest first: the order the walk visits successors, resolves
//! dependencies and merges incoming data in.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::Value;
use crate::temporal::TzdbBundle;

use super::super::core_eval::{DecisionMeter, EvalContext, eval_core_program, merge_values};
use super::{
    Edge, Node, NodeKind, Statement, StrictErrorSite, StrictEvaluationError, ValidationError,
};

#[derive(Clone)]
struct Slot {
    node: Arc<Node>,
    outgoing: Vec<usize>,
    incoming: Vec<usize>,
}

#[derive(Clone)]
struct Link {
    source: usize,
    target: usize,
    handle: Option<Arc<str>>,
}

#[derive(Clone, Copy)]
enum Direction {
    Outgoing,
    Incoming,
}

/// A directed graph whose removed nodes and edges keep their indices.
#[derive(Clone)]
pub(super) struct Topology {
    nodes: Vec<Option<Slot>>,
    edges: Vec<Option<Link>>,
}

impl Topology {
    pub(super) fn build(nodes: &[Arc<Node>], edges: &[Edge]) -> Result<Self, ValidationError> {
        let mut graph = Self {
            nodes: nodes
                .iter()
                .map(|node| {
                    Some(Slot {
                        node: Arc::clone(node),
                        outgoing: Vec::new(),
                        incoming: Vec::new(),
                    })
                })
                .collect(),
            edges: Vec::with_capacity(edges.len()),
        };
        let index: BTreeMap<&str, usize> = nodes
            .iter()
            .enumerate()
            .map(|(at, node)| (node.id.as_ref(), at))
            .collect();
        for edge in edges {
            let (Some(&source), Some(&target)) = (
                index.get(edge.source.as_ref()),
                index.get(edge.target.as_ref()),
            ) else {
                return Err(ValidationError::MissingNode);
            };
            let id = graph.edges.len();
            graph.edges.push(Some(Link {
                source,
                target,
                handle: edge.handle.clone(),
            }));
            if let Some(Some(slot)) = graph.nodes.get_mut(source) {
                slot.outgoing.push(id);
            }
            if let Some(Some(slot)) = graph.nodes.get_mut(target) {
                slot.incoming.push(id);
            }
        }
        Ok(graph)
    }

    fn slot(&self, index: usize) -> Option<&Slot> {
        self.nodes.get(index).and_then(Option::as_ref)
    }

    fn link(&self, edge: usize) -> Option<&Link> {
        self.edges.get(edge).and_then(Option::as_ref)
    }

    pub(super) fn node(&self, index: usize) -> Option<&Arc<Node>> {
        self.slot(index).map(|slot| &slot.node)
    }

    pub(super) fn node_indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.nodes
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| slot.as_ref().map(|_| index))
    }

    /// A node's edges in `direction`, newest first.
    fn edges_of(&self, index: usize, direction: Direction) -> Vec<usize> {
        self.slot(index).map_or_else(Vec::new, |slot| {
            let edges = match direction {
                Direction::Outgoing => &slot.outgoing,
                Direction::Incoming => &slot.incoming,
            };
            edges.iter().rev().copied().collect()
        })
    }

    /// A node's neighbours in `direction`, newest edge first.
    fn neighbors(&self, index: usize, direction: Direction) -> Vec<usize> {
        self.edges_of(index, direction)
            .into_iter()
            .filter_map(|edge| {
                self.link(edge).map(|link| match direction {
                    Direction::Outgoing => link.target,
                    Direction::Incoming => link.source,
                })
            })
            .collect()
    }

    pub(super) fn has_successors(&self, index: usize) -> bool {
        self.slot(index)
            .is_some_and(|slot| !slot.outgoing.is_empty())
    }

    fn remove_edge(&mut self, edge: usize) -> Option<(usize, usize)> {
        let link = self.edges.get_mut(edge)?.take()?;
        if let Some(Some(slot)) = self.nodes.get_mut(link.source) {
            slot.outgoing.retain(|&id| id != edge);
        }
        if let Some(Some(slot)) = self.nodes.get_mut(link.target) {
            slot.incoming.retain(|&id| id != edge);
        }
        Some((link.source, link.target))
    }

    fn remove_node(&mut self, index: usize) {
        for edge in self
            .edges_of(index, Direction::Outgoing)
            .into_iter()
            .chain(self.edges_of(index, Direction::Incoming))
        {
            self.remove_edge(edge);
        }
        if let Some(slot) = self.nodes.get_mut(index) {
            *slot = None;
        }
    }

    /// Removes `edge`, then every edge and node only it kept reachable.
    fn remove_edge_recursive(&mut self, edge: usize) {
        let Some((source, target)) = self.remove_edge(edge) else {
            return;
        };
        for (index, direction, opposite) in [
            (target, Direction::Incoming, Direction::Outgoing),
            (source, Direction::Outgoing, Direction::Incoming),
        ] {
            if self.edges_of(index, direction).is_empty() {
                for edge in self.edges_of(index, opposite) {
                    self.remove_edge_recursive(edge);
                }
                if self.edges_of(index, Direction::Outgoing).is_empty() {
                    self.remove_node(index);
                }
            }
        }
    }

    pub(super) fn is_cyclic(&self) -> bool {
        let mut pending: BTreeMap<usize, usize> = self
            .node_indices()
            .map(|index| (index, self.edges_of(index, Direction::Incoming).len()))
            .collect();
        let mut ready: Vec<usize> = pending
            .iter()
            .filter_map(|(&index, &count)| (count == 0).then_some(index))
            .collect();
        let mut done = 0_usize;
        while let Some(index) = ready.pop() {
            done = done.saturating_add(1);
            for next in self.neighbors(index, Direction::Outgoing) {
                if let Some(count) = pending.get_mut(&next) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        ready.push(next);
                    }
                }
            }
        }
        done != pending.len()
    }
}

/// One executed node's output and, for an input node of a sub-decision, the
/// view of it its caller's `$nodes` are visible through.
pub(super) struct NodeData {
    pub(super) name: Arc<str>,
    pub(super) data: Value,
    pub(super) nodes_view: Option<Value>,
}

/// The walk: a node is yielded once every predecessor has been, and a
/// switch prunes the branches no statement selected before its successors
/// are reached (restarting the walk from the input node).
pub(super) struct GraphWalker {
    restarts: usize,
    node_data: BTreeMap<usize, NodeData>,
    ordered: BTreeSet<usize>,
    to_visit: Vec<usize>,
    visited_switches: BTreeSet<usize>,
    error: Option<(usize, StrictEvaluationError)>,
    meter: DecisionMeter,
    tzdb: TzdbBundle,
}

const MAX_RESTARTS: usize = 1_000;

impl GraphWalker {
    pub(super) fn new(graph: &Topology, meter: DecisionMeter, tzdb: TzdbBundle) -> Self {
        let mut walker = Self {
            restarts: 0,
            node_data: BTreeMap::new(),
            ordered: BTreeSet::new(),
            to_visit: Vec::new(),
            visited_switches: BTreeSet::new(),
            error: None,
            meter,
            tzdb,
        };
        walker.push_inputs(graph);
        walker
    }

    fn push_inputs(&mut self, graph: &Topology) {
        self.to_visit.extend(graph.node_indices().filter(|&index| {
            graph
                .node(index)
                .is_some_and(|node| matches!(node.kind, NodeKind::Input))
        }));
    }

    fn restart(&mut self, graph: &Topology) {
        self.ordered.clear();
        self.to_visit.clear();
        self.push_inputs(graph);
        self.restarts = self.restarts.saturating_add(1);
    }

    pub(super) fn take_error(&mut self) -> Option<(usize, StrictEvaluationError)> {
        self.error.take()
    }

    pub(super) fn has_data(&self, index: usize) -> bool {
        self.node_data.contains_key(&index)
    }

    pub(super) fn set_node_data(&mut self, index: usize, data: NodeData) {
        self.node_data.insert(index, data);
    }

    /// The merged outputs of every visited sink.
    pub(super) fn ending_variables(&self, graph: &Topology) -> Value {
        graph
            .node_indices()
            .filter(|index| {
                BTreeSet::contains(&self.ordered, index) && !graph.has_successors(*index)
            })
            .fold(Value::Object(BTreeMap::new()), |merged, index| {
                match self.node_data.get(&index) {
                    None => merged,
                    Some(data) => merge_values(merged, &data.data),
                }
            })
    }

    /// `$nodes`: every executed node's output by node name, in node order.
    pub(super) fn nodes_context(&self) -> Value {
        Value::Object(
            self.node_data
                .values()
                .map(|data| {
                    let value = data.nodes_view.clone().unwrap_or_else(|| data.data.clone());
                    (data.name.to_string(), value)
                })
                .collect(),
        )
    }

    /// The merged outputs of `index`'s predecessors, newest edge first.
    pub(super) fn incoming_node_data(&self, graph: &Topology, index: usize) -> Value {
        let mut incoming = graph
            .neighbors(index, Direction::Incoming)
            .into_iter()
            .filter_map(|source| self.node_data.get(&source));
        let Some(first) = incoming.next() else {
            return Value::Object(BTreeMap::new());
        };
        let head = match &first.data {
            Value::Object(_) | Value::Array(_) => first.data.clone(),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                Value::Object(BTreeMap::new())
            }
        };
        incoming.fold(head, |merged, data| merge_values(merged, &data.data))
    }

    /// The next node to execute, or `None` when the walk is over (or a switch
    /// condition failed: see [`Self::take_error`]).
    pub(super) fn next(&mut self, graph: &mut Topology) -> Option<usize> {
        if self.restarts >= MAX_RESTARTS {
            return None;
        }
        while let Some(index) = self.to_visit.pop() {
            if BTreeSet::contains(&self.ordered, &index) {
                continue;
            }
            let unresolved: Vec<usize> = graph
                .neighbors(index, Direction::Incoming)
                .into_iter()
                .filter(|dependency| !BTreeSet::contains(&self.ordered, dependency))
                .collect();
            if !unresolved.is_empty() {
                self.to_visit.push(index);
                self.to_visit.extend(unresolved);
                continue;
            }
            self.ordered.insert(index);
            let node = Arc::clone(graph.node(index)?);
            if let NodeKind::Switch {
                collect,
                statements,
            } = &node.kind
                && !BTreeSet::contains(&self.visited_switches, &index)
            {
                let selected = match self.select(graph, index, *collect, statements) {
                    Ok(selected) => selected,
                    Err(error) => {
                        self.error = Some((index, error));
                        return None;
                    }
                };
                let pruned: Vec<usize> = graph
                    .edges_of(index, Direction::Outgoing)
                    .into_iter()
                    .filter(|&edge| {
                        graph
                            .link(edge)
                            .and_then(|link| link.handle.as_ref())
                            .is_none_or(|handle| !BTreeSet::contains(&selected, handle))
                    })
                    .collect();
                for &edge in &pruned {
                    graph.remove_edge_recursive(edge);
                }
                self.visited_switches.insert(index);
                if !pruned.is_empty() {
                    self.restart(graph);
                    continue;
                }
            }
            self.to_visit
                .extend(graph.neighbors(index, Direction::Outgoing));
            return Some(index);
        }
        None
    }

    /// The ids of the statements a switch selects: the first that holds, or
    /// every one under `collect`.
    fn select(
        &self,
        graph: &Topology,
        index: usize,
        collect: bool,
        statements: &[Statement],
    ) -> Result<BTreeSet<Arc<str>>, StrictEvaluationError> {
        let input = self.incoming_node_data(graph, index);
        let nodes = self.nodes_context();
        let mut selected = BTreeSet::new();
        for statement in statements {
            if holds(&input, &nodes, &self.meter, &self.tzdb, statement)? {
                selected.insert(Arc::clone(&statement.id));
                if !collect {
                    break;
                }
            }
        }
        Ok(selected)
    }
}

/// A switch condition: a default statement holds; a failure or a non-boolean is
/// a strict error.
fn holds(
    input: &Value,
    nodes: &Value,
    meter: &DecisionMeter,
    tzdb: &TzdbBundle,
    statement: &Statement,
) -> Result<bool, StrictEvaluationError> {
    if statement.is_default {
        return Ok(true);
    }
    let digest = statement.condition.digest.as_ref();
    let error = |message: String| {
        StrictEvaluationError::new(
            StrictErrorSite::SwitchCondition,
            &statement.id,
            digest,
            message,
        )
    };
    let eval_ctx = EvalContext {
        input,
        dollar: None,
        unary_subject: None,
        nodes,
    };
    let value = eval_core_program(&statement.condition.core, &eval_ctx, meter, tzdb)
        .map_err(|err| error(err.to_string()))?;
    match value {
        Value::Bool(flag) => Ok(flag),
        other => Err(error(format!(
            "expected a boolean, got {}",
            match other {
                Value::Null => "null",
                Value::Bool(_) => "bool",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                Value::Array(_) => "array",
                Value::Object(_) => "object",
            }
        ))),
    }
}
