use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use crate::{
    Atom, Code, ExecBudget, Facts, Literal, Mode, Predicate, Program, RelationKind, Rule, Term,
    Tuple, Value, Version, evaluate,
};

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
    Cycle(Vec<N>),
    Invariant,
}

impl<N: fmt::Debug> fmt::Display for Error<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "graph query refused: {self:?}")
    }
}

impl<N: fmt::Debug> std::error::Error for Error<N> {}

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

pub struct Meter {
    budget: Budget,
    steps: usize,
}

impl Meter {
    pub fn new<N>(budget: Budget, nodes: usize, edges: usize) -> Result<Self, Error<N>> {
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

    fn exceeded<N>(&self) -> Error<N> {
        Error::BudgetExceeded(BudgetExceeded {
            resource: Limit::Steps,
            limit: self.budget.max_steps,
        })
    }

    pub fn step<N>(&mut self) -> Result<(), Error<N>> {
        self.charge(1)
    }

    pub fn charge<N>(&mut self, count: usize) -> Result<(), Error<N>> {
        let total = self.steps.checked_add(count).ok_or(Error::Invariant)?;
        if total > self.budget.max_steps {
            return Err(self.exceeded());
        }
        self.steps = total;
        Ok(())
    }

    #[must_use]
    pub const fn steps(&self) -> usize {
        self.steps
    }
}

struct Links<N> {
    out: Vec<N>,
    incoming: Vec<N>,
}

struct Prepared<N> {
    nodes: BTreeMap<N, Links<N>>,
}

impl<N: Ord + Clone> Prepared<N> {
    fn new(graph: &Graph<N>, meter: &mut Meter) -> Result<Self, Error<N>> {
        let mut prepared = Self {
            nodes: BTreeMap::new(),
        };
        for node in &graph.nodes {
            meter.step()?;
            if prepared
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
        for (from, to) in &graph.edges {
            meter.step()?;
            prepared
                .nodes
                .get_mut(from)
                .ok_or_else(|| Error::UnknownNode(from.clone()))?
                .out
                .push(to.clone());
            prepared
                .nodes
                .get_mut(to)
                .ok_or_else(|| Error::UnknownNode(to.clone()))?
                .incoming
                .push(from.clone());
        }
        Ok(prepared)
    }

    fn links(&self, node: &N) -> Result<&Links<N>, Error<N>> {
        self.nodes
            .get(node)
            .ok_or_else(|| Error::UnknownNode(node.clone()))
    }

    fn neighbors(&self, node: &N, direction: Direction) -> Result<&[N], Error<N>> {
        let links = self.links(node)?;
        Ok(match direction {
            Direction::Downstream => &links.out,
            Direction::Upstream => &links.incoming,
        })
    }

    fn order(&self, meter: &mut Meter) -> Result<Vec<N>, Error<N>> {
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

    fn walk(
        &self,
        start: &N,
        direction: Direction,
        meter: &mut Meter,
    ) -> Result<BTreeSet<N>, Error<N>> {
        let mut found = BTreeSet::from([start.clone()]);
        let mut pending = vec![start];
        while let Some(node) = pending.pop() {
            meter.step()?;
            for next in self.neighbors(node, direction)? {
                meter.step()?;
                if found.insert(next.clone()) {
                    pending.push(next);
                }
            }
        }
        Ok(found)
    }
}

pub fn topological_order<N: Ord + Clone>(
    graph: &Graph<N>,
    budget: Budget,
) -> Result<Vec<N>, Error<N>> {
    let mut meter = Meter::new(budget, graph.nodes.len(), graph.edges.len())?;
    Prepared::new(graph, &mut meter)?.order(&mut meter)
}

pub fn strongly_connected<N: Ord + Clone>(
    graph: &Graph<N>,
    budget: Budget,
) -> Result<Vec<BTreeSet<N>>, Error<N>> {
    let mut meter = Meter::new(budget, graph.nodes.len(), graph.edges.len())?;
    let prepared = Prepared::new(graph, &mut meter)?;
    let mut assigned = BTreeSet::new();
    let mut groups = Vec::new();
    for node in &graph.nodes {
        meter.step()?;
        if assigned.contains(node) {
            continue;
        }
        let down = prepared.walk(node, Direction::Downstream, &mut meter)?;
        let up = prepared.walk(node, Direction::Upstream, &mut meter)?;
        let mut group = BTreeSet::new();
        for member in down.intersection(&up) {
            meter.step()?;
            assigned.insert(member.clone());
            group.insert(member.clone());
        }
        groups.push(group);
    }
    Ok(groups)
}

pub(crate) fn walk<N: Ord + Clone>(
    graph: &Graph<N>,
    seeds: &[N],
    direction: Direction,
    budget: Budget,
) -> Result<BTreeSet<N>, Error<N>> {
    let mut meter = Meter::new(budget, graph.nodes.len(), graph.edges.len())?;
    let prepared = Prepared::new(graph, &mut meter)?;
    let mut found = BTreeSet::new();
    let mut pending: Vec<&N> = Vec::new();
    for seed in seeds {
        meter.step()?;
        prepared.links(seed)?;
        if found.insert(seed.clone()) {
            pending.push(seed);
        }
    }
    while let Some(node) = pending.pop() {
        meter.step()?;
        for next in prepared.neighbors(node, direction)? {
            meter.step()?;
            if found.insert(next.clone()) {
                pending.push(next);
            }
        }
    }
    Ok(found)
}

fn step_program() -> Program {
    let variable = |name: &str| Term::Variable(name.to_owned());
    let atom = |predicate: &str, terms: Vec<Term>| Atom {
        predicate: predicate.to_owned(),
        terms,
    };
    let predicate = |name: &str, arity, kind| Predicate {
        name: name.to_owned(),
        arity,
        kind,
    };
    Program {
        version: Version::V1,
        predicates: vec![
            predicate("edge", 2, RelationKind::Input),
            predicate("frontier", 1, RelationKind::Input),
            predicate("next", 1, RelationKind::Derived),
        ],
        rules: vec![Rule {
            id: "reach.step".to_owned(),
            mode: Mode::Entailment,
            head: atom("next", vec![variable("Y")]),
            body: vec![
                Literal::Positive(atom("frontier", vec![variable("X")])),
                Literal::Positive(atom("edge", vec![variable("X"), variable("Y")])),
            ],
        }],
    }
}

fn key(index: usize) -> Value {
    Value::Text(format!("n{index}"))
}

fn engine_error<N>(code: Code, meter: &Meter) -> Error<N> {
    match code {
        Code::BudgetExhausted => meter.exceeded(),
        Code::InvalidSymbol
        | Code::NoncanonicalConstant
        | Code::DuplicateRuleId
        | Code::DuplicatePredicate
        | Code::UndefinedPredicate
        | Code::ArityMismatch
        | Code::InputInHead
        | Code::UnsafeHeadVariable
        | Code::UnsafeNegativeVariable
        | Code::AggregateNotAdmitted
        | Code::RecursionThroughNegation
        | Code::GraphRefused
        | Code::DerivedInInput
        | Code::UnencodableValue
        | Code::ExecutorInvariant => Error::Invariant,
    }
}

fn successors<N>(
    program: &Program,
    edges: Vec<Tuple>,
    frontier: &BTreeSet<usize>,
    nodes: usize,
    meter: &Meter,
) -> Result<(BTreeSet<usize>, usize), Error<N>> {
    let size = edges.len().saturating_add(frontier.len());
    let facts: Facts = BTreeMap::from([
        ("edge".to_owned(), edges),
        (
            "frontier".to_owned(),
            frontier.iter().map(|node| vec![key(*node)]).collect(),
        ),
    ]);
    let engine = ExecBudget {
        max_input_facts: size.saturating_add(1),
        max_text_bytes: size.saturating_mul(48).saturating_add(1024),
        max_derived_facts: nodes.saturating_add(1),
        max_derived_values: nodes.saturating_add(1),
        max_result_bytes: nodes.saturating_mul(64).saturating_add(1024),
        max_work: size.saturating_mul(16).saturating_add(4096),
    };
    let evaluation = evaluate(program, &facts, crate::Budget::default(), engine)
        .map_err(|diagnostic| engine_error(diagnostic.code, meter))?;
    let mut next = BTreeSet::new();
    for tuple in evaluation.tuples("next") {
        let Some(Value::Text(text)) = tuple.first() else {
            return Err(Error::Invariant);
        };
        next.insert(
            text.strip_prefix('n')
                .and_then(|digits| digits.parse().ok())
                .ok_or(Error::Invariant)?,
        );
    }
    Ok((next, evaluation.usage.work))
}

pub fn reachability<N: Ord + Clone>(
    graph: &Graph<N>,
    seeds: &[N],
    direction: Direction,
    budget: Budget,
) -> Result<BTreeSet<N>, Error<N>> {
    reachability_with_work(graph, seeds, direction, budget).map(|(found, _)| found)
}

pub fn reachability_with_work<N: Ord + Clone>(
    graph: &Graph<N>,
    seeds: &[N],
    direction: Direction,
    budget: Budget,
) -> Result<(BTreeSet<N>, usize), Error<N>> {
    let mut meter = Meter::new(budget, graph.nodes.len(), graph.edges.len())?;
    let prepared = Prepared::new(graph, &mut meter)?;
    let nodes: Vec<&N> = prepared.nodes.keys().collect();
    let index: BTreeMap<&N, usize> = nodes
        .iter()
        .enumerate()
        .map(|(position, node)| (*node, position))
        .collect();
    let id = |node: &N| {
        index
            .get(node)
            .copied()
            .ok_or_else(|| Error::UnknownNode(node.clone()))
    };
    let mut found = BTreeSet::new();
    for seed in seeds {
        meter.step()?;
        found.insert(id(seed)?);
    }
    let mut outgoing: Vec<Vec<Tuple>> = vec![Vec::new(); nodes.len()];
    for (from, to) in &graph.edges {
        let (from, to) = match direction {
            Direction::Downstream => (id(from)?, id(to)?),
            Direction::Upstream => (id(to)?, id(from)?),
        };
        outgoing
            .get_mut(from)
            .ok_or(Error::Invariant)?
            .push(vec![key(from), key(to)]);
    }
    let program = step_program();
    let mut frontier = found.clone();
    let mut work = 0_usize;
    while !frontier.is_empty() {
        let mut active = Vec::new();
        for node in &frontier {
            meter.step()?;
            let edges = outgoing.get(*node).ok_or(Error::Invariant)?;
            meter.charge(edges.len())?;
            active.extend(edges.iter().cloned());
        }
        let (next, spent) = successors(&program, active, &frontier, nodes.len(), &meter)?;
        work = work.saturating_add(spent);
        frontier = next.difference(&found).copied().collect();
        found.extend(frontier.iter().copied());
    }
    let found = found
        .into_iter()
        .map(|position| {
            nodes
                .get(position)
                .map(|node| (*node).clone())
                .ok_or(Error::Invariant)
        })
        .collect::<Result<_, _>>()?;
    Ok((found, work))
}

pub type ExplanationPaths = (
    BTreeMap<String, BTreeSet<String>>,
    BTreeMap<String, Vec<String>>,
);

pub fn explanation_paths<E>(
    roots: &BTreeSet<String>,
    edges: &BTreeSet<(String, String)>,
    step: &mut dyn FnMut() -> Result<(), E>,
) -> Result<ExplanationPaths, E> {
    let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (dependent, dependency) in edges {
        step()?;
        dependents
            .entry(dependency.as_str())
            .or_default()
            .push(dependent.as_str());
    }
    let mut triggered_by: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut best_via: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for root in roots {
        let mut parent: BTreeMap<&str, Option<&str>> = BTreeMap::from([(root.as_str(), None)]);
        let mut queue = VecDeque::from([root.as_str()]);
        while let Some(current) = queue.pop_front() {
            step()?;
            triggered_by
                .entry(current.to_owned())
                .or_default()
                .insert(root.clone());
            let path = reconstruct_path(current, &parent);
            update_best_path(&mut best_via, current, path);
            if let Some(next_nodes) = dependents.get(current) {
                for &next in next_nodes {
                    step()?;
                    if !parent.contains_key(next) {
                        parent.insert(next, Some(current));
                        queue.push_back(next);
                    }
                }
            }
        }
    }
    Ok((triggered_by, best_via))
}

fn reconstruct_path(target: &str, parent: &BTreeMap<&str, Option<&str>>) -> Vec<String> {
    let mut path = vec![target.to_owned()];
    let mut cursor = target;
    while let Some(Some(prev)) = parent.get(cursor) {
        path.push((*prev).to_owned());
        cursor = prev;
    }
    path.reverse();
    path
}

fn update_best_path(
    best_via: &mut BTreeMap<String, Vec<String>>,
    target: &str,
    candidate: Vec<String>,
) {
    match best_via.get_mut(target) {
        None => {
            best_via.insert(target.to_owned(), candidate);
        }
        Some(existing) => {
            if candidate.len() < existing.len()
                || (candidate.len() == existing.len() && candidate < *existing)
            {
                *existing = candidate;
            }
        }
    }
}
