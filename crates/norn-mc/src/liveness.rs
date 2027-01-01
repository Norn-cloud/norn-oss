use std::collections::VecDeque;

use norn_ir::v2::claims::ClaimRef;

use crate::bitset::BitSet;
use crate::explore::{Compiled, Graph, Hop};
use crate::model::{FairnessMode, McError};
use crate::trace::{CounterexampleTrace, Property, ViolationKind, hops_trace};

struct Scc {
    min_node: usize,
    members: Vec<usize>,
}

struct TarjanScratch {
    index: Vec<usize>,
    low: Vec<usize>,
    on_stack: Vec<bool>,
    in_subset: Vec<u32>,
    subset_gen: u32,
    stack: Vec<usize>,
    work: Vec<(usize, usize)>,
}

impl TarjanScratch {
    fn new(len: usize) -> Self {
        Self {
            index: vec![usize::MAX; len],
            low: vec![usize::MAX; len],
            on_stack: vec![false; len],
            in_subset: vec![0; len],
            subset_gen: 0,
            stack: Vec::new(),
            work: Vec::new(),
        }
    }

    fn components(&mut self, graph: &Graph, nodes: &[usize]) -> Vec<Scc> {
        if nodes.is_empty() {
            return Vec::new();
        }
        self.subset_gen = self.subset_gen.wrapping_add(1);
        if self.subset_gen == 0 {
            self.in_subset.fill(0);
            self.subset_gen = 1;
        }
        let tag = self.subset_gen;
        for &node in nodes {
            if let Some(slot) = self.in_subset.get_mut(node) {
                *slot = tag;
            }
            if let Some(slot) = self.index.get_mut(node) {
                *slot = usize::MAX;
            }
            if let Some(slot) = self.low.get_mut(node) {
                *slot = usize::MAX;
            }
            if let Some(slot) = self.on_stack.get_mut(node) {
                *slot = false;
            }
        }
        self.stack.clear();
        self.work.clear();
        let mut next_id = 0_usize;
        let mut found = Vec::new();

        for &root in nodes {
            if self.index.get(root).copied() != Some(usize::MAX) {
                continue;
            }
            open_node(
                root,
                &mut next_id,
                &mut self.index,
                &mut self.low,
                &mut self.on_stack,
                &mut self.stack,
            );
            self.work.push((root, 0));
            while let Some(&(node, position)) = self.work.last() {
                let Some(&(_, target)) = graph.edges(node).get(position) else {
                    self.work.pop();
                    let low = self.low.get(node).copied().unwrap_or(usize::MAX);
                    if let Some(&(parent, _)) = self.work.last()
                        && let Some(p_low) = self.low.get_mut(parent)
                    {
                        *p_low = (*p_low).min(low);
                    }
                    if self.index.get(node).copied() == Some(low) {
                        let mut members = Vec::new();
                        let mut min_node = usize::MAX;
                        while let Some(top) = self.stack.pop() {
                            if let Some(slot) = self.on_stack.get_mut(top) {
                                *slot = false;
                            }
                            min_node = min_node.min(top);
                            members.push(top);
                            if top == node {
                                break;
                            }
                        }
                        found.push(Scc { min_node, members });
                    }
                    continue;
                };
                if let Some(top) = self.work.last_mut() {
                    top.1 = position.saturating_add(1);
                }
                if self.in_subset.get(target).copied() != Some(tag) {
                    continue;
                }
                let seen = self.index.get(target).copied().unwrap_or(usize::MAX);
                if seen == usize::MAX {
                    open_node(
                        target,
                        &mut next_id,
                        &mut self.index,
                        &mut self.low,
                        &mut self.on_stack,
                        &mut self.stack,
                    );
                    self.work.push((target, 0));
                } else if self.on_stack.get(target).copied().unwrap_or(false)
                    && let Some(u_low) = self.low.get_mut(node)
                {
                    *u_low = (*u_low).min(seen);
                }
            }
        }
        found.sort_by_key(|component| component.min_node);
        found
    }
}

fn open_node(
    node: usize,
    next_id: &mut usize,
    index: &mut [usize],
    low: &mut [usize],
    on_stack: &mut [bool],
    stack: &mut Vec<usize>,
) {
    let id = *next_id;
    *next_id = next_id.saturating_add(1);
    if let Some(slot) = index.get_mut(node) {
        *slot = id;
    }
    if let Some(slot) = low.get_mut(node) {
        *slot = id;
    }
    if let Some(slot) = on_stack.get_mut(node) {
        *slot = true;
    }
    stack.push(node);
}

struct RouteScratch {
    member_gen: Vec<u32>,
    cur_member: u32,
    seen_gen: Vec<u32>,
    cur_seen: u32,
    parent: Vec<Hop>,
    queue: VecDeque<usize>,
}

impl RouteScratch {
    fn new(len: usize) -> Self {
        Self {
            member_gen: vec![0; len],
            cur_member: 0,
            seen_gen: vec![0; len],
            cur_seen: 0,
            parent: vec![
                Hop {
                    from: 0,
                    step: 0,
                    to: 0,
                };
                len
            ],
            queue: VecDeque::new(),
        }
    }

    fn set_members(&mut self, members: &[usize]) -> u32 {
        self.cur_member = self.cur_member.wrapping_add(1);
        if self.cur_member == 0 {
            self.member_gen.fill(0);
            self.cur_member = 1;
        }
        let tag = self.cur_member;
        for &m in members {
            if let Some(slot) = self.member_gen.get_mut(m) {
                *slot = tag;
            }
        }
        tag
    }

    fn has_member(&self, node: usize, tag: u32) -> bool {
        self.member_gen.get(node).copied() == Some(tag)
    }

    fn route(
        &mut self,
        graph: &Graph,
        tag: u32,
        from: usize,
        to: usize,
        nonempty: bool,
    ) -> Option<Vec<Hop>> {
        if from == to && !nonempty {
            return Some(Vec::new());
        }
        self.cur_seen = self.cur_seen.wrapping_add(1);
        if self.cur_seen == 0 {
            self.seen_gen.fill(0);
            self.cur_seen = 1;
        }
        let seen = self.cur_seen;
        self.queue.clear();
        self.queue.push_back(from);
        while let Some(node) = self.queue.pop_front() {
            for &(step, target) in graph.edges(node) {
                if !self.has_member(target, tag) || self.seen_gen.get(target).copied() == Some(seen)
                {
                    continue;
                }
                if let Some(slot) = self.seen_gen.get_mut(target) {
                    *slot = seen;
                }
                if let Some(slot) = self.parent.get_mut(target) {
                    *slot = Hop {
                        from: node,
                        step,
                        to: target,
                    };
                }
                if target == to {
                    let mut hops = Vec::new();
                    let mut at = to;
                    while let Some(&hop) = self.parent.get(at) {
                        hops.push(hop);
                        at = hop.from;
                        if at == from {
                            break;
                        }
                    }
                    hops.reverse();
                    return Some(hops);
                }
                self.queue.push_back(target);
            }
        }
        None
    }
}

fn always_enabled(graph: &Graph, members: &[usize]) -> BitSet {
    let Some((&first, rest)) = members.split_first() else {
        return BitSet::empty();
    };
    let mut always = graph.enabled(first).cloned().unwrap_or_default();
    for &node in rest {
        if let Some(enabled) = graph.enabled(node) {
            always.intersect_with(enabled);
        } else {
            return BitSet::empty();
        }
    }
    always
}

fn ever_enabled(graph: &Graph, members: &[usize]) -> BitSet {
    let mut ever = BitSet::empty();
    for &node in members {
        if let Some(enabled) = graph.enabled(node) {
            ever.union_with(enabled);
        }
    }
    ever
}

fn fair(
    graph: &Graph,
    initial_nodes: Vec<usize>,
    fairness: FairnessMode,
    tarjan: &mut TarjanScratch,
    scratch: &mut RouteScratch,
) -> Option<Vec<usize>> {
    let mut worklist: Vec<Vec<usize>> = vec![initial_nodes];
    while let Some(nodes) = worklist.pop() {
        let sccs = tarjan.components(graph, &nodes);
        let mut deferred: Vec<Vec<usize>> = Vec::new();
        for component in sccs {
            let tag = scratch.set_members(&component.members);
            let mut has_inner_edge = component.members.len() > 1;
            let mut taken_steps = BitSet::empty();
            for &from in &component.members {
                for &(step, to) in graph.edges(from) {
                    if scratch.has_member(to, tag) {
                        has_inner_edge = true;
                        taken_steps.insert(step);
                    }
                }
            }
            if !has_inner_edge {
                continue;
            }
            match fairness {
                FairnessMode::None => return Some(component.members),
                FairnessMode::WeakFairness => {
                    if always_enabled(graph, &component.members).is_subset_of(&taken_steps) {
                        return Some(component.members);
                    }
                }
                FairnessMode::StrongFairness => {
                    let starved = ever_enabled(graph, &component.members).difference(&taken_steps);
                    if starved.is_empty() {
                        return Some(component.members);
                    }
                    let rest: Vec<usize> = component
                        .members
                        .into_iter()
                        .filter(|&node| {
                            graph
                                .enabled(node)
                                .is_none_or(|set| !set.intersects(&starved))
                        })
                        .collect();
                    if !rest.is_empty() {
                        deferred.push(rest);
                    }
                }
            }
        }
        for sub in deferred.into_iter().rev() {
            worklist.push(sub);
        }
    }
    None
}

fn cycle(
    graph: &Graph,
    members: &[usize],
    entry: usize,
    fairness: FairnessMode,
    step_count: usize,
    scratch: &mut RouteScratch,
) -> Option<Vec<Hop>> {
    let tag = scratch.set_members(members);
    if fairness == FairnessMode::None {
        return scratch.route(graph, tag, entry, entry, true);
    }
    let mut rep_edge: Vec<Option<Hop>> = vec![None; step_count];
    for &from in members {
        for &(step, to) in graph.edges(from) {
            if scratch.has_member(to, tag)
                && let Some(slot) = rep_edge.get_mut(step)
                && slot.is_none()
            {
                *slot = Some(Hop { from, step, to });
            }
        }
    }
    let mut hops: Vec<Hop> = Vec::new();
    let mut at = entry;
    for edge in rep_edge.into_iter().flatten() {
        hops.extend(scratch.route(graph, tag, at, edge.from, false)?);
        hops.push(edge);
        at = edge.to;
    }
    let mut visited = vec![false; graph.len()];
    for hop in &hops {
        if let Some(slot) = visited.get_mut(hop.to) {
            *slot = true;
        }
    }
    if let Some(slot) = visited.get_mut(entry) {
        *slot = true;
    }
    for &node in members {
        if !visited.get(node).copied().unwrap_or(true) {
            let path = scratch.route(graph, tag, at, node, false)?;
            for hop in &path {
                if let Some(slot) = visited.get_mut(hop.to) {
                    *slot = true;
                }
            }
            hops.extend(path);
            at = node;
        }
    }
    hops.extend(scratch.route(graph, tag, at, entry, hops.is_empty())?);
    Some(hops)
}

fn lasso(
    compiled: &Compiled<'_>,
    initial: &crate::state::McState,
    graph: &Graph,
    claim: &ClaimRef,
    members: &[usize],
    fairness: FairnessMode,
    scratch: &mut RouteScratch,
) -> Result<CounterexampleTrace, McError> {
    let missing = || McError::Invalid("no lasso through a fair component".into());
    let entry = members
        .iter()
        .copied()
        .min_by_key(|&node| (graph.depth(node), node))
        .ok_or_else(missing)?;
    let mut hops = graph.path_to(entry);
    let start = hops.len();
    let steps = compiled.steps.len();
    hops.extend(cycle(graph, members, entry, fairness, steps, scratch).ok_or_else(missing)?);
    let mut trace = hops_trace(
        compiled,
        initial,
        graph,
        &hops,
        ViolationKind::Liveness,
        Property::Discharge {
            claim: claim.clone(),
        },
    )?;
    trace.lasso_start = Some(start);
    Ok(trace)
}

pub(crate) fn starvation(
    compiled: &Compiled<'_>,
    initial: &crate::state::McState,
    graph: &Graph,
    fairness: FairnessMode,
) -> Result<Option<CounterexampleTrace>, McError> {
    if compiled.linear_obj_ids.is_empty() {
        return Ok(None);
    }
    let mut tarjan = TarjanScratch::new(graph.len());
    let mut scratch = RouteScratch::new(graph.len());
    for (obj_id, claim) in &compiled.linear_obj_ids {
        let mut nodes = Vec::new();
        for node in 0..graph.len() {
            if compiled.layout.is_undischarged(graph.words(node), *obj_id) {
                nodes.push(node);
            }
        }
        if let Some(members) = fair(graph, nodes, fairness, &mut tarjan, &mut scratch) {
            return lasso(
                compiled,
                initial,
                graph,
                claim,
                &members,
                fairness,
                &mut scratch,
            )
            .map(Some);
        }
    }
    Ok(None)
}

pub(crate) struct LeadsToSpec<'a> {
    pub(crate) name: &'a str,
    pub(crate) bindings: &'a std::collections::BTreeMap<String, ClaimRef>,
    pub(crate) trigger: &'a crate::model::McProgram,
    pub(crate) response: &'a crate::model::McProgram,
}

fn rebuild_trigger_path(
    graph: &Graph,
    parent_from_p: &[Option<(usize, usize)>],
    target: usize,
) -> Vec<Hop> {
    let mut suffix = Vec::new();
    let mut cursor = target;
    while let Some((prev, step)) = parent_from_p.get(cursor).copied().flatten() {
        suffix.push(Hop {
            from: prev,
            step,
            to: cursor,
        });
        cursor = prev;
    }
    suffix.reverse();
    let mut hops = graph.path_to(cursor);
    hops.extend(suffix);
    hops
}

pub(crate) fn leads_to(
    compiled: &Compiled<'_>,
    initial: &crate::state::McState,
    graph: &Graph,
    spec: &LeadsToSpec<'_>,
    fairness: FairnessMode,
) -> Result<Option<CounterexampleTrace>, McError> {
    let n = graph.len();
    let mut is_p = vec![false; n];
    let mut is_q = vec![false; n];
    for node in 0..n {
        let state = compiled.layout.decode(graph.words(node))?;
        let p_holds = crate::state::eval_bool(spec.trigger, spec.bindings, &state)
            .map_err(|prop| McError::Invalid(format!("leads_to trigger fault: {prop:?}")))?;
        let q_holds = crate::state::eval_bool(spec.response, spec.bindings, &state)
            .map_err(|prop| McError::Invalid(format!("leads_to response fault: {prop:?}")))?;
        if let Some(slot) = is_p.get_mut(node) {
            *slot = p_holds;
        }
        if let Some(slot) = is_q.get_mut(node) {
            *slot = q_holds;
        }
    }

    let mut visited = vec![false; n];
    let mut parent_from_p: Vec<Option<(usize, usize)>> = vec![None; n];
    let mut queue = VecDeque::new();
    for node in 0..n {
        if is_p.get(node).copied().unwrap_or(false) && !is_q.get(node).copied().unwrap_or(false) {
            if let Some(slot) = visited.get_mut(node) {
                *slot = true;
            }
            queue.push_back(node);
        }
    }
    let mut avoid_q = Vec::new();
    while let Some(node) = queue.pop_front() {
        avoid_q.push(node);
        if graph.is_expanded(node) && graph.edges(node).is_empty() {
            let hops = rebuild_trigger_path(graph, &parent_from_p, node);
            return hops_trace(
                compiled,
                initial,
                graph,
                &hops,
                ViolationKind::Liveness,
                Property::Law {
                    name: spec.name.to_owned(),
                },
            )
            .map(Some);
        }
        for &(step, target) in graph.edges(node) {
            if !is_q.get(target).copied().unwrap_or(false)
                && !visited.get(target).copied().unwrap_or(true)
            {
                if let Some(slot) = visited.get_mut(target) {
                    *slot = true;
                }
                if let Some(slot) = parent_from_p.get_mut(target) {
                    *slot = Some((node, step));
                }
                queue.push_back(target);
            }
        }
    }

    let mut tarjan = TarjanScratch::new(n);
    let mut scratch = RouteScratch::new(n);
    if let Some(members) = fair(graph, avoid_q, fairness, &mut tarjan, &mut scratch) {
        let missing = || McError::Invalid("no lasso through leads_to component".into());
        let entry = members
            .iter()
            .copied()
            .min_by_key(|&node| (graph.depth(node), node))
            .ok_or_else(missing)?;
        let mut hops = rebuild_trigger_path(graph, &parent_from_p, entry);
        let start = hops.len();
        hops.extend(
            cycle(
                graph,
                &members,
                entry,
                fairness,
                compiled.steps.len(),
                &mut scratch,
            )
            .ok_or_else(missing)?,
        );
        let mut trace = hops_trace(
            compiled,
            initial,
            graph,
            &hops,
            ViolationKind::Liveness,
            Property::Law {
                name: spec.name.to_owned(),
            },
        )?;
        trace.lasso_start = Some(start);
        return Ok(Some(trace));
    }
    Ok(None)
}
