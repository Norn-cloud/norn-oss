use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound::{Excluded, Unbounded};

use super::{Graph, partition::Class};

type Options<'a> = (usize, &'a BTreeSet<usize>);

fn linked_order<'a>(graph: &Graph, classes: &'a [Class]) -> Vec<Options<'a>> {
    let mut sequence = Vec::new();
    let mut choices = BTreeMap::new();
    let mut seeds = Vec::new();
    for (nodes, peers) in classes {
        for &node in nodes {
            let Some(edges) = graph.edges.get(&node) else {
                continue;
            };
            if peers.len() == 1 {
                sequence.push((node, peers));
            } else {
                choices.insert(node, peers);
                seeds.push((peers.len(), std::cmp::Reverse(edges.len()), node));
            }
        }
    }
    seeds.sort_unstable();
    for (_, _, seed) in seeds {
        if !choices.contains_key(&seed) {
            continue;
        }
        let mut stack = vec![seed];
        while let Some(node) = stack.pop() {
            let Some(peers) = choices.remove(&node) else {
                continue;
            };
            sequence.push((node, peers));
            if let Some(edges) = graph.edges.get(&node) {
                stack.extend(edges.keys().filter(|k| choices.contains_key(*k)).copied());
            }
        }
    }
    sequence
}

#[derive(Default)]
struct Mapping {
    forward: BTreeMap<usize, usize>,
    reverse: BTreeMap<usize, usize>,
    trail: Vec<(usize, usize)>,
}

impl Mapping {
    fn choose(
        &self,
        first: &Graph,
        second: &Graph,
        (src, options): Options<'_>,
        after: Option<usize>,
    ) -> Option<usize> {
        let available = |dest: &usize| {
            !self.reverse.contains_key(dest)
                && first.consistent(second, &self.forward, src, *dest)
                && second.consistent(first, &self.reverse, *dest, src)
        };
        let range = (after.map_or(Unbounded, Excluded), Unbounded);
        let adjacent = first
            .edges
            .get(&src)?
            .keys()
            .filter_map(|other| self.forward.get(other))
            .filter_map(|dest| second.edges.get(dest))
            .min_by_key(|edges| edges.len());
        if let Some(edges) = adjacent.filter(|edges| edges.len() < options.len()) {
            edges
                .range(range)
                .map(|(&id, _)| id)
                .find(|id| options.contains(id) && available(id))
        } else {
            options.range(range).copied().find(available)
        }
    }
}

pub(super) fn matches(first: &Graph, second: &Graph, classes: &[Class]) -> Result<bool, String> {
    let order = linked_order(first, classes);
    let mut mapping = Mapping::default();
    let mut after = None;
    let mut retries = 4_096_usize;
    while let Some(&item) = order.get(mapping.trail.len()) {
        if let Some(dest) = mapping.choose(first, second, item, after) {
            if after.is_some() {
                retries = retries
                    .checked_sub(1)
                    .ok_or("structural correspondence unresolved")?;
            }
            mapping.forward.insert(item.0, dest);
            mapping.reverse.insert(dest, item.0);
            mapping.trail.push((item.0, dest));
            after = None;
        } else if let Some((previous, dest)) = mapping.trail.pop() {
            mapping.forward.remove(&previous);
            mapping.reverse.remove(&dest);
            after = Some(dest);
        } else {
            return Ok(false);
        }
    }
    Ok(true)
}
