#![doc = " Small directed-graph helpers shared by the checks that order or bound a"]
#![doc = " graph: the artifact-set resolver (dependency order and cycles) and the"]
#![doc = " `RuleIR` v2 profile (JDM node order, cycles, and reachability)."]
#![doc = ""]
#![doc = " Vertices are `usize` indices; `edges` maps a vertex to the vertices it"]
#![doc = " points at. Hand-rolled on purpose: ring-0 `norn-checker` may not take a"]
#![doc = " graph crate (boundary registry), and these are the three textbook routines the"]
#![doc = " checks need, over graphs of at most a few thousand vertices."]

use std::collections::{BTreeMap, BTreeSet};

#[doc = " Reverse dependency edges without changing the vertex identities."]
pub(crate) fn dependents(
    requires: &BTreeMap<usize, BTreeSet<usize>>,
) -> BTreeMap<usize, BTreeSet<usize>> {
    let mut unlocks: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for (&vertex, before) in requires {
        for &first in before {
            unlocks.entry(first).or_default().insert(vertex);
        }
    }
    unlocks
}

#[doc = " Kahn's algorithm. `requires` maps every vertex (each vertex must be a key)"]
#[doc = " to the vertices that must come before it. Returns the vertices in order —"]
#[doc = " among the ready vertices, the smallest `key` first — and the vertices left"]
#[doc = " over, which are on or behind a cycle."]
#[must_use]
pub fn topological_order<K: Ord>(
    requires: &BTreeMap<usize, BTreeSet<usize>>,
    key: impl Fn(usize) -> K,
) -> (Vec<usize>, BTreeSet<usize>) {
    let mut pending: BTreeMap<usize, BTreeSet<usize>> = requires.clone();
    let unlocks = dependents(requires);
    let mut ready: BTreeSet<(K, usize)> = pending
        .iter()
        .filter(|(_, before)| before.is_empty())
        .map(|(&vertex, _)| (key(vertex), vertex))
        .collect();
    let mut order = Vec::new();
    while let Some((_, vertex)) = ready.pop_first() {
        pending.remove(&vertex);
        order.push(vertex);
        for &next in unlocks.get(&vertex).into_iter().flatten() {
            if let Some(before) = pending.get_mut(&next) {
                before.remove(&vertex);
                if before.is_empty() {
                    ready.insert((key(next), next));
                }
            }
        }
    }
    (order, pending.into_keys().collect())
}

#[doc = " The cycles among `blocked` (the leftovers of [`topological_order`]): each"]
#[doc = " strongly connected group of two or more vertices, or one vertex with an"]
#[doc = " edge to itself, found by Tarjan's SCC algorithm within `blocked`. Groups are"]
#[doc = " returned in the order of their smallest vertex; vertices that are only"]
#[doc = " behind a cycle belong to no group."]
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "iterative Tarjan SCC over blocked subgraph without recursion"
)]
pub fn cycle_groups(
    edges: &BTreeMap<usize, BTreeSet<usize>>,
    blocked: &BTreeSet<usize>,
) -> Vec<BTreeSet<usize>> {
    let nodes: Vec<usize> = blocked.iter().copied().collect();
    let n = nodes.len();
    if n == 0 {
        return Vec::new();
    }
    let id_map: BTreeMap<usize, usize> =
        nodes.iter().enumerate().map(|(idx, &v)| (v, idx)).collect();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut has_self_loop = vec![false; n];
    for (u_idx, &u) in nodes.iter().enumerate() {
        if let Some(targets) = edges.get(&u) {
            for &v in targets {
                if let Some(&v_idx) = id_map.get(&v) {
                    if v_idx == u_idx
                        && let Some(slot) = has_self_loop.get_mut(u_idx)
                    {
                        *slot = true;
                    }
                    if let Some(list) = adj.get_mut(u_idx) {
                        list.push(v_idx);
                    }
                }
            }
        }
    }

    let mut index_of = vec![usize::MAX; n];
    let mut lowlink = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut tarjan_stack: Vec<usize> = Vec::new();
    let mut call_stack: Vec<(usize, usize)> = Vec::new();
    let mut next_index: usize = 0;
    let mut groups_by_min: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();

    for start in 0..n {
        if index_of.get(start).copied().unwrap_or(0) != usize::MAX {
            continue;
        }
        if let Some(slot) = index_of.get_mut(start) {
            *slot = next_index;
        }
        if let Some(slot) = lowlink.get_mut(start) {
            *slot = next_index;
        }
        next_index = next_index.saturating_add(1);
        tarjan_stack.push(start);
        if let Some(slot) = on_stack.get_mut(start) {
            *slot = true;
        }
        call_stack.push((start, 0));

        while let Some(&(u, edge_pos)) = call_stack.last() {
            let next_v = adj.get(u).and_then(|list| list.get(edge_pos)).copied();
            if let Some(v) = next_v {
                if let Some(top) = call_stack.last_mut() {
                    top.1 = edge_pos.saturating_add(1);
                }
                let v_index = index_of.get(v).copied().unwrap_or(0);
                if v_index == usize::MAX {
                    if let Some(slot) = index_of.get_mut(v) {
                        *slot = next_index;
                    }
                    if let Some(slot) = lowlink.get_mut(v) {
                        *slot = next_index;
                    }
                    next_index = next_index.saturating_add(1);
                    tarjan_stack.push(v);
                    if let Some(slot) = on_stack.get_mut(v) {
                        *slot = true;
                    }
                    call_stack.push((v, 0));
                } else if on_stack.get(v).copied().unwrap_or(false)
                    && let Some(slot) = lowlink.get_mut(u)
                {
                    *slot = (*slot).min(v_index);
                }
            } else {
                call_stack.pop();
                let u_low = lowlink.get(u).copied().unwrap_or(0);
                if let Some(&(p, _)) = call_stack.last()
                    && let Some(p_low) = lowlink.get_mut(p)
                {
                    *p_low = (*p_low).min(u_low);
                }
                let u_index = index_of.get(u).copied().unwrap_or(0);
                if u_low == u_index {
                    let mut group = BTreeSet::new();
                    let mut min_idx = usize::MAX;
                    while let Some(w) = tarjan_stack.pop() {
                        if let Some(slot) = on_stack.get_mut(w) {
                            *slot = false;
                        }
                        min_idx = min_idx.min(w);
                        if let Some(&orig) = nodes.get(w) {
                            group.insert(orig);
                        }
                        if w == u {
                            break;
                        }
                    }
                    if group.len() >= 2
                        || (group.len() == 1 && has_self_loop.get(u).copied().unwrap_or(false))
                    {
                        groups_by_min.insert(min_idx, group);
                    }
                }
            }
        }
    }

    groups_by_min.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topological_order_matches_reachability_on_all_sixteen_two_vertex_graphs() {
        norn_testkit::finite::check_property(0_u8..16, |mask| {
            let bits = [
                [mask & 1 != 0, mask & 2 != 0],
                [mask & 4 != 0, mask & 8 != 0],
            ];
            let edges: BTreeMap<usize, BTreeSet<usize>> = (0..2)
                .map(|i| {
                    let row = bits.get(i).copied().unwrap_or([false; 2]);
                    let targets = (0..2)
                        .filter(|&j| row.get(j).copied().unwrap_or(false))
                        .collect();
                    (i, targets)
                })
                .collect();
            let mut reach = bits;
            for k in 0..2 {
                for i in 0..2 {
                    for j in 0..2 {
                        let via_k = reach
                            .get(i)
                            .and_then(|row| row.get(k))
                            .copied()
                            .unwrap_or(false)
                            && reach
                                .get(k)
                                .and_then(|row| row.get(j))
                                .copied()
                                .unwrap_or(false);
                        if let Some(cell) = reach.get_mut(i).and_then(|row| row.get_mut(j)) {
                            *cell |= via_k;
                        }
                    }
                }
            }
            let has_cycle = (0..2).any(|i| {
                reach
                    .get(i)
                    .and_then(|row| row.get(i))
                    .copied()
                    .unwrap_or(false)
            });
            let (order, blocked) = topological_order(&edges, |i| i);
            assert_eq!(blocked.is_empty(), !has_cycle, "mask {mask}");
            if blocked.is_empty() {
                assert_eq!(order.len(), 2, "mask {mask}");
                for (index, node) in order.iter().enumerate() {
                    let prefix = order.get(..index).unwrap_or(&[]);
                    for dependency in edges.get(node).into_iter().flatten() {
                        assert!(prefix.contains(dependency), "mask {mask}");
                    }
                }
            }
        });
    }
}
