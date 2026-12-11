//! Governed hybrid search (BM25, SPFresh posting-list ANN, trigram regex grep)
//! and actor-native content-addressed [`repo_store::RepoStore`] for Norn cells.
//!
//! Every search engine in this crate enforces caller visibility via [`AllowedSet`]
//! **before** scoring or returning candidates so unauthorized documents cannot
//! leak through search results.

pub mod bm25;
pub mod repo_store;
pub mod segment;
pub mod spfresh;
pub mod trigram;

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Dense internal document identifier within a [`segment::SearchSegment`].
pub type DocId = u32;

/// Errors returned by `norn-search` indexing, querying, serialization, and
/// `RepoStore` operations.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SearchError {
    /// Vector dimension did not match the index's configured dimension.
    #[error("vector dimension mismatch: expected {expected}, got {actual}")]
    DimensionMismatch {
        /// Configured index dimension.
        expected: usize,
        /// Supplied vector dimension.
        actual: usize,
    },
    /// Dimension must be strictly positive.
    #[error("vector dimension must be greater than zero")]
    ZeroDimension,
    /// Invalid regex supplied to trigram grep.
    #[error("invalid regex pattern: {0}")]
    InvalidRegex(String),
    /// Segment header magic or format version was unrecognized.
    #[error("invalid segment envelope: {0}")]
    InvalidSegment(String),
    /// Segment SHA-256 checksum did not match its payload.
    #[error("segment checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch {
        /// SHA-256 hex digest recorded in the envelope trailer.
        expected: String,
        /// Recomputed SHA-256 hex digest over the payload bytes.
        actual: String,
    },
    /// JSON codec failure while encoding or decoding a segment or object.
    #[error("codec error: {0}")]
    Codec(String),
    /// Content-addressed object digest failed verification on read.
    #[error("object integrity mismatch for {expected}: computed {actual}")]
    IntegrityMismatch {
        /// Expected SHA-256 hex digest.
        expected: String,
        /// Recomputed SHA-256 hex digest.
        actual: String,
    },
    /// Referenced content-addressed object does not exist.
    #[error("missing object: {0}")]
    MissingObject(String),
    /// Compare-and-swap ref update saw a different current commit.
    #[error("ref conflict on `{ref_name}`: expected {expected:?}, actual {actual:?}")]
    RefConflict {
        /// Ref name being updated.
        ref_name: String,
        /// Caller's expected previous commit ID.
        expected: Option<String>,
        /// Actual current commit ID in the ref table.
        actual: Option<String>,
    },
    /// Invalid repository path (empty, absolute, or containing `..`).
    #[error("invalid repo path: {0}")]
    InvalidPath(String),
    /// Object store I/O failure.
    #[error("object store error: {0}")]
    ObjectStore(String),
}

/// A document indexed into a [`segment::SearchSegment`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchDoc {
    /// Stable caller-assigned external document key (e.g. `entity_type/id`).
    pub key: String,
    /// Full text content indexed by BM25 and trigram regex search.
    pub text: String,
    /// Optional dense embedding indexed by [`spfresh::SpFreshIndex`].
    pub embedding: Option<Vec<f32>>,
}

/// A single ranked search hit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    /// Dense internal document ID.
    pub doc_id: DocId,
    /// Stable external document key.
    pub key: String,
    /// Relevance score (higher is better).
    pub score: f64,
}

/// Compact pre-filter authorization set (`norn-authz` + `SourceAcl` intersection).
///
/// Backed by a dense 64-bit word bitset so membership checks run in O(1) before
/// BM25, SPFresh vector scoring, or trigram regex evaluation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AllowedSet {
    words: Vec<u64>,
    count: usize,
}

impl AllowedSet {
    /// Creates an empty allow set (fail-closed: denies every document).
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Builds an [`AllowedSet`] from an iterator of permitted [`DocId`]s.
    #[must_use]
    pub fn from_doc_ids<I: IntoIterator<Item = DocId>>(ids: I) -> Self {
        let mut set = Self::empty();
        for id in ids {
            set.insert(id);
        }
        set
    }

    /// Builds an [`AllowedSet`] permitting every document ID in `0..doc_count`.
    #[must_use]
    pub fn allow_all(doc_count: u32) -> Self {
        Self::from_doc_ids(0..doc_count)
    }

    /// Inserts a permitted [`DocId`] into the bitset.
    pub fn insert(&mut self, id: DocId) {
        let Ok(index) = usize::try_from(id) else {
            return;
        };
        let word_idx = index / 64;
        let bit_idx = index % 64;
        if word_idx >= self.words.len() {
            self.words.resize(word_idx.saturating_add(1), 0);
        }
        if let Some(word) = self.words.get_mut(word_idx) {
            let mask = 1_u64
                .checked_shl(u32::try_from(bit_idx).unwrap_or(0))
                .unwrap_or(0);
            if (*word & mask) == 0 {
                *word |= mask;
                self.count = self.count.saturating_add(1);
            }
        }
    }

    /// Returns `true` iff `id` is permitted.
    #[must_use]
    pub fn permits(&self, id: DocId) -> bool {
        let Ok(index) = usize::try_from(id) else {
            return false;
        };
        let word_idx = index / 64;
        let bit_idx = index % 64;
        let mask = 1_u64
            .checked_shl(u32::try_from(bit_idx).unwrap_or(0))
            .unwrap_or(0);
        self.words
            .get(word_idx)
            .is_some_and(|word| (*word & mask) != 0)
    }

    /// Returns the intersection of two allow sets (strictest-wins: `SourceAcl ∩ OntologyAuthz`).
    #[must_use]
    pub fn intersect(&self, other: &Self) -> Self {
        let len = self.words.len().min(other.words.len());
        let mut words = Vec::with_capacity(len);
        let mut count: usize = 0;
        for idx in 0..len {
            let lhs = self.words.get(idx).copied().unwrap_or(0);
            let rhs = other.words.get(idx).copied().unwrap_or(0);
            let combined = lhs & rhs;
            count = count.saturating_add(usize::try_from(combined.count_ones()).unwrap_or(0));
            words.push(combined);
        }
        Self { words, count }
    }

    /// Number of permitted documents.
    #[must_use]
    pub fn len(&self) -> usize {
        self.count
    }

    /// Returns `true` when no documents are permitted.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Returns permitted document keys filtered from a key table.
    #[must_use]
    pub fn from_allowed_keys(doc_keys: &[String], allowed_keys: &BTreeSet<String>) -> Self {
        let mut set = Self::empty();
        for (idx, key) in doc_keys.iter().enumerate() {
            if BTreeSet::contains(allowed_keys, key)
                && let Ok(doc_id) = DocId::try_from(idx)
            {
                set.insert(doc_id);
            }
        }
        set
    }
}
