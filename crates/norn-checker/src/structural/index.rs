//! Primitive 2: [`StructuralIndex`] — Weisfeiler-Lehman (WL) graph
//! fingerprinting (`STRUCT-FP-1`, `#30`) and Aroma sparse structural indexing (`#46`).

use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};

use super::IrSurface;
pub use super::matching::NearDuplicateMatch;
use super::matching::{FeatureBag, MatchStats, peer_matches};

pub const DEFAULT_WL_ROUNDS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct StructuralNode {
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct StructuralEdge {
    pub from: usize,
    pub to: usize,
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StructuralGraph {
    pub nodes: Vec<StructuralNode>,
    pub edges: Vec<StructuralEdge>,
}

impl StructuralGraph {
    pub fn add_node(&mut self, label: impl Into<String>) -> usize {
        let idx = self.nodes.len();
        self.nodes.push(StructuralNode {
            label: label.into(),
        });
        idx
    }

    pub fn add_edge(&mut self, from: usize, to: usize, label: impl Into<String>) {
        self.edges.push(StructuralEdge {
            from,
            to,
            label: label.into(),
        });
    }

    pub(super) fn child(&mut self, parent: usize, edge: &str, label: impl Into<String>) -> usize {
        let idx = self.add_node(label);
        self.add_edge(parent, idx, edge);
        idx
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WlFingerprint {
    pub graph_hash: String,
    pub features: BTreeSet<String>,
    pub node_count: usize,
    pub edge_count: usize,
}

#[must_use]
pub fn wl_fingerprint(graph: &StructuralGraph, rounds: usize) -> WlFingerprint {
    refine(graph, rounds).0
}

fn refine(graph: &StructuralGraph, rounds: usize) -> (WlFingerprint, Vec<String>) {
    let n = graph.nodes.len();
    let (mut out_adj, mut in_adj) = (vec![Vec::new(); n], vec![Vec::new(); n]);
    for e in &graph.edges {
        if e.from < n && e.to < n {
            if let Some(s) = out_adj.get_mut(e.from) {
                s.push((e.label.as_str(), e.to));
            }
            if let Some(s) = in_adj.get_mut(e.to) {
                s.push((e.label.as_str(), e.from));
            }
        }
    }
    let mut colors: Vec<_> = graph
        .nodes
        .iter()
        .map(|node| hash_parts(["wl0", node.label.as_str()]))
        .collect();
    let (mut features, mut digests) = (
        BTreeSet::new(),
        Vec::with_capacity(rounds.saturating_add(1)),
    );
    record_round(&colors, &mut features, &mut digests);
    for round in 1..=rounds {
        let tag = format!("wl{round}");
        colors = (0..n)
            .map(|i| refine_node(&tag, i, &colors, &out_adj, &in_adj))
            .collect();
        record_round(&colors, &mut features, &mut digests);
    }
    let fp = WlFingerprint {
        graph_hash: hash_parts(digests.iter().map(String::as_str)),
        features,
        node_count: n,
        edge_count: graph.edges.len(),
    };
    (fp, colors)
}

fn refine_node(
    tag: &str,
    idx: usize,
    colors: &[String],
    out_adj: &[Vec<(&str, usize)>],
    in_adj: &[Vec<(&str, usize)>],
) -> String {
    let color = colors.get(idx).map_or("", String::as_str);
    let mut tags: Vec<String> = out_adj
        .get(idx)
        .into_iter()
        .flatten()
        .filter_map(|&(lbl, t)| colors.get(t).map(|c| format!("{lbl}>{c}")))
        .chain(
            in_adj
                .get(idx)
                .into_iter()
                .flatten()
                .filter_map(|&(lbl, s)| colors.get(s).map(|c| format!("{lbl}<{c}"))),
        )
        .collect();
    tags.sort();
    hash_parts(
        [tag, color]
            .into_iter()
            .chain(tags.iter().map(String::as_str)),
    )
}

fn record_round(colors: &[String], features: &mut BTreeSet<String>, digests: &mut Vec<String>) {
    let mut sorted: Vec<&str> = colors.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    features.extend(sorted.iter().map(|&c| c.to_owned()));
    digests.push(hash_parts(sorted));
}

fn hash_parts<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut hasher = Sha256::new();
    for (idx, part) in parts.into_iter().enumerate() {
        if idx > 0 {
            hasher.update(b"\x1f");
        }
        hasher.update(part.as_bytes());
    }
    norn_canonical::hex::encode(&hasher.finalize())
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnitKey {
    pub surface: IrSurface,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuralCluster {
    pub surface: IrSurface,
    pub fingerprint: String,
    pub members: Vec<String>,
}

#[derive(Debug)]
pub(super) struct IndexedUnit {
    graph: StructuralGraph,
    colors: Vec<String>,
    pub(super) features: FeatureBag,
    pub(super) contract: Option<super::entity::EntityContract>,
}

#[derive(Debug, Default)]
pub struct StructuralIndex {
    fingerprints: BTreeMap<UnitKey, WlFingerprint>,
    pub(super) units: BTreeMap<UnitKey, IndexedUnit>,
}

impl StructuralIndex {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(
        &mut self,
        surface: IrSurface,
        id: &str,
        graph: &StructuralGraph,
    ) -> WlFingerprint {
        self.insert_unit(surface, id, graph.clone(), None)
    }

    pub(super) fn insert_entity(&mut self, id: &str, shape: super::entity::EntityShape) {
        let _ = self.insert_unit(IrSurface::Entity, id, shape.graph, Some(shape.contract));
    }

    fn insert_unit(
        &mut self,
        surface: IrSurface,
        id: &str,
        graph: StructuralGraph,
        contract: Option<super::entity::EntityContract>,
    ) -> WlFingerprint {
        let (fp, colors) = refine(&graph, DEFAULT_WL_ROUNDS);
        let key = UnitKey {
            surface,
            id: id.to_owned(),
        };
        self.fingerprints.insert(key.clone(), fp.clone());
        let features = FeatureBag::from_graph(&graph);
        self.units.insert(
            key,
            IndexedUnit {
                graph,
                colors,
                features,
                contract,
            },
        );
        fp
    }

    #[must_use]
    pub const fn fingerprints(&self) -> &BTreeMap<UnitKey, WlFingerprint> {
        &self.fingerprints
    }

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
        let (mut stats, mut clusters) = (MatchStats::default(), Vec::new());
        for ((surface, fingerprint), bucket) in buckets {
            let mut groups: Vec<Vec<&UnitKey>> = Vec::new();
            for key in bucket {
                let (mut found, count) = (false, groups.len());
                for (idx, group) in groups.iter_mut().enumerate() {
                    if stats.compared == PAIR_BUDGET {
                        stats.budget_exhausted = true;
                        stats.omitted = stats.omitted.saturating_add(count.saturating_sub(idx));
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
            for g in groups.into_iter().filter(|g| g.len() > 1) {
                clusters.push(StructuralCluster {
                    surface,
                    fingerprint: fingerprint.clone(),
                    members: g.into_iter().map(|k| k.id.clone()).collect(),
                });
            }
        }
        (clusters, stats)
    }

    pub(super) fn verified_match(&self, left: &UnitKey, other: &Self, right: &UnitKey) -> bool {
        self.fingerprints
            .get(left)
            .zip(other.fingerprints.get(right))
            .is_some_and(|(l, r)| {
                l.graph_hash == r.graph_hash && self.bijection(left, other, right) == Some(true)
            })
    }

    fn bijection(&self, left: &UnitKey, other: &Self, right: &UnitKey) -> Option<bool> {
        checked_bijection(self.units.get(left)?, other.units.get(right)?)
    }

    #[must_use]
    pub fn near_duplicates(&self, min_similarity_bps: u32) -> Vec<NearDuplicateMatch> {
        peer_matches(self, &self.exact_clusters(), min_similarity_bps).0
    }
}

fn sort_strs(list: &mut [&str]) {
    list.sort_unstable();
}

fn edge_labels(graph: &StructuralGraph) -> BTreeMap<(usize, usize), Vec<&str>> {
    let mut labels: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for e in &graph.edges {
        labels
            .entry((e.from, e.to))
            .or_default()
            .push(e.label.as_str());
    }
    for list in labels.values_mut() {
        sort_strs(list);
    }
    labels
}

fn checked_bijection(lu: &IndexedUnit, ru: &IndexedUnit) -> Option<bool> {
    let (l, r) = (&lu.graph, &ru.graph);
    if l == r {
        return Some(true);
    }
    if l.nodes.len() != r.nodes.len() || l.edges.len() != r.edges.len() {
        return Some(false);
    }
    if l.nodes.len() > 128 || l.edges.len() > 1_024 {
        return None;
    }
    let mut choices: Vec<_> = l
        .nodes
        .iter()
        .zip(&lu.colors)
        .enumerate()
        .map(|(src, (n, c))| {
            let targets: Vec<_> = r
                .nodes
                .iter()
                .zip(&ru.colors)
                .enumerate()
                .filter_map(|(t, (o, oc))| (n == o && c == oc).then_some(t))
                .collect();
            (src, targets)
        })
        .collect();
    choices.sort_by_key(|(_, t)| t.len());
    Bijection {
        left: edge_labels(l),
        right: edge_labels(r),
        choices: &choices,
        remaining: 4_096,
    }
    .search(
        0,
        &mut Vec::with_capacity(l.nodes.len()),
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
        let Some(&(src, ref targets)) = self.choices.get(depth) else {
            return Some(true);
        };
        for &dst in targets {
            if super::has_in(used, &dst) {
                continue;
            }
            self.remaining = self.remaining.checked_sub(1)?;
            if self.left.get(&(src, src)) != self.right.get(&(dst, dst))
                || !assigned.iter().all(|&(f, t)| {
                    self.left.get(&(src, f)) == self.right.get(&(dst, t))
                        && self.left.get(&(f, src)) == self.right.get(&(t, dst))
                })
            {
                continue;
            }
            assigned.push((src, dst));
            used.insert(dst);
            if self.search(depth.saturating_add(1), assigned, used)? {
                return Some(true);
            }
            assigned.pop();
            used.remove(&dst);
        }
        Some(false)
    }
}
