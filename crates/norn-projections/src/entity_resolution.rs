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

use crate::common::impl_error_display;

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

pub(super) use crate::common::{canonical_value, normalize_float, usize_to_f64};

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

impl_error_display!(EntityResolutionError {
    Self::EmptyIdentifier(field) => "`{field}` must not be empty";
    Self::DuplicateId(id) => "duplicate identifier `{id}`";
    Self::InvalidParameter(msg) => "invalid parameter: {msg}";
    Self::InsufficientInput(msg) => "insufficient input: {msg}";
    Self::DimensionMismatch { expected, actual } => "vector dimension mismatch: expected {expected}, got {actual}";
    Self::UnknownEntity(msg) => "unknown entity reference: {msg}";
    Self::GovernanceViolation(msg) => "governance invariant violated: {msg}";
    Self::Canonicalization(msg) => "canonicalization failed: {msg}";
});
