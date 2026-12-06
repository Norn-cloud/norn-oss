//! Unified Ring-0 Structural Checking Engine across all 9 Norn IR surfaces
//! (`#46`, `#30` `STRUCT-FP-1`, `#38`).
//!
//! Built from four composable, pure, deterministic primitives:
//!
//! 1. [`CanonicalNormalizer`] ([`normalizer`]): alpha-renaming + algebraic /
//!    boolean canonicalization.
//! 2. [`StructuralIndex`] ([`index`]): Weisfeiler-Lehman (WL) graph
//!    fingerprinting (`STRUCT-FP-1`, `#30`) + Aroma sparse inverted index for
//!    exact and near-duplicate cross-pack clustering.
//! 3. [`BoundaryProbe`] ([`probe`]): deterministic boundary & threshold-cliff
//!    probing (`T - 1` vs `T` smurfing/structuring witnesses).
//! 4. [`RelationProver`] ([`prover`]): exact interval/boolean relation solver
//!    (`Equivalent ⟺`, `Subsumes ⟹`, `SubsumedBy ⟸`, `Contradictory UNSAT`,
//!    `Overlapping`, `Unknown`) with honest [`StructuralEvidenceLevel`] labels.

pub mod adapters;
mod declaration_duplicates;
mod duplicates;
mod entity;
pub mod index;
mod matching;
pub mod normalizer;
pub mod probe;
pub mod prover;
mod tests;

use std::collections::BTreeMap;

use norn_ir::ArtifactEnvelope;
use serde_json::{Map, Value as JsonValue, json};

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
    /// Proven directly from canonical structural/AST identity.
    Structural,
    /// Proven by exhaustive enumeration of a finite domain.
    ExhaustiveFinite,
    /// Checked up to an explicit bound.
    Bounded,
    /// Proven by an exact algebraic/interval decision procedure.
    CheckedProof,
    /// Sampled over bounded probes without finding a counterexample.
    Sampled,
    /// Refuted by a concrete counterexample witness.
    Refuted,
    /// Undecided within current solver coverage.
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
    /// Entity / Schema IR (`ObjectTypeDef`, `InterfaceDef`, `STRUCT-FP-1` `#30`).
    Entity,
    /// Declarative Law IR (`LawIR`).
    Law,
    /// Decision / Flow tables (`RuleIR v2` / JDM).
    Decision,
    /// Action IR (`ActionRoot`).
    Action,
    /// Access / Security Policies (`PolicyRoot` / `AccessIr`).
    Access,
    /// Mapping IR (`MappingPayload`).
    Mapping,
    /// Question & Metric IR (`DerivedPayload`).
    QuestionMetric,
    /// UI Widget IR (`WidgetRoot`, `#38`).
    Ui,
    /// Execution / Commit Trace graph (`TraceUnit`).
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
    /// Step category (e.g. `action`, `transition`, `decision`, `law_check`).
    pub kind: String,
    /// Target object/rule/action identifier (omitted from alpha-independent node color).
    pub target: String,
    /// Outcome label (e.g. `committed`, `refused`, `replayed`).
    pub outcome: String,
}

/// Ordered execution/commit trace input for structural clustering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceUnit {
    /// Stable trace identifier.
    pub id: String,
    /// Ordered steps in the trace.
    pub steps: Vec<TraceStep>,
}

/// Complete unified structural analysis report across all 9 Norn IR surfaces.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StructuralReport {
    /// `(surface, id)` → 64-hex WL fingerprint (`STRUCT-FP-1`).
    pub fingerprints: BTreeMap<UnitKey, String>,
    /// Exact alpha-equivalent duplicate clusters sharing one WL hash.
    pub exact_clusters: Vec<StructuralCluster>,
    /// Aroma near-duplicate matches (`>= DEFAULT_NEAR_DUPLICATE_BPS`).
    pub near_duplicates: Vec<NearDuplicateMatch>,
    /// Directional matches against the supplied base layer.
    pub base_matches: Vec<BaseMatch>,
    /// Non-trivial `STRUCT-FP-1` duplicate Object findings with `distinctFrom` waiver resolution.
    pub non_trivial_duplicates: Vec<NonTrivialDuplicate>,
    /// Work counts for advisory peer retrieval.
    pub near_duplicate_stats: MatchStats,
    /// Work counts for directional base retrieval.
    pub base_match_stats: MatchStats,
    /// Work counts for exact cluster checks.
    pub exact_cluster_stats: MatchStats,
    /// Pairwise semantic relation findings (`Equivalent`, `Subsumes`, `SubsumedBy`, `Contradictory`).
    pub relations: Vec<RelationFinding>,
    /// Boundary threshold-cliff findings (`T - 1` vs `T` smurfing/structuring boundaries).
    pub threshold_cliffs: Vec<ThresholdCliffFinding>,
    /// Decode errors encountered during extraction (fail-closed completeness).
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
        let mut map = Map::new();
        let fps: Vec<JsonValue> = self
            .fingerprints
            .iter()
            .map(|(k, fp)| {
                json!({
                    "surface": k.surface.as_str(),
                    "id": k.id,
                    "fingerprint": fp,
                })
            })
            .collect();
        map.insert("fingerprints".to_owned(), JsonValue::Array(fps));
        map.insert(
            "exactClusters".to_owned(),
            JsonValue::Array(
                self.exact_clusters
                    .iter()
                    .map(|c| {
                        json!({
                            "surface": c.surface.as_str(),
                            "fingerprint": c.fingerprint,
                            "members": c.members,
                            "similarityBps": 10_000,
                        })
                    })
                    .collect(),
            ),
        );
        map.insert(
            "nearDuplicates".to_owned(),
            JsonValue::Array(
                self.near_duplicates
                    .iter()
                    .map(NearDuplicateMatch::to_json)
                    .collect(),
            ),
        );
        map.insert(
            "baseMatches".to_owned(),
            JsonValue::Array(self.base_matches.iter().map(BaseMatch::to_json).collect()),
        );
        map.insert(
            "nonTrivialDuplicates".to_owned(),
            JsonValue::Array(
                self.non_trivial_duplicates
                    .iter()
                    .map(NonTrivialDuplicate::to_json)
                    .collect(),
            ),
        );
        map.insert(
            "comparisonStats".to_owned(),
            json!({
                "nearDuplicates": self.near_duplicate_stats.to_json(),
                "baseMatches": self.base_match_stats.to_json(),
                "exactClusters": self.exact_cluster_stats.to_json(),
            }),
        );
        map.insert(
            "relations".to_owned(),
            JsonValue::Array(
                self.relations
                    .iter()
                    .map(|r| {
                        json!({
                            "surface": r.surface.as_str(),
                            "bucket": r.bucket,
                            "leftId": r.left_id,
                            "rightId": r.right_id,
                            "relation": r.proof.relation.as_str(),
                            "evidence": r.proof.evidence.as_str(),
                            "detail": r.proof.detail,
                        })
                    })
                    .collect(),
            ),
        );
        map.insert(
            "thresholdCliffs".to_owned(),
            JsonValue::Array(
                self.threshold_cliffs
                    .iter()
                    .map(|t| {
                        json!({
                            "surface": t.surface.as_str(),
                            "unitId": t.unit_id,
                            "expression": t.expression,
                            "variable": t.cliff.variable,
                            "threshold": t.cliff.threshold.to_string(),
                        })
                    })
                    .collect(),
            ),
        );
        if !self.decode_errors.is_empty() {
            map.insert("decodeErrors".to_owned(), json!(self.decode_errors));
        }
        JsonValue::Object(map)
    }
}

/// Run the unified structural checking engine across an admitted artifact set.
#[must_use]
pub fn analyze_structural(artifacts: &[ArtifactEnvelope]) -> StructuralReport {
    analyze_structural_with_traces(artifacts, &[])
}

/// Run the unified structural checking engine across an artifact set plus
/// optional execution traces (covering all 9 Norn IR surfaces).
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
    let mut index = StructuralIndex::with_entity_shapes(entity::shapes(artifacts));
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
    let mut base_index = StructuralIndex::with_entity_shapes(entity::shapes(base));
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
