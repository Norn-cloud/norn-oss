use std::collections::{BTreeMap, BTreeSet};

use super::Shape;

pub(super) type Class = (BTreeSet<usize>, BTreeSet<usize>);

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
        pair: (&'a Shape, &'a Shape),
        color: usize,
    ) -> Result<BTreeMap<usize, Groups<'a>>, String> {
        let mut labels = BTreeMap::<usize, Signature<'a>>::new();
        for node in self.blocks.get(&color).ok_or("missing structural class")? {
            let width = pair.0.graph.labels.len();
            let (graph, offset) = if *node < width {
                (&pair.0.graph, 0)
            } else {
                (&pair.1.graph, width)
            };
            if let Some(edges) = graph.edges.get(&node.saturating_sub(offset)) {
                for (&neighbor, roles) in edges {
                    labels
                        .entry(neighbor.saturating_add(offset))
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

fn component_sizes(shape: &Shape) -> BTreeMap<usize, usize> {
    let mut unvisited: BTreeSet<_> = shape
        .classes
        .values()
        .filter(|class| class.len() > 1)
        .flatten()
        .filter(|node| shape.graph.edges.contains_key(*node))
        .copied()
        .collect();
    let mut sizes = BTreeMap::new();
    while let Some(seed) = unvisited.pop_first() {
        let mut stack = vec![seed];
        let mut component = Vec::new();
        while let Some(node) = stack.pop() {
            component.push(node);
            if let Some(edges) = shape.graph.edges.get(&node) {
                stack.extend(edges.keys().filter(|next| unvisited.remove(*next)).copied());
            }
        }
        let size = component.len();
        sizes.extend(component.into_iter().map(|node| (node, size)));
    }
    sizes
}

pub(super) fn refine(left: &Shape, right: &Shape) -> Result<Vec<Class>, String> {
    let width = left.graph.labels.len();
    let mut seeds = BTreeMap::new();
    for (shape, offset) in [(left, 0), (right, width)] {
        let sizes = component_sizes(shape);
        for (label, nodes) in &shape.classes {
            for node in nodes {
                seeds
                    .entry((label, sizes.get(node).copied().unwrap_or_default()))
                    .or_insert_with(BTreeSet::new)
                    .insert(node.saturating_add(offset));
            }
        }
    }
    let mut partition = Partition::default();
    for nodes in seeds.into_values() {
        partition.insert(nodes);
    }
    while let Some(color) = partition.pending.pop_first() {
        for (block, groups) in partition.adjacent((left, right), color)? {
            partition.split(block, groups)?;
        }
    }
    Ok(partition
        .blocks
        .into_values()
        .map(|mut first| {
            let second = first
                .split_off(&width)
                .into_iter()
                .map(|id| id.saturating_sub(width))
                .collect();
            (first, second)
        })
        .collect())
}
