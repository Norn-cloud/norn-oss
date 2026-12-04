//! Primitive 2: [`StructuralIndex`] — Weisfeiler-Lehman (WL) graph
//! fingerprinting (`STRUCT-FP-1`, `#30`) and Aroma sparse structural feature
//! indexing (`#46`).
//!
//! Every Norn IR unit (entity schema, law, decision table, action, access
//! policy, mapping, question/metric, UI widget, or trace) lowers into a typed,
//! alpha-independent [`StructuralGraph`]. Iterative WL color refinement yields:
//!
//! 1. A 64-hex [`WlFingerprint`] invariant under renaming of entities,
//!    properties, states, or bindings (`STRUCT-FP-1`).
//! 2. A counted graph feature bag for bounded advisory matching.

use std::collections::{BTreeMap, BTreeSet};

use super::IrSurface;
pub use super::matching::NearDuplicateMatch;
use super::matching::{FeatureBag, MatchStats, peer_matches};
use super::normalizer::sha256_hex;

/// Default number of Weisfeiler-Lehman neighborhood refinement rounds.
pub const DEFAULT_WL_ROUNDS: usize = 3;

/// One node in an alpha-independent structural graph.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct StructuralNode {
    /// Structural kind/type label (never a human identifier).
    pub label: String,
}

/// One typed directed edge in an alpha-independent structural graph.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct StructuralEdge {
    /// Source node index.
    pub from: usize,
    /// Target node index.
    pub to: usize,
    /// Edge role label (e.g. `has_property`, `transition`, `guards`).
    pub label: String,
}

/// Alpha-independent labeled directed graph representing one IR unit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StructuralGraph {
    /// Graph nodes.
    pub nodes: Vec<StructuralNode>,
    /// Directed labeled edges.
    pub edges: Vec<StructuralEdge>,
}

impl StructuralGraph {
    /// Push a node and return its index.
    pub fn add_node(&mut self, label: impl Into<String>) -> usize {
        let idx = self.nodes.len();
        self.nodes.push(StructuralNode {
            label: label.into(),
        });
        idx
    }

    /// Push a directed edge between two existing node indices.
    pub fn add_edge(&mut self, from: usize, to: usize, label: impl Into<String>) {
        self.edges.push(StructuralEdge {
            from,
            to,
            label: label.into(),
        });
    }
}

/// Deterministic Weisfeiler-Lehman fingerprint (`STRUCT-FP-1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WlFingerprint {
    /// 64-hex SHA-256 hash of the refined WL color histogram across all rounds.
    pub graph_hash: String,
    /// Distinct WL subtree hashes, retained with the fingerprint.
    pub features: BTreeSet<String>,
    /// Number of nodes in the fingerprinted graph.
    pub node_count: usize,
    /// Number of edges in the fingerprinted graph.
    pub edge_count: usize,
}

/// Compute a deterministic `rounds`-iteration Weisfeiler-Lehman fingerprint.
#[must_use]
pub fn wl_fingerprint(graph: &StructuralGraph, rounds: usize) -> WlFingerprint {
    refine(graph, rounds).0
}

fn refine(graph: &StructuralGraph, rounds: usize) -> (WlFingerprint, Vec<String>) {
    let n = graph.nodes.len();
    let mut out_adj: Vec<Vec<(&str, usize)>> = vec![Vec::new(); n];
    let mut in_adj: Vec<Vec<(&str, usize)>> = vec![Vec::new(); n];
    for edge in &graph.edges {
        if edge.from < n && edge.to < n {
            if let Some(slot) = out_adj.get_mut(edge.from) {
                slot.push((edge.label.as_str(), edge.to));
            }
            if let Some(slot) = in_adj.get_mut(edge.to) {
                slot.push((edge.label.as_str(), edge.from));
            }
        }
    }

    let mut colors: Vec<String> = graph
        .nodes
        .iter()
        .map(|node| hash_parts(&["wl0", node.label.as_str()]))
        .collect();
    let mut features = BTreeSet::new();
    let mut round_digests = Vec::with_capacity(rounds.saturating_add(1));

    record_round(&colors, &mut features, &mut round_digests);
    for round in 1..=rounds {
        let mut next_colors = Vec::with_capacity(n);
        let round_tag = format!("wl{round}");
        for (idx, color) in colors.iter().enumerate() {
            let mut neighbor_tags: Vec<String> =
                out_adj
                    .get(idx)
                    .into_iter()
                    .flatten()
                    .filter_map(|&(edge_label, target)| {
                        colors
                            .get(target)
                            .map(|target_color| format!("{edge_label}>{target_color}"))
                    })
                    .chain(in_adj.get(idx).into_iter().flatten().filter_map(
                        |&(edge_label, source)| {
                            colors
                                .get(source)
                                .map(|source_color| format!("{edge_label}<{source_color}"))
                        },
                    ))
                    .collect();
            neighbor_tags.sort();
            let mut parts: Vec<&str> = Vec::with_capacity(neighbor_tags.len().saturating_add(2));
            parts.push(round_tag.as_str());
            parts.push(color.as_str());
            for tag in &neighbor_tags {
                parts.push(tag.as_str());
            }
            next_colors.push(hash_parts(&parts));
        }
        colors = next_colors;
        record_round(&colors, &mut features, &mut round_digests);
    }

    let refs: Vec<&str> = round_digests.iter().map(String::as_str).collect();
    let graph_hash = hash_parts(&refs);
    (
        WlFingerprint {
            graph_hash,
            features,
            node_count: n,
            edge_count: graph.edges.len(),
        },
        colors,
    )
}

fn record_round(colors: &[String], features: &mut BTreeSet<String>, digests: &mut Vec<String>) {
    let mut sorted: Vec<&str> = colors.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    for &c in &sorted {
        features.insert(c.to_owned());
    }
    digests.push(hash_parts(&sorted));
}

fn hash_parts(parts: &[&str]) -> String {
    let mut buf = String::new();
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            buf.push('\x1f');
        }
        buf.push_str(part);
    }
    sha256_hex(buf.as_bytes())
}

/// Unique key identifying one indexed IR unit.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnitKey {
    /// Which of the 9 Norn IR surfaces this unit came from.
    pub surface: IrSurface,
    /// Stable unit identifier (e.g. `billing.Invoice`, `law.positive_total`).
    pub id: String,
}

/// Fingerprint-match cluster sharing one bidirectional [`WlFingerprint::graph_hash`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuralCluster {
    /// IR surface shared by the cluster members.
    pub surface: IrSurface,
    /// Shared WL fingerprint digest (`STRUCT-FP-1`).
    pub fingerprint: String,
    /// Deterministically sorted member unit ids (always length >= 2).
    pub members: Vec<String>,
}

#[derive(Debug)]
pub(super) struct IndexedUnit {
    graph: StructuralGraph,
    colors: Vec<String>,
    pub(super) features: FeatureBag,
    pub(super) contract: Option<super::entity::EntityContract>,
}

/// Structural fingerprints and feature bags for one layer.
#[derive(Debug, Default)]
pub struct StructuralIndex {
    fingerprints: BTreeMap<UnitKey, WlFingerprint>,
    pub(super) units: BTreeMap<UnitKey, IndexedUnit>,
    entity_shapes: BTreeMap<String, super::entity::EntityShape>,
}

impl StructuralIndex {
    /// Create an empty structural index.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace an IR unit and its graph in the index.
    pub fn insert(
        &mut self,
        surface: IrSurface,
        id: &str,
        graph: &StructuralGraph,
    ) -> WlFingerprint {
        let shape = (surface == IrSurface::Entity)
            .then(|| self.entity_shapes.remove(id))
            .flatten();
        let (graph, contract) = shape.map_or_else(
            || (graph.clone(), None),
            |shape| (shape.graph, Some(shape.contract)),
        );
        let (fp, colors) = refine(&graph, DEFAULT_WL_ROUNDS);
        let key = UnitKey {
            surface,
            id: id.to_owned(),
        };
        self.fingerprints.insert(key.clone(), fp.clone());
        self.units.insert(
            key,
            IndexedUnit {
                features: FeatureBag::from_graph(&graph),
                graph,
                colors,
                contract,
            },
        );
        fp
    }

    pub(super) fn with_entity_shapes(
        entity_shapes: BTreeMap<String, super::entity::EntityShape>,
    ) -> Self {
        Self {
            entity_shapes,
            ..Self::default()
        }
    }

    /// Read all computed fingerprints in deterministic key order.
    #[must_use]
    pub const fn fingerprints(&self) -> &BTreeMap<UnitKey, WlFingerprint> {
        &self.fingerprints
    }

    /// Return checked alpha-equivalence clusters from the WL hash buckets.
    #[must_use]
    pub fn exact_clusters(&self) -> Vec<StructuralCluster> {
        self.checked_clusters().0
    }

    pub(super) fn checked_clusters(&self) -> (Vec<StructuralCluster>, MatchStats) {
        const PAIR_BUDGET: usize = 4_096;
        let mut buckets: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (key, fp) in &self.fingerprints {
            if fp.node_count > 0 {
                buckets
                    .entry((key.surface, &fp.graph_hash))
                    .or_default()
                    .push(key);
            }
        }
        let mut stats = MatchStats::default();
        let mut clusters = Vec::new();
        for ((surface, fingerprint), bucket) in buckets {
            let mut groups: Vec<Vec<&UnitKey>> = Vec::new();
            for key in bucket {
                let mut found = false;
                let group_count = groups.len();
                for (idx, group) in groups.iter_mut().enumerate() {
                    if stats.compared == PAIR_BUDGET {
                        stats.budget_exhausted = true;
                        stats.omitted = stats
                            .omitted
                            .saturating_add(group_count.saturating_sub(idx));
                        break;
                    }
                    let Some(&rep) = group.first() else { continue };
                    stats.compared = stats.compared.saturating_add(1);
                    match self.bijection(rep, self, key) {
                        Some(true) => {
                            group.push(key);
                            found = true;
                            break;
                        }
                        Some(false) => {}
                        None => {
                            stats.budget_exhausted = true;
                            stats.omitted = stats.omitted.saturating_add(1);
                        }
                    }
                }
                if !found {
                    groups.push(vec![key]);
                }
            }
            clusters.extend(
                groups
                    .into_iter()
                    .filter(|group| group.len() > 1)
                    .map(|group| StructuralCluster {
                        surface,
                        fingerprint: fingerprint.clone(),
                        members: group.into_iter().map(|key| key.id.clone()).collect(),
                    }),
            );
        }
        (clusters, stats)
    }

    pub(super) fn verified_match(&self, left: &UnitKey, other: &Self, right: &UnitKey) -> bool {
        let (Some(left_fp), Some(right_fp)) =
            (self.fingerprints.get(left), other.fingerprints.get(right))
        else {
            return false;
        };
        left_fp.graph_hash == right_fp.graph_hash
            && self.bijection(left, other, right) == Some(true)
    }

    fn bijection(&self, left: &UnitKey, other: &Self, right: &UnitKey) -> Option<bool> {
        checked_bijection(self.units.get(left)?, other.units.get(right)?)
    }

    /// Retrieve bounded advisory Jaccard matches at or above the given score.
    #[must_use]
    pub fn near_duplicates(&self, min_similarity_bps: u32) -> Vec<NearDuplicateMatch> {
        peer_matches(self, &self.exact_clusters(), min_similarity_bps).0
    }
}

fn edge_labels(graph: &StructuralGraph) -> BTreeMap<(usize, usize), Vec<&str>> {
    let mut labels: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for edge in &graph.edges {
        labels
            .entry((edge.from, edge.to))
            .or_default()
            .push(edge.label.as_str());
    }
    for list in labels.values_mut() {
        list.sort_unstable();
    }
    labels
}

fn checked_bijection(left_unit: &IndexedUnit, right_unit: &IndexedUnit) -> Option<bool> {
    let (left, right) = (&left_unit.graph, &right_unit.graph);
    if left == right {
        return Some(true);
    }
    if left.nodes.len() != right.nodes.len() || left.edges.len() != right.edges.len() {
        return Some(false);
    }
    if left.nodes.len() > 128 || left.edges.len() > 1_024 {
        return None;
    }
    let mut choices: Vec<_> = left
        .nodes
        .iter()
        .zip(&left_unit.colors)
        .enumerate()
        .map(|(source, (node, color))| {
            let targets: Vec<_> = right
                .nodes
                .iter()
                .zip(&right_unit.colors)
                .enumerate()
                .filter_map(|(target, (other, other_color))| {
                    (node == other && color == other_color).then_some(target)
                })
                .collect();
            (source, targets)
        })
        .collect();
    choices.sort_by_key(|(_, targets)| targets.len());
    Bijection {
        left: edge_labels(left),
        right: edge_labels(right),
        choices: &choices,
        remaining: 4_096,
    }
    .search(
        0,
        &mut Vec::with_capacity(left.nodes.len()),
        &mut BTreeSet::new(),
    )
}

struct Bijection<'a> {
    left: BTreeMap<(usize, usize), Vec<&'a str>>,
    right: BTreeMap<(usize, usize), Vec<&'a str>>,
    choices: &'a [(usize, Vec<usize>)],
    remaining: usize,
}

impl Bijection<'_> {
    fn search(
        &mut self,
        depth: usize,
        assigned: &mut Vec<(usize, usize)>,
        used: &mut BTreeSet<usize>,
    ) -> Option<bool> {
        let Some((source, targets)) = self.choices.get(depth) else {
            return Some(true);
        };
        let source = *source;
        for &target in targets {
            if used.contains(&target) {
                continue;
            }
            self.remaining = self.remaining.checked_sub(1)?;
            if self.left.get(&(source, source)) != self.right.get(&(target, target))
                || assigned.iter().any(|&(from, to)| {
                    self.left.get(&(source, from)) != self.right.get(&(target, to))
                        || self.left.get(&(from, source)) != self.right.get(&(to, target))
                })
            {
                continue;
            }
            assigned.push((source, target));
            used.insert(target);
            if self.search(depth.saturating_add(1), assigned, used)? {
                return Some(true);
            }
            assigned.pop();
            used.remove(&target);
        }
        Some(false)
    }
}
