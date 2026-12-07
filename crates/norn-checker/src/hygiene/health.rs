//! Health score and structured size, depth, and coupling findings.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ArtifactKind;

use super::index::{Bundle, references, string};
use super::{Diagnostic, HygieneConfig};

/// The dimension measured by a structural health finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HealthFindingKind {
    /// An object definition exceeds the configured field count.
    GodObject,
    /// A law or flow exceeds the configured dependency depth.
    DeepDependencyChain,
    /// An artifact has too many neighbors to split cleanly.
    HighCoupling,
    /// A dependency cycle prevents an acyclic split.
    DependencyCycle,
}

impl HealthFindingKind {
    /// Stable wire identifier for JSON reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GodObject => "god_object",
            Self::DeepDependencyChain => "deep_dependency_chain",
            Self::HighCoupling => "high_coupling",
            Self::DependencyCycle => "dependency_cycle",
        }
    }
}

/// Evidence for a size, depth, or coupling threshold.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct HealthFinding {
    /// The artifact whose structure exceeded the threshold.
    pub artifact_id: String,
    /// The measured dimension.
    pub kind: HealthFindingKind,
    /// Field count, depth, number of neighbors, or cycle size.
    pub observed: usize,
    /// Highest permitted value of the dimension.
    pub limit: usize,
    /// Related artifact ids in deterministic order.
    pub related_artifacts: Vec<String>,
}

impl HealthFinding {
    /// Serialize this finding into deterministic JSON for advisory reports.
    #[must_use]
    pub fn to_json_value(&self) -> serde_json::Value {
        serde_json::json!({
            "artifactId": self.artifact_id,
            "kind": self.kind.as_str(),
            "observed": self.observed,
            "limit": self.limit,
            "relatedArtifacts": self.related_artifacts,
        })
    }
}

/// Deterministic bundle-level health score and its inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OntologyHealthScore {
    /// Score from 0 to 100. Warnings cost 1, errors 5, and structural findings 2.
    pub score: u8,
    /// Number of scanned artifact envelopes.
    pub artifact_count: usize,
    /// Counts by reported diagnostic code across the five diagnostic passes.
    pub diagnostic_counts: BTreeMap<String, usize>,
    /// Size, dependency depth, and coupling evidence.
    pub findings: Vec<HealthFinding>,
}

impl OntologyHealthScore {
    /// Serialize this health score into deterministic JSON for advisory reports.
    #[must_use]
    pub fn to_json_value(&self) -> serde_json::Value {
        serde_json::json!({
            "score": self.score,
            "artifactCount": self.artifact_count,
            "diagnosticCounts": self.diagnostic_counts,
            "findings": self
                .findings
                .iter()
                .map(HealthFinding::to_json_value)
                .collect::<Vec<_>>(),
        })
    }
}

type Edges = BTreeMap<usize, BTreeSet<usize>>;

pub(super) fn score(
    bundle: &Bundle<'_>,
    config: &HygieneConfig,
    diagnostics: &[Diagnostic],
) -> OntologyHealthScore {
    let (edges, mut findings) = dependency_graph(bundle, config.max_object_fields);
    findings.extend(dependency_findings(bundle, &edges, config));
    findings.sort_unstable();
    let mut diagnostic_counts = BTreeMap::new();
    let mut score = 100_u8.saturating_sub(
        u8::try_from(findings.len().min(50))
            .unwrap_or(50)
            .saturating_mul(2),
    );
    for diagnostic in diagnostics {
        let count = diagnostic_counts
            .entry(diagnostic.code.as_str().to_owned())
            .or_insert(0_usize);
        *count = count.saturating_add(1);
        score = score.saturating_sub(if diagnostic.is_error() { 5 } else { 1 });
    }
    OntologyHealthScore {
        score,
        artifact_count: bundle.documents.len(),
        diagnostic_counts,
        findings,
    }
}

fn dependency_graph(bundle: &Bundle<'_>, max_fields: usize) -> (Edges, Vec<HealthFinding>) {
    let mut findings = Vec::new();
    let mut aliases = BTreeMap::<&str, Vec<usize>>::new();
    let mut ids = BTreeMap::<&str, Vec<usize>>::new();
    for (index, document) in bundle.documents.iter().enumerate() {
        ids.entry(document.id).or_default().push(index);
        if let Some(object) = document.object() {
            aliases.entry(object.name).or_default().push(index);
            if object.properties.len() > max_fields {
                findings.push(HealthFinding {
                    artifact_id: document.id.to_owned(),
                    kind: HealthFindingKind::GodObject,
                    observed: object.properties.len(),
                    limit: max_fields,
                    related_artifacts: Vec::new(),
                });
            }
        }
        for key in ["actionId", "ruleId", "packId"] {
            if let Some(alias) = string(&document.payload, key) {
                aliases.entry(alias).or_default().push(index);
            }
        }
    }
    let edges = bundle
        .documents
        .iter()
        .enumerate()
        .map(|(index, document)| {
            let mut direct = BTreeSet::new();
            for dependency in &document.artifact.dependencies {
                direct.extend(
                    ids.get(dependency.artifact_id.as_str())
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|target| {
                            bundle.documents.get(*target).is_some_and(|candidate| {
                                candidate.kind == dependency.kind
                                    && dependency.version.as_ref().is_none_or(|version| {
                                        version == &candidate.artifact.version
                                    })
                            })
                        }),
                );
            }
            for name in references(&document.payload) {
                direct.extend(
                    ids.get(name)
                        .or_else(|| aliases.get(name))
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|target| *target != index),
                );
            }
            (index, direct)
        })
        .collect();
    (edges, findings)
}

fn dependency_findings(
    bundle: &Bundle<'_>,
    edges: &Edges,
    config: &HygieneConfig,
) -> Vec<HealthFinding> {
    let mut findings = Vec::new();
    let (order, blocked) = crate::graph::topological_order(edges, |index| index);
    let mut path_heads = BTreeMap::<_, (usize, Option<usize>)>::new();
    for index in order {
        let next = edges
            .get(&index)
            .into_iter()
            .flatten()
            .copied()
            .max_by_key(|target| path_heads.get(target).map(|(depth, _)| *depth));
        let depth = next
            .and_then(|target| path_heads.get(&target))
            .map_or(0, |(depth, _)| depth.saturating_add(1));
        path_heads.insert(index, (depth, next));
        if depth > config.max_dependency_depth
            && let Some(document) = bundle.documents.get(index)
            && (document.kind == ArtifactKind::Law || document.flow())
        {
            let chain = std::iter::successors(next, |target| {
                path_heads.get(target).and_then(|(_, next)| *next)
            });
            findings.push(HealthFinding {
                artifact_id: document.id.to_owned(),
                kind: HealthFindingKind::DeepDependencyChain,
                observed: depth,
                limit: config.max_dependency_depth,
                related_artifacts: names(bundle, chain),
            });
        }
    }
    for cycle in crate::graph::cycle_groups(edges, &blocked) {
        let observed = cycle.len();
        let related_artifacts = names(bundle, cycle);
        if let Some(artifact_id) = related_artifacts.first() {
            findings.push(HealthFinding {
                artifact_id: artifact_id.clone(),
                kind: HealthFindingKind::DependencyCycle,
                observed,
                limit: 0,
                related_artifacts,
            });
        }
    }
    let mut neighbors = Edges::new();
    for (&index, direct) in edges {
        for &target in direct {
            if index != target {
                neighbors.entry(index).or_default().insert(target);
                neighbors.entry(target).or_default().insert(index);
            }
        }
    }
    for (index, related) in neighbors
        .into_iter()
        .filter(|(_, vertices)| vertices.len() > config.max_coupling)
    {
        if let Some(document) = bundle.documents.get(index) {
            findings.push(HealthFinding {
                artifact_id: document.id.to_owned(),
                kind: HealthFindingKind::HighCoupling,
                observed: related.len(),
                limit: config.max_coupling,
                related_artifacts: names(bundle, related),
            });
        }
    }
    findings
}

fn names(bundle: &Bundle<'_>, vertices: impl IntoIterator<Item = usize>) -> Vec<String> {
    vertices
        .into_iter()
        .filter_map(|vertex| bundle.documents.get(vertex).map(|document| document.id))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(str::to_owned)
        .collect()
}
