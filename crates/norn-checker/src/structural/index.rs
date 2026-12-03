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
//! 2. An Aroma sparse inverted index over WL subtree features for fast
//!    sub-quadratic near-duplicate discovery and cross-pack clustering using
//!    exact integer Jaccard basis points (`0..=10_000`, zero float
//!    non-determinism).

use std::collections::{BTreeMap, BTreeSet};

use super::IrSurface;
use super::normalizer::sha256_hex;

/// Default number of Weisfeiler-Lehman neighborhood refinement rounds.
pub const DEFAULT_WL_ROUNDS: usize = 3;

/// Basis-point denominator (`10_000 = 100.00%`).
const BPS_SCALE: u128 = 10_000;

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
    /// Sparse set of WL subtree feature hashes (for Aroma inverted indexing).
    pub features: BTreeSet<String>,
    /// Number of nodes in the fingerprinted graph.
    pub node_count: usize,
    /// Number of edges in the fingerprinted graph.
    pub edge_count: usize,
}

/// Compute a deterministic `rounds`-iteration Weisfeiler-Lehman fingerprint.
#[must_use]
pub fn wl_fingerprint(graph: &StructuralGraph, rounds: usize) -> WlFingerprint {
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
    WlFingerprint {
        graph_hash,
        features,
        node_count: n,
        edge_count: graph.edges.len(),
    }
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

/// Aroma near-duplicate pair discovered via inverted feature index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NearDuplicateMatch {
    /// Shared IR surface.
    pub surface: IrSurface,
    /// First unit id (lexicographically smaller).
    pub left_id: String,
    /// Second unit id (lexicographically larger).
    pub right_id: String,
    /// Exact Jaccard similarity in basis points (`0..=10_000`).
    pub similarity_bps: u32,
    /// Number of shared WL subtree features.
    pub shared_features: usize,
    /// Total distinct WL subtree features across both units.
    pub union_features: usize,
}

/// Aroma-style sparse inverted index over [`WlFingerprint`] features.
#[derive(Debug, Default)]
pub struct StructuralIndex {
    fingerprints: BTreeMap<UnitKey, WlFingerprint>,
    postings: BTreeMap<(IrSurface, String), BTreeSet<String>>,
}

impl StructuralIndex {
    /// Create an empty structural index.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace an IR unit and its [`StructuralGraph`] in the index.
    pub fn insert(
        &mut self,
        surface: IrSurface,
        id: &str,
        graph: &StructuralGraph,
    ) -> WlFingerprint {
        let fp = wl_fingerprint(graph, DEFAULT_WL_ROUNDS);
        let key = UnitKey {
            surface,
            id: id.to_owned(),
        };
        if let Some(previous) = self.fingerprints.insert(key, fp.clone()) {
            for old_feature in &previous.features {
                let posting_key = (surface, old_feature.clone());
                let remove_empty = self.postings.get_mut(&posting_key).is_some_and(|ids| {
                    ids.remove(id);
                    ids.is_empty()
                });
                if remove_empty {
                    self.postings.remove(&posting_key);
                }
            }
        }
        for feature in &fp.features {
            self.postings
                .entry((surface, feature.clone()))
                .or_default()
                .insert(id.to_owned());
        }
        fp
    }

    /// Read all computed fingerprints in deterministic key order.
    #[must_use]
    pub const fn fingerprints(&self) -> &BTreeMap<UnitKey, WlFingerprint> {
        &self.fingerprints
    }

    /// Return all exact alpha-equivalent clusters (2+ units sharing a WL hash).
    #[must_use]
    pub fn exact_clusters(&self) -> Vec<StructuralCluster> {
        let mut by_hash: BTreeMap<(IrSurface, String), Vec<String>> = BTreeMap::new();
        for (key, fp) in &self.fingerprints {
            if fp.node_count == 0 {
                continue;
            }
            by_hash
                .entry((key.surface, fp.graph_hash.clone()))
                .or_default()
                .push(key.id.clone());
        }
        by_hash
            .into_iter()
            .filter_map(|((surface, fingerprint), mut members)| {
                members.sort();
                members.dedup();
                (members.len() >= 2).then_some(StructuralCluster {
                    surface,
                    fingerprint,
                    members,
                })
            })
            .collect()
    }

    /// Retrieve near-duplicate pairs (strictly below exact match, or all pairs
    /// at or above `min_similarity_bps`) via Aroma posting-list intersection.
    #[must_use]
    pub fn near_duplicates(&self, min_similarity_bps: u32) -> Vec<NearDuplicateMatch> {
        let mut pair_overlap: BTreeMap<(IrSurface, String, String), usize> = BTreeMap::new();
        for ((surface, _feature), ids) in &self.postings {
            if ids.len() < 2 || ids.len() > 64 {
                continue;
            }
            let list: Vec<&String> = ids.iter().collect();
            for (i, left) in list.iter().enumerate() {
                for right in list.iter().skip(i.saturating_add(1)) {
                    let count = pair_overlap
                        .entry((*surface, (*left).clone(), (*right).clone()))
                        .or_insert(0);
                    *count = count.saturating_add(1);
                }
            }
        }
        let mut matches = Vec::new();
        for (surface, left_id, right_id) in pair_overlap.into_keys() {
            let left_key = UnitKey {
                surface,
                id: left_id.clone(),
            };
            let right_key = UnitKey {
                surface,
                id: right_id.clone(),
            };
            let (Some(left_fp), Some(right_fp)) = (
                self.fingerprints.get(&left_key),
                self.fingerprints.get(&right_key),
            ) else {
                continue;
            };
            if left_fp.graph_hash == right_fp.graph_hash {
                continue;
            }
            let shared_features = left_fp.features.intersection(&right_fp.features).count();
            let union_features = left_fp
                .features
                .len()
                .saturating_add(right_fp.features.len())
                .saturating_sub(shared_features);
            if union_features == 0 {
                continue;
            }
            let bps_u128 = u128::try_from(shared_features)
                .unwrap_or(0)
                .saturating_mul(BPS_SCALE)
                .checked_div(u128::try_from(union_features).unwrap_or(1))
                .unwrap_or(0);
            let similarity_bps = u32::try_from(bps_u128).unwrap_or(10_000);
            if similarity_bps >= min_similarity_bps {
                matches.push(NearDuplicateMatch {
                    surface,
                    left_id,
                    right_id,
                    similarity_bps,
                    shared_features,
                    union_features,
                });
            }
        }
        matches.sort_by(|a, b| {
            b.similarity_bps
                .cmp(&a.similarity_bps)
                .then(a.surface.cmp(&b.surface))
                .then(a.left_id.cmp(&b.left_id))
                .then(a.right_id.cmp(&b.right_id))
        });
        matches
    }
}
