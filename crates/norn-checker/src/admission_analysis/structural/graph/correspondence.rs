use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound::{Excluded, Unbounded};

use super::{Graph, partition::Class};

struct Step<'a> {
    node: usize,
    peers: &'a BTreeSet<usize>,
    parent: Option<usize>,
}

fn linked_order<'a>(graph: &Graph, classes: &'a [Class]) -> Vec<Step<'a>> {
    let mut sequence = Vec::new();
    let mut choices = BTreeMap::new();
    let mut seeds = Vec::new();
    for (nodes, peers) in classes {
        for &node in nodes {
            let Some(edges) = graph.edges.get(&node) else {
                continue;
            };
            if peers.len() == 1 {
                sequence.push(Step {
                    node,
                    peers,
                    parent: None,
                });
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
        let mut stack = vec![(seed, None)];
        while let Some((node, parent)) = stack.pop() {
            let Some(peers) = choices.remove(&node) else {
                continue;
            };
            let index = sequence.len();
            sequence.push(Step {
                node,
                peers,
                parent,
            });
            if let Some(edges) = graph.edges.get(&node) {
                stack.extend(
                    edges
                        .keys()
                        .filter(|k| choices.contains_key(*k))
                        .map(|&next| (next, Some(index))),
                );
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
    fn retry_parent(&mut self, parent: usize) -> Option<usize> {
        let mut rejected = None;
        while self.trail.len() > parent {
            let (src, dest) = self.trail.pop()?;
            self.forward.remove(&src);
            self.reverse.remove(&dest);
            rejected = Some(dest);
        }
        rejected
    }

    fn choose(
        &self,
        first: &Graph,
        second: &Graph,
        step: &Step<'_>,
        after: Option<usize>,
    ) -> Option<usize> {
        let (src, options) = (step.node, step.peers);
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
    while let Some(item) = order.get(mapping.trail.len()) {
        if let Some(dest) = mapping.choose(first, second, item, after) {
            if after.is_some() {
                retries = retries
                    .checked_sub(1)
                    .ok_or("structural correspondence unresolved")?;
            }
            mapping.forward.insert(item.node, dest);
            mapping.reverse.insert(dest, item.node);
            mapping.trail.push((item.node, dest));
            after = None;
        } else if let Some(parent) = item.parent {
            after = Some(
                mapping
                    .retry_parent(parent)
                    .ok_or("missing structural parent")?,
            );
        } else {
            return Ok(false);
        }
    }
    Ok(true)
}
