use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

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
}

pub fn topological_order<N: Ord + Clone>(
    graph: &Graph<N>,
    budget: Budget,
) -> Result<Vec<N>, Error<N>> {
    let mut meter = Meter::new(budget, graph.nodes.len(), graph.edges.len())?;
    Prepared::new(graph, &mut meter)?.order(&mut meter)
}

/// Return strongly connected components ordered by their least member.
///
/// The indexed Tarjan traversal charges each root candidate, discovery,
/// outgoing edge, frame completion and component member once. Ordered
/// maps intern node names and ordered sets represent the returned members.
pub fn strongly_connected<N: Ord + Clone>(
    graph: &Graph<N>,
    budget: Budget,
) -> Result<Vec<BTreeSet<N>>, Error<N>> {
    strongly_connected_with_work(graph, budget).map(|(groups, _)| groups)
}

type MeteredComponents<N> = (Vec<BTreeSet<N>>, usize);

pub(crate) fn strongly_connected_with_work<N: Ord + Clone>(
    graph: &Graph<N>,
    budget: Budget,
) -> Result<MeteredComponents<N>, Error<N>> {
    let mut meter = Meter::new(budget, graph.nodes.len(), graph.edges.len())?;
    let mut index = BTreeMap::new();
    for node in &graph.nodes {
        meter.step()?;
        if index.insert(node, 0).is_some() {
            return Err(Error::DuplicateNode(node.clone()));
        }
    }
    let mut nodes = Vec::with_capacity(index.len());
    for (node, id) in &mut index {
        meter.step()?;
        *id = nodes.len();
        nodes.push(*node);
    }
    let mut outgoing = vec![Vec::new(); nodes.len()];
    for (from, to) in &graph.edges {
        meter.step()?;
        let from = *index
            .get(from)
            .ok_or_else(|| Error::UnknownNode(from.clone()))?;
        let to = *index
            .get(to)
            .ok_or_else(|| Error::UnknownNode(to.clone()))?;
        outgoing.get_mut(from).ok_or(Error::Invariant)?.push(to);
    }
    let groups = Components::new(&nodes, &outgoing).collect(&mut meter)?;
    Ok((groups, meter.steps()))
}

#[derive(Clone, Copy)]
enum Visit {
    Unseen,
    Active { discovery: usize },
    Complete,
}

struct Frame {
    node: usize,
    discovery: usize,
    low: usize,
    next_edge: usize,
}

struct Components<'a, N> {
    nodes: &'a [&'a N],
    outgoing: &'a [Vec<usize>],
    visits: Vec<Visit>,
    frames: Vec<Frame>,
    active: Vec<usize>,
    groups: Vec<Vec<N>>,
    discovered: usize,
}

impl<'a, N: Ord + Clone> Components<'a, N> {
    fn new(nodes: &'a [&'a N], outgoing: &'a [Vec<usize>]) -> Self {
        Self {
            nodes,
            outgoing,
            visits: vec![Visit::Unseen; nodes.len()],
            frames: Vec::new(),
            active: Vec::new(),
            groups: vec![Vec::new(); nodes.len()],
            discovered: 0,
        }
    }

    fn discover(&mut self, node: usize, meter: &mut Meter) -> Result<(), Error<N>> {
        meter.step()?;
        let discovery = self.discovered;
        self.discovered = discovery.checked_add(1).ok_or(Error::Invariant)?;
        *self.visits.get_mut(node).ok_or(Error::Invariant)? = Visit::Active { discovery };
        self.frames.push(Frame {
            node,
            discovery,
            low: discovery,
            next_edge: 0,
        });
        self.active.push(node);
        Ok(())
    }

    fn collect(mut self, meter: &mut Meter) -> Result<Vec<BTreeSet<N>>, Error<N>> {
        for node in 0..self.nodes.len() {
            meter.step()?;
            if !matches!(self.visits.get(node), Some(Visit::Unseen)) {
                continue;
            }
            self.discover(node, meter)?;
            while let Some(frame) = self.frames.last_mut() {
                let edges = self.outgoing.get(frame.node).ok_or(Error::Invariant)?;
                if let Some(&next) = edges.get(frame.next_edge) {
                    meter.step()?;
                    frame.next_edge = frame.next_edge.checked_add(1).ok_or(Error::Invariant)?;
                    match *self.visits.get(next).ok_or(Error::Invariant)? {
                        Visit::Unseen => self.discover(next, meter)?,
                        Visit::Active { discovery } => frame.low = frame.low.min(discovery),
                        Visit::Complete => {}
                    }
                } else {
                    self.finish(meter)?;
                }
            }
        }
        let mut result = Vec::new();
        for group in self.groups {
            meter.step()?;
            if !group.is_empty() {
                meter.charge(group.len())?;
                result.push(group.into_iter().collect());
            }
        }
        Ok(result)
    }

    fn finish(&mut self, meter: &mut Meter) -> Result<(), Error<N>> {
        meter.step()?;
        let frame = self.frames.pop().ok_or(Error::Invariant)?;
        if let Some(parent) = self.frames.last_mut() {
            parent.low = parent.low.min(frame.low);
        }
        if frame.low == frame.discovery {
            let mut first = frame.node;
            let mut group = Vec::new();
            loop {
                meter.step()?;
                let member = self.active.pop().ok_or(Error::Invariant)?;
                *self.visits.get_mut(member).ok_or(Error::Invariant)? = Visit::Complete;
                first = first.min(member);
                group.push((*self.nodes.get(member).ok_or(Error::Invariant)?).clone());
                if member == frame.node {
                    break;
                }
            }
            *self.groups.get_mut(first).ok_or(Error::Invariant)? = group;
        }
        Ok(())
    }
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
    let mut index: BTreeMap<&N, u32> = BTreeMap::new();
    let mut nodes: Vec<&N> = Vec::with_capacity(graph.nodes.len());
    for node in &graph.nodes {
        meter.step()?;
        let id = u32::try_from(nodes.len()).map_err(|_ovf| Error::Invariant)?;
        if index.insert(node, id).is_some() {
            return Err(Error::DuplicateNode(node.clone()));
        }
        nodes.push(node);
    }
    let id_of = |node: &N| {
        index
            .get(node)
            .copied()
            .ok_or_else(|| Error::UnknownNode(node.clone()))
    };
    let mut outgoing: Vec<Vec<u32>> = vec![Vec::new(); nodes.len()];
    for (from, to) in &graph.edges {
        meter.step()?;
        let from_id = id_of(from)?;
        let to_id = id_of(to)?;
        let (src, dst) = match direction {
            Direction::Downstream => (from_id, to_id),
            Direction::Upstream => (to_id, from_id),
        };
        let src_idx = usize::try_from(src).map_err(|_ovf| Error::Invariant)?;
        outgoing.get_mut(src_idx).ok_or(Error::Invariant)?.push(dst);
    }
    let mut visited = vec![false; nodes.len()];
    let mut queue = VecDeque::new();
    for seed in seeds {
        meter.step()?;
        let node_id = id_of(seed)?;
        let idx = usize::try_from(node_id).map_err(|_ovf| Error::Invariant)?;
        let slot = visited.get_mut(idx).ok_or(Error::Invariant)?;
        if !*slot {
            *slot = true;
            queue.push_back(node_id);
        }
    }
    let mut found = BTreeSet::new();
    while let Some(node_id) = queue.pop_front() {
        meter.step()?;
        let idx = usize::try_from(node_id).map_err(|_ovf| Error::Invariant)?;
        let edges = outgoing.get(idx).ok_or(Error::Invariant)?;
        meter.charge(edges.len())?;
        let node = *nodes.get(idx).ok_or(Error::Invariant)?;
        found.insert(node.clone());
        for &next in edges {
            let next_idx = usize::try_from(next).map_err(|_ovf| Error::Invariant)?;
            let slot = visited.get_mut(next_idx).ok_or(Error::Invariant)?;
            if !*slot {
                *slot = true;
                queue.push_back(next);
            }
        }
    }
    Ok((found, meter.steps()))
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
