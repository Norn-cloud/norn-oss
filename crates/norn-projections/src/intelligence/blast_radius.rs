//! Directed causal reach and weak-connectivity failure points over typed Links.

use std::collections::{BTreeMap, VecDeque};

use petgraph::{
    Direction,
    algo::{articulation_points::articulation_points, kosaraju_scc},
    graph::{DiGraph, NodeIndex},
    visit::{EdgeRef, Reversed},
};
use serde::{Deserialize, Serialize};

use super::{
    IntelligenceError, ObjectRef, Receipt, Snapshot, identifier, invalid, receipt, unique,
};

/// Object and its governing Definition identity.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Node {
    pub object: ObjectRef,
    pub definition_id: String,
}

/// A dependency oriented from prerequisite to dependent.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Link {
    pub id: String,
    pub link_type: String,
    pub prerequisite: ObjectRef,
    pub dependent: ObjectRef,
}

/// Starting point for an impact query.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub enum Origin {
    Object(ObjectRef),
    Definition(String),
}

/// Shortest causal path. Objects and links are in causal order in either direction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CausalPath {
    pub objects: Vec<ObjectRef>,
    pub link_ids: Vec<String>,
}

/// One reached Object with the preceding Object and Link on its shortest path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reach {
    pub object: ObjectRef,
    pub toward_origin: ObjectRef,
    pub link_id: String,
    pub hops: usize,
}

/// Reachable Objects and topology hazards in the input graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BlastRadius {
    pub upstream: Vec<Reach>,
    pub downstream: Vec<Reach>,
    /// Removing one of these Objects increases the number of weak components.
    pub articulation_points: Vec<ObjectRef>,
    /// Strongly connected components with more than one node or a self-loop.
    pub cycle_components: Vec<Vec<ObjectRef>>,
}

impl BlastRadius {
    /// Recover one shortest causal path on demand from the compact reachability receipt.
    #[must_use]
    pub fn shortest_path(&self, object: &ObjectRef, direction: Direction) -> Option<CausalPath> {
        let reach = match direction {
            Direction::Incoming => &self.upstream,
            Direction::Outgoing => &self.downstream,
        };
        let find = |target: &ObjectRef| {
            reach
                .binary_search_by(|step| step.object.cmp(target))
                .ok()
                .and_then(|index| reach.get(index))
        };
        let mut step = find(object)?;
        let mut objects = vec![step.object.clone()];
        let mut link_ids = Vec::new();
        loop {
            link_ids.push(step.link_id.clone());
            objects.push(step.toward_origin.clone());
            if step.hops == 1 {
                break;
            }
            let previous = find(&step.toward_origin)?;
            if previous.hops.checked_add(1) != Some(step.hops) {
                return None;
            }
            step = previous;
        }
        if direction == Direction::Outgoing {
            objects.reverse();
            link_ids.reverse();
        }
        Some(CausalPath { objects, link_ids })
    }
}

/// Compute N-hop impact and graph-wide topology diagnostics. On ties, BFS
/// visits seeds, neighbors and parallel links in identity order.
pub fn project(
    snapshot: &Snapshot,
    nodes: &[Node],
    links: &[Link],
    origin: &Origin,
    max_hops: usize,
) -> Result<Receipt<BlastRadius>, IntelligenceError> {
    let mut nodes: Vec<_> = nodes.iter().collect();
    nodes.sort_by_key(|node| &node.object);
    let mut links: Vec<_> = links.iter().collect();
    links.sort_by_key(|link| &link.id);
    unique(links.iter().map(|link| link.id.as_str()))?;

    let mut graph = DiGraph::new();
    let mut indices = BTreeMap::new();
    let mut seeds = Vec::new();
    for node in &nodes {
        node.object.validate()?;
        identifier(&node.definition_id)?;
        let index = graph.add_node(&node.object);
        if indices.insert(&node.object, index).is_some() {
            return Err(invalid("duplicate graph Object"));
        }
        let matches = match origin {
            Origin::Object(object) => object == &node.object,
            Origin::Definition(id) => id == &node.definition_id,
        };
        if matches {
            seeds.push(index);
        }
    }
    if seeds.is_empty() {
        return Err(invalid("graph origin has no matching Object"));
    }
    for link in &links {
        identifier(&link.link_type)?;
        let from = indices.get(&link.prerequisite);
        let to = indices.get(&link.dependent);
        let (Some(&from), Some(&to)) = (from, to) else {
            return Err(invalid(format!("dangling Link {}", link.id)));
        };
        graph.add_edge(from, to, link.id.as_str());
    }

    let undirected = graph.clone().into_edge_type::<petgraph::Undirected>();
    let mut articulation_points: Vec<_> = articulation_points(&undirected)
        .into_iter()
        .filter_map(|index| graph.node_weight(index).map(|object| (*object).clone()))
        .collect();
    articulation_points.sort();
    let mut cycle_components: Vec<Vec<ObjectRef>> = kosaraju_scc(&graph)
        .into_iter()
        .filter(|group| {
            group.len() > 1
                || group
                    .first()
                    .is_some_and(|&index| graph.contains_edge(index, index))
        })
        .map(|group| {
            let mut objects: Vec<_> = group
                .into_iter()
                .filter_map(|index| graph.node_weight(index).map(|object| (*object).clone()))
                .collect();
            objects.sort();
            objects
        })
        .collect();
    cycle_components.sort();
    let evidence = BlastRadius {
        upstream: reach(&graph, &seeds, Direction::Incoming, max_hops),
        downstream: reach(&graph, &seeds, Direction::Outgoing, max_hops),
        articulation_points,
        cycle_components,
    };
    receipt(
        b"norn.intelligence.blast-radius.v1\0",
        snapshot,
        &(nodes, links, origin, max_hops),
        evidence,
    )
}

type Graph<'a> = DiGraph<&'a ObjectRef, &'a str>;

fn reach(
    graph: &Graph<'_>,
    seeds: &[NodeIndex],
    direction: Direction,
    max_hops: usize,
) -> Vec<Reach> {
    let mut queue: VecDeque<_> = seeds.iter().map(|&seed| (seed, 0_usize)).collect();
    let mut parents: BTreeMap<_, _> = seeds.iter().map(|&seed| (seed, None)).collect();
    while let Some((index, depth)) = queue.pop_front() {
        if depth == max_hops {
            continue;
        }
        let mut neighbors: Vec<_> = match direction {
            Direction::Outgoing => graph
                .edges(index)
                .map(|edge| (edge.target(), *edge.weight()))
                .collect(),
            Direction::Incoming => {
                use petgraph::visit::IntoEdges as _;
                Reversed(graph)
                    .edges(index)
                    .map(|edge| (edge.target(), *edge.weight()))
                    .collect()
            }
        };
        neighbors.sort_unstable();
        for (next, link) in neighbors {
            if let std::collections::btree_map::Entry::Vacant(slot) = parents.entry(next) {
                let hops = depth.saturating_add(1);
                slot.insert(Some((index, link, hops)));
                queue.push_back((next, hops));
            }
        }
    }

    parents
        .into_iter()
        .filter_map(|(end, parent)| {
            let (previous, link, hops) = parent?;
            Some(Reach {
                object: (*graph.node_weight(end)?).clone(),
                toward_origin: (*graph.node_weight(previous)?).clone(),
                link_id: link.to_owned(),
                hops,
            })
        })
        .collect()
}
