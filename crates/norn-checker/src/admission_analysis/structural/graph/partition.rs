use std::collections::{BTreeMap, BTreeSet};

use super::{Graph, Shape};

type Blocks = BTreeMap<usize, BTreeSet<usize>>;
type Signature<'a> = Vec<&'a str>;
type Groups<'a> = BTreeMap<Signature<'a>, BTreeSet<usize>>;

#[derive(Default)]
struct Partition {
    blocks: Blocks,
    index: BTreeMap<usize, usize>,
    pending: BTreeSet<usize>,
}

impl Partition {
    fn insert(&mut self, nodes: BTreeSet<usize>) {
        let color = self.blocks.len();
        for &node in &nodes {
            self.index.insert(node, color);
        }
        self.blocks.insert(color, nodes);
        self.pending.insert(color);
    }

    fn adjacent<'a>(
        &self,
        graph: &'a Graph,
        color: usize,
    ) -> Result<BTreeMap<usize, Groups<'a>>, String> {
        let mut labels = BTreeMap::<usize, Signature<'a>>::new();
        for node in self.blocks.get(&color).ok_or("missing structural class")? {
            if let Some(edges) = graph.edges.get(node) {
                for (&neighbor, roles) in edges {
                    labels
                        .entry(neighbor)
                        .or_default()
                        .extend(roles.iter().map(String::as_str));
                }
            }
        }
        let mut splits = BTreeMap::<usize, Groups<'a>>::new();
        for (node, mut signature) in labels {
            let &block = self
                .index
                .get(&node)
                .ok_or("unclassified structural node")?;
            signature.sort_unstable();
            splits
                .entry(block)
                .or_default()
                .entry(signature)
                .or_default()
                .insert(node);
        }
        Ok(splits)
    }

    fn split(&mut self, color: usize, mut groups: Groups<'_>) -> Result<(), String> {
        let original = self
            .blocks
            .get_mut(&color)
            .ok_or("missing structural class")?;
        if groups.len() == 1
            && groups
                .values()
                .next()
                .is_some_and(|group| group.len() == original.len())
        {
            return Ok(());
        }
        for node in groups.values().flatten() {
            original.remove(node);
        }
        if !original.is_empty() {
            groups.insert(Vec::new(), std::mem::take(original));
        }
        let keep = groups
            .iter()
            .max_by_key(|(_, nodes)| nodes.len())
            .map(|(key, _)| key.clone())
            .ok_or("empty structural class")?;
        *original = groups.remove(&keep).ok_or("missing structural partition")?;
        for nodes in groups.into_values() {
            self.insert(nodes);
        }
        Ok(())
    }
}

pub(super) fn refine(shape: &Shape) -> Result<Blocks, String> {
    let mut partition = Partition::default();
    for nodes in shape.classes.values() {
        partition.insert(nodes.iter().copied().collect());
    }
    while let Some(color) = partition.pending.pop_first() {
        for (block, groups) in partition.adjacent(&shape.graph, color)? {
            partition.split(block, groups)?;
        }
    }
    Ok(partition.blocks)
}
