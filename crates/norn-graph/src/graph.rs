use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::ArithmeticError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub max_nodes: usize,
    pub max_edges: usize,
    pub max_steps: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    Nodes,
    Edges,
    Steps,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetExceeded {
    pub resource: Limit,
    pub limit: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error<N> {
    BudgetExceeded(BudgetExceeded),
    DuplicateNode(N),
    UnknownNode(N),
    MissingValue(N),
    NegativeValue(N),
    Cycle(Vec<N>),
    NotTree,
    Arithmetic(ArithmeticError),
    Invariant,
}

impl<N: fmt::Debug> fmt::Display for Error<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "graph algorithm refused: {self:?}")
    }
}

impl<N: fmt::Debug> std::error::Error for Error<N> {}

impl<N> From<ArithmeticError> for Error<N> {
    fn from(value: ArithmeticError) -> Self {
        Self::Arithmetic(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Graph<N> {
    pub nodes: Vec<N>,
    pub edges: Vec<(N, N)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Downstream,
    Upstream,
}

pub(crate) struct Meter {
    budget: Budget,
    steps: usize,
}

impl Meter {
    pub(crate) fn new<N>(budget: Budget, nodes: usize, edges: usize) -> Result<Self, Error<N>> {
        Self::check(nodes, budget.max_nodes, Limit::Nodes)?;
        Self::check(edges, budget.max_edges, Limit::Edges)?;
        Ok(Self { budget, steps: 0 })
    }

    fn check<N>(actual: usize, limit: usize, resource: Limit) -> Result<(), Error<N>> {
        if actual > limit {
            return Err(Error::BudgetExceeded(BudgetExceeded { resource, limit }));
        }
        Ok(())
    }

    pub(crate) fn step<N>(&mut self) -> Result<(), Error<N>> {
        if self.steps >= self.budget.max_steps {
            return Err(Error::BudgetExceeded(BudgetExceeded {
                resource: Limit::Steps,
                limit: self.budget.max_steps,
            }));
        }
        self.steps = self.steps.checked_add(1).ok_or(Error::Invariant)?;
        Ok(())
    }
}

pub(crate) struct Links<N> {
    pub(crate) out: Vec<N>,
    pub(crate) incoming: Vec<N>,
}

pub(crate) struct Prepared<N> {
    pub(crate) nodes: BTreeMap<N, Links<N>>,
}

impl<N: Ord + Clone> Prepared<N> {
    pub(crate) fn new<'a>(
        nodes: impl Iterator<Item = &'a N>,
        edges: impl Iterator<Item = (&'a N, &'a N)>,
        meter: &mut Meter,
    ) -> Result<Self, Error<N>>
    where
        N: 'a,
    {
        let mut graph = Self {
            nodes: BTreeMap::new(),
        };
        for node in nodes {
            meter.step()?;
            if graph
                .nodes
                .insert(
                    node.clone(),
                    Links {
                        out: Vec::new(),
                        incoming: Vec::new(),
                    },
                )
                .is_some()
            {
                return Err(Error::DuplicateNode(node.clone()));
            }
        }
        for (from, to) in edges {
            meter.step()?;
            graph
                .nodes
                .get_mut(from)
                .ok_or_else(|| Error::UnknownNode(from.clone()))?
                .out
                .push(to.clone());
            graph
                .nodes
                .get_mut(to)
                .ok_or_else(|| Error::UnknownNode(to.clone()))?
                .incoming
                .push(from.clone());
        }
        Ok(graph)
    }

    pub(crate) fn links(&self, node: &N) -> Result<&Links<N>, Error<N>> {
        self.nodes
            .get(node)
            .ok_or_else(|| Error::UnknownNode(node.clone()))
    }

    pub(crate) fn order(&self, meter: &mut Meter) -> Result<Vec<N>, Error<N>> {
        let mut degrees = BTreeMap::new();
        let mut ready = BTreeSet::new();
        for (node, links) in &self.nodes {
            meter.step()?;
            degrees.insert(node, links.incoming.len());
            if links.incoming.is_empty() {
                ready.insert(node);
            }
        }
        let mut order = Vec::with_capacity(self.nodes.len());
        while let Some(node) = ready.pop_first() {
            meter.step()?;
            for next in &self.links(node)?.out {
                meter.step()?;
                let degree = degrees.get_mut(next).ok_or(Error::Invariant)?;
                *degree = degree.checked_sub(1).ok_or(Error::Invariant)?;
                if *degree == 0 {
                    ready.insert(next);
                }
            }
            order.push(node.clone());
        }
        if order.len() != self.nodes.len() {
            return Err(Error::Cycle(self.cycle(meter)?));
        }
        Ok(order)
    }

    fn cycle(&self, meter: &mut Meter) -> Result<Vec<N>, Error<N>> {
        let mut done = BTreeSet::new();
        let mut active = BTreeMap::new();
        let mut stack: Vec<(&N, &[N], usize)> = Vec::new();
        for (start, links) in &self.nodes {
            meter.step()?;
            if done.contains(start) {
                continue;
            }
            active.insert(start, 0);
            stack.push((start, links.out.as_slice(), 0));
            while let Some((_, out, offset)) = stack.last_mut() {
                meter.step()?;
                let out = *out;
                if let Some(next) = out.get(*offset) {
                    *offset = offset.checked_add(1).ok_or(Error::Invariant)?;
                    if let Some(first) = active.get(next) {
                        let mut cycle = Vec::new();
                        for (item, _, _) in stack.iter().skip(*first) {
                            meter.step()?;
                            cycle.push((*item).clone());
                        }
                        meter.step()?;
                        cycle.push(next.clone());
                        return Ok(cycle);
                    }
                    if !done.contains(next) {
                        let next_links = self.links(next)?;
                        active.insert(next, stack.len());
                        stack.push((next, next_links.out.as_slice(), 0));
                    }
                } else {
                    let (finished, _, _) = stack.pop().ok_or(Error::Invariant)?;
                    active.remove(finished);
                    done.insert(finished);
                }
            }
        }
        Err(Error::Invariant)
    }
}

pub(crate) fn prepare<N: Ord + Clone>(
    graph: &Graph<N>,
    meter: &mut Meter,
) -> Result<Prepared<N>, Error<N>> {
    Prepared::new(
        graph.nodes.iter(),
        graph.edges.iter().map(|(a, b)| (a, b)),
        meter,
    )
}

pub fn topological_order<N: Ord + Clone>(
    graph: &Graph<N>,
    budget: Budget,
) -> Result<Vec<N>, Error<N>> {
    let mut meter = Meter::new(budget, graph.nodes.len(), graph.edges.len())?;
    prepare(graph, &mut meter)?.order(&mut meter)
}

pub fn reachability<N: Ord + Clone>(
    graph: &Graph<N>,
    seeds: &[N],
    direction: Direction,
    budget: Budget,
) -> Result<BTreeSet<N>, Error<N>> {
    let mut meter = Meter::new(budget, graph.nodes.len(), graph.edges.len())?;
    let graph = prepare(graph, &mut meter)?;
    let mut found = BTreeSet::new();
    let mut pending: Vec<&N> = Vec::new();
    for seed in seeds {
        meter.step()?;
        graph.links(seed)?;
        if found.insert(seed.clone()) {
            pending.push(seed);
        }
    }
    while let Some(node) = pending.pop() {
        meter.step()?;
        let links = graph.links(node)?;
        let neighbors = match direction {
            Direction::Downstream => &links.out,
            Direction::Upstream => &links.incoming,
        };
        for next in neighbors {
            meter.step()?;
            if found.insert(next.clone()) {
                pending.push(next);
            }
        }
    }
    Ok(found)
}
