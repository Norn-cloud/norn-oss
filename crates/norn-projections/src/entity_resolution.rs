//! Pure-Rust Ring-0 Fellegi-Sunter Entity Resolution with Arabic/multilingual
//! normalization, governed lineage clustering, and deterministic metric/cosine
//! vector ANN search (`#27`).
//!
//! Pure, deterministic, zero-IO, zero-third-party-dependency,
//! `wasm32-unknown-unknown`-compatible primitives:
//!
//! - [`crate::entity_resolution::normalize`]: Production-grade Arabic and
//!   multilingual text normalization, Jaro-Winkler, normalized Levenshtein,
//!   token Jaccard comparators, and deterministic prefix/phonetic blocking keys.
//! - [`crate::entity_resolution::fellegi_sunter`]: Candidate blocking via
//!   [`RecordBlock`], deterministic Expectation-Maximization (`EM`) fitting for
//!   [`FellegiSunterModel`], Union-Find clustering emitting auditable
//!   [`MatchProposal`]s with [`ProposalStatus::SuggestedNotAdmitted`], and
//!   governed [`MergeDecision`] / reversible [`SplitDecision`] lineage.
//! - [`crate::entity_resolution::vector_ann`]: Deterministic VP-Tree
//!   [`VectorIndex`] supporting [`DistanceMetric::Cosine`] and
//!   [`DistanceMetric::L2`] in both full-precision and `i8` scalar-quantized
//!   modes with exact top-`k` and budgeted ANN search.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub mod fellegi_sunter;
pub mod lineage;
pub mod normalize;
pub mod vector_ann;

pub(crate) use fellegi_sunter::validate_config;
pub use fellegi_sunter::{
    ComparisonLevel, ComparisonRule, EntityLineageStore, FellegiSunterConfig, FellegiSunterModel,
    FieldEvidence, FieldParameters, MatchProposal, MergeDecision, MergeRequest, ProposalStatus,
    ProposedCluster, ResolvedCluster, SplitDecision, SplitRequest, cluster_proposals,
};
pub use normalize::{
    BlockingKeySpec, compute_blocking_keys, jaro_similarity, jaro_winkler_similarity,
    levenshtein_distance, normalize_arabic_char, normalize_text, normalized_levenshtein_similarity,
    phonetic_blocking_key, prefix_blocking_key, token_jaccard_similarity, tokenize_normalized,
};
pub use vector_ann::{DistanceMetric, QuantizationMode, VectorEntry, VectorIndex, VectorSearchHit};

const ZERO_SNAP_TOL: f64 = 1e-13;

/// One source record submitted to entity resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityRecord {
    /// Stable unique record identifier.
    pub id: String,
    /// Deterministic attribute map (`field_name -> raw_value`).
    pub fields: BTreeMap<String, String>,
}

impl EntityRecord {
    /// Construct a record from an identifier and `(field, value)` pairs.
    #[must_use]
    pub fn new<I, K, V>(id: impl Into<String>, fields: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        let mut map = BTreeMap::new();
        for (k, v) in fields {
            map.insert(k.into(), v.into());
        }
        Self {
            id: id.into(),
            fields: map,
        }
    }
}

/// Candidate blocking rule pairing a record field with a [`BlockingKeySpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockingRule {
    /// Field name read from each [`EntityRecord`].
    pub field: String,
    /// Blocking key extraction strategy.
    pub key_spec: BlockingKeySpec,
}

/// Deterministic candidate block of record IDs sharing one blocking key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordBlock {
    /// Namespaced blocking key (`"<field>:<key>"`).
    pub block_key: String,
    /// Sorted, deduplicated record IDs in this block.
    pub record_ids: Vec<String>,
}

/// Build deterministic candidate [`RecordBlock`]s from `records` and `rules`.
///
/// Only blocks containing at least two records are emitted so candidate pair
/// generation never wastes work on singleton blocks.
#[must_use]
pub fn build_record_blocks(records: &[EntityRecord], rules: &[BlockingRule]) -> Vec<RecordBlock> {
    let mut grouped: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for record in records {
        for rule in rules {
            let Some(raw) = record.fields.get(&rule.field) else {
                continue;
            };
            for key in compute_blocking_keys(raw, rule.key_spec) {
                let block_key = format!("{}:{key}", rule.field);
                grouped
                    .entry(block_key)
                    .or_default()
                    .insert(record.id.clone());
            }
        }
    }
    grouped
        .into_iter()
        .filter(|(_, ids)| ids.len() >= 2)
        .map(|(block_key, ids)| RecordBlock {
            block_key,
            record_ids: ids.into_iter().collect(),
        })
        .collect()
}

/// Fail-closed validation, modeling, lineage, or vector-index error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntityResolutionError {
    /// A required identifier or rationale was empty or whitespace-only.
    EmptyIdentifier(&'static str),
    /// A record or vector identifier was supplied more than once.
    DuplicateId(String),
    /// A numeric parameter (threshold, tolerance, probability, or vector entry) was invalid.
    InvalidParameter(String),
    /// No comparison rules or records were supplied where at least one was required.
    InsufficientInput(String),
    /// A vector did not match the index dimension.
    DimensionMismatch {
        /// Expected vector dimensionality.
        expected: usize,
        /// Observed vector dimensionality.
        actual: usize,
    },
    /// A governance action referenced an unknown cluster, record, or merge decision.
    UnknownEntity(String),
    /// A governance merge or split violated an invariant.
    GovernanceViolation(String),
    /// Canonical JSON encoding or SHA-256 commitment failed.
    Canonicalization(String),
}

impl fmt::Display for EntityResolutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyIdentifier(field) => write!(f, "`{field}` must not be empty"),
            Self::DuplicateId(id) => write!(f, "duplicate identifier `{id}`"),
            Self::InvalidParameter(msg) => write!(f, "invalid parameter: {msg}"),
            Self::InsufficientInput(msg) => write!(f, "insufficient input: {msg}"),
            Self::DimensionMismatch { expected, actual } => {
                write!(
                    f,
                    "vector dimension mismatch: expected {expected}, got {actual}"
                )
            }
            Self::UnknownEntity(msg) => write!(f, "unknown entity reference: {msg}"),
            Self::GovernanceViolation(msg) => write!(f, "governance invariant violated: {msg}"),
            Self::Canonicalization(msg) => write!(f, "canonicalization failed: {msg}"),
        }
    }
}

impl std::error::Error for EntityResolutionError {}

/// Convert a `usize` to `f64` without `as` casts, identically across 32-bit
/// (`wasm32`) and 64-bit targets.
pub(super) fn usize_to_f64(value: usize) -> f64 {
    let mut rem = u64::try_from(value).unwrap_or(u64::MAX);
    let mut acc = 0.0_f64;
    let mut scale = 1.0_f64;
    while rem > 0 {
        let low = u32::try_from(rem & 0xFFFF_FFFF).unwrap_or(0);
        acc += f64::from(low) * scale;
        rem = rem.checked_shr(32).unwrap_or(0);
        scale *= 4_294_967_296.0;
    }
    acc
}

/// Normalize signed zero and sub-tolerance numerical noise to `+0.0`.
pub(super) fn normalize_float(value: f64) -> f64 {
    if value.abs() <= ZERO_SNAP_TOL {
        0.0
    } else {
        value
    }
}

/// Canonical float representation for deterministic JSON and SHA-256 payloads.
pub(super) fn canonical_value(value: f64) -> f64 {
    let norm = normalize_float(value);
    if (norm - norm.round()).abs() <= 1e-10 {
        normalize_float(norm.round())
    } else {
        norm
    }
}
