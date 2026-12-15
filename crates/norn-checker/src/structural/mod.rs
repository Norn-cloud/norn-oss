//! Unified Ring-0 Structural Checking Engine across all 9 Norn IR surfaces
//! (`#46`, `#30` `STRUCT-FP-1`, `#38`).

pub mod adapters;
mod declaration_duplicates;
mod duplicates;
mod entity;
pub mod index;
mod matching;
pub mod normalizer;
pub mod probe;
pub mod prover;

use std::collections::{BTreeMap, BTreeSet};

pub(super) fn has_in<T, Q>(set: &BTreeSet<T>, key: &Q) -> bool
where
    T: Ord + std::borrow::Borrow<Q>,
    Q: ?Sized + Ord,
{
    set.contains(key)
}

use norn_ir::ArtifactEnvelope;
use serde_json::{Value as JsonValue, json};

pub use adapters::{RelationFinding, ThresholdCliffFinding};
pub use duplicates::{
    NON_TRIVIAL_MIN_MEMBERS, NON_TRIVIAL_NEAR_DUPLICATE_BPS, NonTrivialDuplicate,
    NonTrivialDuplicateKind,
};
pub use index::{
    DEFAULT_WL_ROUNDS, StructuralCluster, StructuralEdge, StructuralGraph, StructuralIndex,
    StructuralNode, UnitKey, WlFingerprint, wl_fingerprint,
};
pub use matching::{BaseMatch, FeatureCount, FeatureDiff, MatchStats, NearDuplicateMatch};
pub use normalizer::{CanonicalNormalizer, NormExpr, NormalizedExpr};
pub use probe::{BoundaryProbe, ProbeEnv, ProbeValue, ProbeWitness, ThresholdCliff};
pub use prover::{RelationProof, RelationProver, SemanticRelation};

/// Default minimum Aroma Jaccard similarity (`70.00% = 7000 bps`).
pub const DEFAULT_NEAR_DUPLICATE_BPS: u32 = 7_000;

/// Default minimum directional base coverage (65%).
pub const DEFAULT_BASE_COVERAGE_BPS: u32 = 6_500;

/// Honest evidence classification (`AGENTS.md` evidence vocabulary).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StructuralEvidenceLevel {
    Structural,
    ExhaustiveFinite,
    Bounded,
    CheckedProof,
    Sampled,
    Refuted,
    Unknown,
}

impl StructuralEvidenceLevel {
    /// Stable wire identifier for JSON reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Structural => "structural",
            Self::ExhaustiveFinite => "exhaustive-finite",
            Self::Bounded => "bounded",
            Self::CheckedProof => "checked-proof",
            Self::Sampled => "sampled",
            Self::Refuted => "refuted",
            Self::Unknown => "unknown",
        }
    }
}

/// The 9 Norn IR surfaces plugged into the unified structural checking primitives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum IrSurface {
    Entity,
    Law,
    Decision,
    Action,
    Access,
    Mapping,
    QuestionMetric,
    Ui,
    Trace,
}

impl IrSurface {
    /// Stable wire identifier for JSON reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Entity => "entity",
            Self::Law => "law",
            Self::Decision => "decision",
            Self::Action => "action",
            Self::Access => "access",
            Self::Mapping => "mapping",
            Self::QuestionMetric => "question_metric",
            Self::Ui => "ui",
            Self::Trace => "trace",
        }
    }
}

/// One step in an execution/commit trace unit (9th IR surface).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceStep {
    pub kind: String,
    pub target: String,
    pub outcome: String,
}

/// Ordered execution/commit trace input for structural clustering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceUnit {
    pub id: String,
    pub steps: Vec<TraceStep>,
}

/// Complete unified structural analysis report across all 9 Norn IR surfaces.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StructuralReport {
    pub fingerprints: BTreeMap<UnitKey, String>,
    pub exact_clusters: Vec<StructuralCluster>,
    pub near_duplicates: Vec<NearDuplicateMatch>,
    pub base_matches: Vec<BaseMatch>,
    pub non_trivial_duplicates: Vec<NonTrivialDuplicate>,
    pub near_duplicate_stats: MatchStats,
    pub base_match_stats: MatchStats,
    pub exact_cluster_stats: MatchStats,
    pub relations: Vec<RelationFinding>,
    pub threshold_cliffs: Vec<ThresholdCliffFinding>,
    pub decode_errors: Vec<String>,
}

impl StructuralReport {
    /// Returns `true` iff every artifact decoded cleanly.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.decode_errors.is_empty()
    }

    /// Canonical `camelCase` JSON representation for CLI/WASM consumers.
    #[must_use]
    pub fn to_json_value(&self) -> JsonValue {
        let mut val = json!({
            "fingerprints": self.fingerprints.iter().map(|(k, fp)| json!({
                "surface": k.surface.as_str(),
                "id": k.id,
                "fingerprint": fp,
            })).collect::<Vec<_>>(),
            "exactClusters": self.exact_clusters.iter().map(|c| json!({
                "surface": c.surface.as_str(),
                "fingerprint": c.fingerprint,
                "members": c.members,
                "similarityBps": 10_000,
            })).collect::<Vec<_>>(),
            "nearDuplicates": self.near_duplicates.iter().map(NearDuplicateMatch::to_json).collect::<Vec<_>>(),
            "baseMatches": self.base_matches.iter().map(BaseMatch::to_json).collect::<Vec<_>>(),
            "nonTrivialDuplicates": self.non_trivial_duplicates.iter().map(NonTrivialDuplicate::to_json).collect::<Vec<_>>(),
            "comparisonStats": {
                "nearDuplicates": self.near_duplicate_stats.to_json(),
                "baseMatches": self.base_match_stats.to_json(),
                "exactClusters": self.exact_cluster_stats.to_json(),
            },
            "relations": self.relations.iter().map(|r| json!({
                "surface": r.surface.as_str(),
                "bucket": r.bucket,
                "leftId": r.left_id,
                "rightId": r.right_id,
                "relation": r.proof.relation.as_str(),
                "evidence": r.proof.evidence.as_str(),
                "detail": r.proof.detail,
            })).collect::<Vec<_>>(),
            "thresholdCliffs": self.threshold_cliffs.iter().map(|t| json!({
                "surface": t.surface.as_str(),
                "unitId": t.unit_id,
                "expression": t.expression,
                "variable": t.cliff.variable,
                "threshold": t.cliff.threshold.to_string(),
            })).collect::<Vec<_>>(),
        });
        if !self.decode_errors.is_empty()
            && let Some(map) = val.as_object_mut()
        {
            map.insert("decodeErrors".to_owned(), json!(self.decode_errors));
        }
        val
    }
}

/// Run the unified structural checking engine across an admitted artifact set.
#[must_use]
pub fn analyze_structural(artifacts: &[ArtifactEnvelope]) -> StructuralReport {
    analyze(artifacts, &[], &[])
}

/// Run the unified structural checking engine across an artifact set plus execution traces.
#[must_use]
pub fn analyze_structural_with_traces(
    artifacts: &[ArtifactEnvelope],
    traces: &[TraceUnit],
) -> StructuralReport {
    analyze(artifacts, &[], traces)
}

/// Analyze candidate units and compare them with the explicitly supplied base layer.
#[must_use]
pub fn analyze_structural_with_base(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> StructuralReport {
    analyze(artifacts, base, &[])
}

fn analyze(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    traces: &[TraceUnit],
) -> StructuralReport {
    let mut index = StructuralIndex::new();
    let mut predicates = Vec::new();
    let mut decode_errors = Vec::new();
    adapters::index_artifacts(
        artifacts,
        traces,
        &mut index,
        &mut predicates,
        &mut decode_errors,
    );
    let fingerprints = index
        .fingerprints()
        .iter()
        .map(|(k, fp)| (k.clone(), fp.graph_hash.clone()))
        .collect();
    let (exact_clusters, exact_cluster_stats) = index.checked_clusters();
    let (near_duplicates, near_duplicate_stats) =
        matching::peer_matches(&index, &exact_clusters, DEFAULT_NEAR_DUPLICATE_BPS);
    let mut base_index = StructuralIndex::new();
    adapters::index_artifacts(
        base,
        &[],
        &mut base_index,
        &mut Vec::new(),
        &mut decode_errors,
    );
    let (base_matches, base_match_stats) =
        matching::base_matches(&index, &base_index, DEFAULT_BASE_COVERAGE_BPS);
    let mut non_trivial_duplicates = duplicates::classify_non_trivial_duplicates(
        &index,
        &base_index,
        &exact_clusters,
        &near_duplicates,
        &base_matches,
    );
    non_trivial_duplicates.extend(declaration_duplicates::findings(
        artifacts,
        base,
        &exact_clusters,
        &near_duplicates,
        &base_matches,
    ));
    let relations = adapters::prove_bucket_relations(&predicates);
    let threshold_cliffs = adapters::find_threshold_cliffs(&predicates);
    StructuralReport {
        fingerprints,
        exact_clusters,
        near_duplicates,
        base_matches,
        non_trivial_duplicates,
        near_duplicate_stats,
        base_match_stats,
        exact_cluster_stats,
        relations,
        threshold_cliffs,
        decode_errors,
    }
}
