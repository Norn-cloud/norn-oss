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

/// Result of a fused metered upstream reachability + explanation traversal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpstreamExplanations {
    /// Reached node names in sorted order.
    pub reached: Vec<String>,
    /// Per reached node (same index as `reached`), the sorted root IDs that can reach it.
    pub triggered_by: Vec<Vec<String>>,
    /// Per reached node (same index as `reached`), the lexicographically smallest shortest path.
    pub best_via: Vec<Vec<String>>,
}

const UNVISITED: u32 = u32::MAX;
const ROOT_PARENT: u32 = u32::MAX - 1;

fn u32_to_usize(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

fn compute_reached_sccs<E>(
    reached_nodes: &[u32],
    parent: &[u32],
    dependents: &[Vec<u32>],
    step: &mut dyn FnMut() -> Result<(), E>,
) -> Result<(Vec<u32>, Vec<Vec<u32>>), E> {
    let n = parent.len();
    let mut index_of = vec![u32::MAX; n];
    let mut lowlink = vec![0u32; n];
    let mut on_stack = vec![false; n];
    let mut scc_of = vec![u32::MAX; n];
    let mut tarjan_stack: Vec<u32> = Vec::new();
    let mut call_stack: Vec<(u32, usize)> = Vec::new();
    let mut sccs: Vec<Vec<u32>> = Vec::new();
    let mut next_index: u32 = 0;

    for &start in reached_nodes {
        let start_idx = u32_to_usize(start);
        if index_of.get(start_idx).copied().unwrap_or(0) != u32::MAX {
            continue;
        }
        step()?;
        if let Some(slot) = index_of.get_mut(start_idx) {
            *slot = next_index;
        }
        if let Some(slot) = lowlink.get_mut(start_idx) {
            *slot = next_index;
        }
        next_index = next_index.saturating_add(1);
        tarjan_stack.push(start);
        if let Some(slot) = on_stack.get_mut(start_idx) {
            *slot = true;
        }
        call_stack.push((start, 0));

        while let Some(&(u, edge_pos)) = call_stack.last() {
            let u_idx = u32_to_usize(u);
            let next_v = dependents
                .get(u_idx)
                .and_then(|adj| adj.get(edge_pos))
                .copied();
            if let Some(v) = next_v {
                if let Some(top) = call_stack.last_mut() {
                    top.1 = edge_pos.saturating_add(1);
                }
                let v_idx = u32_to_usize(v);
                if parent.get(v_idx).copied().unwrap_or(UNVISITED) == UNVISITED {
                    continue;
                }
                step()?;
                let v_index = index_of.get(v_idx).copied().unwrap_or(0);
                if v_index == u32::MAX {
                    if let Some(slot) = index_of.get_mut(v_idx) {
                        *slot = next_index;
                    }
                    if let Some(slot) = lowlink.get_mut(v_idx) {
                        *slot = next_index;
                    }
                    next_index = next_index.saturating_add(1);
                    tarjan_stack.push(v);
                    if let Some(slot) = on_stack.get_mut(v_idx) {
                        *slot = true;
                    }
                    call_stack.push((v, 0));
                } else if on_stack.get(v_idx).copied().unwrap_or(false)
                    && let Some(slot) = lowlink.get_mut(u_idx)
                {
                    *slot = (*slot).min(v_index);
                }
            } else {
                call_stack.pop();
                let u_low = lowlink.get(u_idx).copied().unwrap_or(0);
                if let Some(&(p, _)) = call_stack.last()
                    && let Some(p_low) = lowlink.get_mut(u32_to_usize(p))
                {
                    *p_low = (*p_low).min(u_low);
                }
                let u_index = index_of.get(u_idx).copied().unwrap_or(0);
                if u_low == u_index {
                    let scc_id = u32::try_from(sccs.len()).unwrap_or(u32::MAX);
                    let mut members = Vec::new();
                    while let Some(w) = tarjan_stack.pop() {
                        step()?;
                        let w_idx = u32_to_usize(w);
                        if let Some(slot) = on_stack.get_mut(w_idx) {
                            *slot = false;
                        }
                        if let Some(slot) = scc_of.get_mut(w_idx) {
                            *slot = scc_id;
                        }
                        members.push(w);
                        if w == u {
                            break;
                        }
                    }
                    sccs.push(members);
                }
            }
        }
    }

    Ok((scc_of, sccs))
}

/// Propagate root reachability bits across the condensation DAG in topological order.
/// Returns `(scc_of, scc_bits, words_per_scc)` when `root_ids.len() > 1`.
fn propagate_root_triggers<E>(
    reached_nodes: &[u32],
    root_ids: &[u32],
    parent: &[u32],
    dependents: &[Vec<u32>],
    step: &mut dyn FnMut() -> Result<(), E>,
) -> Result<(Vec<u32>, Vec<u64>, usize), E> {
    let (scc_of, sccs) = compute_reached_sccs(reached_nodes, parent, dependents, step)?;
    let words = root_ids.len().div_ceil(64);
    let mut scc_bits = vec![0u64; sccs.len().saturating_mul(words)];
    for (root_pos, &root_id) in root_ids.iter().enumerate() {
        let scc_id = scc_of
            .get(u32_to_usize(root_id))
            .copied()
            .unwrap_or(u32::MAX);
        if scc_id != u32::MAX {
            let word = u32_to_usize(scc_id)
                .saturating_mul(words)
                .saturating_add(root_pos >> 6);
            if let Some(slot) = scc_bits.get_mut(word) {
                *slot |= 1u64 << (root_pos & 63);
            }
        }
    }
    // Tarjan emits SCCs in reverse topological order (sinks first), so iterating in reverse
    // visits SCCs in forward topological order.
    for scc_id in (0..sccs.len()).rev() {
        let src_base = scc_id.saturating_mul(words);
        let Some(members) = sccs.get(scc_id) else {
            continue;
        };
        for &u in members {
            let Some(adj) = dependents.get(u32_to_usize(u)) else {
                continue;
            };
            for &v in adj {
                let dst_scc = scc_of.get(u32_to_usize(v)).copied().unwrap_or(u32::MAX);
                if dst_scc == u32::MAX || u32_to_usize(dst_scc) == scc_id {
                    continue;
                }
                step()?;
                let dst_base = u32_to_usize(dst_scc).saturating_mul(words);
                for w in 0..words {
                    let src_val = scc_bits
                        .get(src_base.saturating_add(w))
                        .copied()
                        .unwrap_or(0);
                    if src_val != 0
                        && let Some(dst_slot) = scc_bits.get_mut(dst_base.saturating_add(w))
                    {
                        *dst_slot |= src_val;
                    }
                }
            }
        }
    }
    Ok((scc_of, scc_bits, words))
}

fn reconstruct_dense_path<E>(
    target: u32,
    parent: &[u32],
    names: &[&str],
    step: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Vec<String>, E> {
    let mut ids = Vec::new();
    let mut cursor = target;
    loop {
        step()?;
        ids.push(cursor);
        let p = parent
            .get(u32_to_usize(cursor))
            .copied()
            .unwrap_or(ROOT_PARENT);
        if p == ROOT_PARENT || p == UNVISITED {
            break;
        }
        cursor = p;
    }
    ids.reverse();
    let mut path = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(&name) = names.get(u32_to_usize(id)) {
            path.push(name.to_owned());
        }
    }
    Ok(path)
}

fn decode_triggers(
    node_id: u32,
    root_ids: &[u32],
    names: &[&str],
    scc_of: &[u32],
    scc_bits: &[u64],
    words: usize,
) -> Vec<String> {
    if let [single] = root_ids {
        return names
            .get(u32_to_usize(*single))
            .map_or_else(Vec::new, |&name| vec![name.to_owned()]);
    }
    let scc_id = scc_of
        .get(u32_to_usize(node_id))
        .copied()
        .unwrap_or(u32::MAX);
    if scc_id == u32::MAX {
        return Vec::new();
    }
    let base = u32_to_usize(scc_id).saturating_mul(words);
    let mut triggers = Vec::new();
    for w in 0..words {
        let mut bits = scc_bits.get(base.saturating_add(w)).copied().unwrap_or(0);
        while bits != 0 {
            let tz = u32_to_usize(bits.trailing_zeros());
            let root_pos = w.saturating_mul(64).saturating_add(tz);
            if let Some(&root_id) = root_ids.get(root_pos)
                && let Some(&name) = names.get(u32_to_usize(root_id))
            {
                triggers.push(name.to_owned());
            }
            bits &= bits.wrapping_sub(1);
        }
    }
    triggers
}

/// Fused single-pass metered upstream reachability and shortest explanation paths.
///
/// Replaces running `reachability` followed by `|roots|` separate BFS passes with one
/// multi-source BFS over dense `u32` IDs (preserving exact shortest + lexicographical
/// tie-breaking) and one Tarjan SCC + topological bitset pass for `triggered_by`.
pub fn upstream_explanations(
    nodes: &[&str],
    edges: &[(&str, &str)],
    roots: &[&str],
    budget: Budget,
) -> Result<UpstreamExplanations, Error<String>> {
    let mut meter = Meter::new(budget, nodes.len(), edges.len())?;
    let mut id_map: BTreeMap<&str, u32> = BTreeMap::new();
    for &node in nodes {
        meter.step()?;
        if id_map.insert(node, 0).is_some() {
            return Err(Error::DuplicateNode(node.to_owned()));
        }
    }
    let mut names: Vec<&str> = Vec::with_capacity(id_map.len());
    for (&name, slot) in &mut id_map {
        let id = u32::try_from(names.len()).map_err(|_ovf| Error::Invariant)?;
        *slot = id;
        names.push(name);
    }

    let mut dependents: Vec<Vec<u32>> = vec![Vec::new(); names.len()];
    for &(dependent, dependency) in edges {
        meter.step()?;
        let dep_id = id_map
            .get(dependent)
            .copied()
            .ok_or_else(|| Error::UnknownNode(dependent.to_owned()))?;
        let target_id = id_map
            .get(dependency)
            .copied()
            .ok_or_else(|| Error::UnknownNode(dependency.to_owned()))?;
        dependents
            .get_mut(u32_to_usize(target_id))
            .ok_or(Error::Invariant)?
            .push(dep_id);
    }
    for adj in &mut dependents {
        adj.sort_unstable();
        adj.dedup();
    }

    let mut root_ids: Vec<u32> = Vec::with_capacity(roots.len());
    for &root in roots {
        meter.step()?;
        let root_id = id_map
            .get(root)
            .copied()
            .ok_or_else(|| Error::UnknownNode(root.to_owned()))?;
        root_ids.push(root_id);
    }
    root_ids.sort_unstable();
    root_ids.dedup();

    // Multi-source BFS initialized with roots in strictly sorted lexicographical order.
    // Because each adjacency list is also sorted, the first discovery of every node
    // yields its lexicographically smallest shortest path from any root.
    let mut parent = vec![UNVISITED; names.len()];
    let mut queue = VecDeque::with_capacity(root_ids.len());
    for &root_id in &root_ids {
        if let Some(slot) = parent.get_mut(u32_to_usize(root_id)) {
            *slot = ROOT_PARENT;
        }
        queue.push_back(root_id);
    }

    let mut reached_ids: Vec<u32> = Vec::new();
    while let Some(u) = queue.pop_front() {
        meter.step()?;
        reached_ids.push(u);
        let adj = dependents.get(u32_to_usize(u)).ok_or(Error::Invariant)?;
        meter.charge(adj.len())?;
        for &v in adj {
            let slot = parent.get_mut(u32_to_usize(v)).ok_or(Error::Invariant)?;
            if *slot == UNVISITED {
                *slot = u;
                queue.push_back(v);
            }
        }
    }
    reached_ids.sort_unstable();

    let (scc_of, scc_bits, words) = if root_ids.len() > 1 {
        let mut step = || meter.step::<String>();
        propagate_root_triggers(&reached_ids, &root_ids, &parent, &dependents, &mut step)?
    } else {
        (Vec::new(), Vec::new(), 0)
    };

    let mut reached = Vec::with_capacity(reached_ids.len());
    let mut triggered_by = Vec::with_capacity(reached_ids.len());
    let mut best_via = Vec::with_capacity(reached_ids.len());
    for &node_id in &reached_ids {
        let name = *names.get(u32_to_usize(node_id)).ok_or(Error::Invariant)?;
        reached.push(name.to_owned());
        let mut step = || meter.step::<String>();
        best_via.push(reconstruct_dense_path(node_id, &parent, &names, &mut step)?);
        triggered_by.push(decode_triggers(
            node_id, &root_ids, &names, &scc_of, &scc_bits, words,
        ));
    }

    Ok(UpstreamExplanations {
        reached,
        triggered_by,
        best_via,
    })
}

pub fn explanation_paths<E>(
    roots: &BTreeSet<String>,
    edges: &BTreeSet<(String, String)>,
    step: &mut dyn FnMut() -> Result<(), E>,
) -> Result<ExplanationPaths, E> {
    let mut id_map: BTreeMap<&str, u32> = BTreeMap::new();
    for root in roots {
        id_map.insert(root.as_str(), 0);
    }
    for (dependent, dependency) in edges {
        step()?;
        id_map.insert(dependent.as_str(), 0);
        id_map.insert(dependency.as_str(), 0);
    }
    let mut names: Vec<&str> = Vec::with_capacity(id_map.len());
    for (&name, slot) in &mut id_map {
        *slot = u32::try_from(names.len()).unwrap_or(u32::MAX);
        names.push(name);
    }

    let mut dependents: Vec<Vec<u32>> = vec![Vec::new(); names.len()];
    for (dependent, dependency) in edges {
        if let (Some(&dep_id), Some(&target_id)) = (
            id_map.get(dependent.as_str()),
            id_map.get(dependency.as_str()),
        ) && let Some(adj) = dependents.get_mut(u32_to_usize(target_id))
        {
            adj.push(dep_id);
        }
    }
    // `edges` is sorted by `(dependent, dependency)`, so each `adj` is already sorted and unique.

    let mut root_ids: Vec<u32> = Vec::with_capacity(roots.len());
    for root in roots {
        if let Some(&root_id) = id_map.get(root.as_str()) {
            root_ids.push(root_id);
        }
    }

    let mut parent = vec![UNVISITED; names.len()];
    let mut queue = VecDeque::with_capacity(root_ids.len());
    for &root_id in &root_ids {
        if let Some(slot) = parent.get_mut(u32_to_usize(root_id)) {
            *slot = ROOT_PARENT;
        }
        queue.push_back(root_id);
    }

    let mut reached_ids: Vec<u32> = Vec::new();
    while let Some(u) = queue.pop_front() {
        step()?;
        reached_ids.push(u);
        if let Some(adj) = dependents.get(u32_to_usize(u)) {
            for &v in adj {
                step()?;
                if let Some(slot) = parent.get_mut(u32_to_usize(v))
                    && *slot == UNVISITED
                {
                    *slot = u;
                    queue.push_back(v);
                }
            }
        }
    }

    let (scc_of, scc_bits, words) = if root_ids.len() > 1 {
        propagate_root_triggers(&reached_ids, &root_ids, &parent, &dependents, step)?
    } else {
        (Vec::new(), Vec::new(), 0)
    };

    let mut triggered_by: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut best_via: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for &node_id in &reached_ids {
        let Some(&name) = names.get(u32_to_usize(node_id)) else {
            continue;
        };
        let path = reconstruct_dense_path(node_id, &parent, &names, step)?;
        let triggers: BTreeSet<String> =
            decode_triggers(node_id, &root_ids, &names, &scc_of, &scc_bits, words)
                .into_iter()
                .collect();
        best_via.insert(name.to_owned(), path);
        triggered_by.insert(name.to_owned(), triggers);
    }
    Ok((triggered_by, best_via))
}
