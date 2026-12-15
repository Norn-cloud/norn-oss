//! Health score and structured size, depth, and coupling findings.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ArtifactKind;

use super::index::{Bundle, string};
use super::{Diagnostic, HygieneConfig};

/// Dimension measured by a structural health finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HealthFindingKind {
    GodObject,
    DeepDependencyChain,
    HighCoupling,
    DependencyCycle,
}

impl HealthFindingKind {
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
    pub artifact_id: String,
    pub kind: HealthFindingKind,
    pub observed: usize,
    pub limit: usize,
    pub related_artifacts: Vec<String>,
}

impl HealthFinding {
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
    pub score: u8,
    pub artifact_count: usize,
    pub diagnostic_counts: BTreeMap<String, usize>,
    pub findings: Vec<HealthFinding>,
}

impl OntologyHealthScore {
    #[must_use]
    pub fn to_json_value(&self) -> serde_json::Value {
        serde_json::json!({
            "score": self.score,
            "artifactCount": self.artifact_count,
            "diagnosticCounts": self.diagnostic_counts,
            "findings": self.findings.iter().map(HealthFinding::to_json_value).collect::<Vec<_>>(),
        })
    }
}

type Edges = BTreeMap<usize, BTreeSet<usize>>;

pub(super) fn score(
    bundle: &Bundle<'_>,
    refs: &[BTreeSet<&str>],
    config: &HygieneConfig,
    diagnostics: &[Diagnostic],
) -> OntologyHealthScore {
    let (edges, mut findings) = dependency_graph(bundle, refs, config.max_object_fields);
    findings.extend(dependency_findings(bundle, &edges, config));
    findings.sort_unstable();
    let mut diagnostic_counts = BTreeMap::new();
    let mut score = 100_u8.saturating_sub(
        u8::try_from(findings.len().min(50))
            .unwrap_or(50)
            .saturating_mul(2),
    );
    for d in diagnostics {
        let count = diagnostic_counts
            .entry(d.code.as_str().to_owned())
            .or_insert(0_usize);
        *count = count.saturating_add(1);
        score = score.saturating_sub(if d.is_error() { 5 } else { 1 });
    }
    OntologyHealthScore {
        score,
        artifact_count: bundle.documents.len(),
        diagnostic_counts,
        findings,
    }
}

fn dependency_graph(
    bundle: &Bundle<'_>,
    refs: &[BTreeSet<&str>],
    max_fields: usize,
) -> (Edges, Vec<HealthFinding>) {
    let mut findings = Vec::new();
    let mut aliases = BTreeMap::<&str, Vec<usize>>::new();
    let mut ids = BTreeMap::<&str, Vec<usize>>::new();
    for (idx, doc) in bundle.documents.iter().enumerate() {
        ids.entry(doc.id).or_default().push(idx);
        if let Some(obj) = doc.object() {
            aliases.entry(obj.name).or_default().push(idx);
            if obj.properties.len() > max_fields {
                findings.push(HealthFinding {
                    artifact_id: doc.id.to_owned(),
                    kind: HealthFindingKind::GodObject,
                    observed: obj.properties.len(),
                    limit: max_fields,
                    related_artifacts: Vec::new(),
                });
            }
        }
        for key in ["actionId", "ruleId", "packId"] {
            if let Some(alias) = string(&doc.payload, key) {
                aliases.entry(alias).or_default().push(idx);
            }
        }
    }
    let edges = bundle
        .documents
        .iter()
        .enumerate()
        .map(|(idx, doc)| {
            let mut direct = BTreeSet::new();
            for dep in &doc.artifact.dependencies {
                direct.extend(
                    ids.get(dep.artifact_id.as_str())
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|t| {
                            bundle.documents.get(*t).is_some_and(|c| {
                                c.kind == dep.kind
                                    && dep
                                        .version
                                        .as_ref()
                                        .is_none_or(|v| v == &c.artifact.version)
                            })
                        }),
                );
            }
            for name in refs.get(idx).into_iter().flatten() {
                direct.extend(
                    ids.get(name)
                        .or_else(|| aliases.get(name))
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|t| *t != idx),
                );
            }
            (idx, direct)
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
    let (order, blocked) = crate::graph::topological_order(edges, |i| i);
    let mut heads = BTreeMap::<_, (usize, Option<usize>)>::new();
    for idx in order {
        let next = edges
            .get(&idx)
            .into_iter()
            .flatten()
            .copied()
            .max_by_key(|t| heads.get(t).map(|(d, _)| *d));
        let depth = next
            .and_then(|t| heads.get(&t))
            .map_or(0, |(d, _)| d.saturating_add(1));
        heads.insert(idx, (depth, next));
        if depth > config.max_dependency_depth
            && let Some(doc) = bundle.documents.get(idx)
            && (doc.kind == ArtifactKind::Law || doc.flow())
        {
            let chain = std::iter::successors(next, |t| heads.get(t).and_then(|(_, n)| *n));
            findings.push(HealthFinding {
                artifact_id: doc.id.to_owned(),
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
    for (&i, direct) in edges {
        for &t in direct {
            if i != t {
                neighbors.entry(i).or_default().insert(t);
                neighbors.entry(t).or_default().insert(i);
            }
        }
    }
    for (idx, related) in neighbors
        .into_iter()
        .filter(|(_, v)| v.len() > config.max_coupling)
    {
        if let Some(doc) = bundle.documents.get(idx) {
            findings.push(HealthFinding {
                artifact_id: doc.id.to_owned(),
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
        .filter_map(|v| bundle.documents.get(v).map(|d| d.id))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(str::to_owned)
        .collect()
}
