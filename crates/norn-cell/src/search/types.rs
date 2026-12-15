//! Core portable types for governed disaggregated hybrid search.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Stable external document identity and commit position.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DocKey {
    /// Ontology object type name.
    pub object_type: String,
    /// Object identifier within `object_type`.
    pub object_id: String,
    /// Monotonic document version for this `(object_type, object_id)`.
    pub version: u64,
    /// Commit sequence at which this version was observed.
    pub commit_seq: u64,
}

impl DocKey {
    /// Returns the owned `(object_type, object_id)` identity pair.
    #[must_use]
    pub fn entity_pair(&self) -> (String, String) {
        (self.object_type.clone(), self.object_id.clone())
    }
}

/// Document input to [`super::segment::SegmentBuilder`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchDocument {
    /// Segment-local dense document identifier.
    pub doc_id: u32,
    /// Ontology object type name.
    pub object_type: String,
    /// Object identifier within `object_type`.
    pub object_id: String,
    /// Monotonic document version.
    pub version: u64,
    /// Commit sequence at which this document version was observed.
    pub commit_seq: u64,
    /// Named searchable text fields.
    pub text_fields: BTreeMap<String, String>,
    /// Named exact-match filterable metadata fields.
    pub filter_fields: BTreeMap<String, String>,
    /// Optional dense embedding vector.
    pub embedding: Option<Vec<f32>>,
}

/// Host-derived authoritative visibility filter at the pinned snapshot frontier.
///
/// Unauthorized documents never enter corpus statistics (`N_auth`, `avgdl_auth`,
/// `df_auth`), scoring, ranking, counts, or snippets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VisibilitySet {
    /// Authorized `(object_type, object_id)` document pairs.
    pub allowed_docs: BTreeSet<(String, String)>,
    /// Optional per-document allowed field mask for snippet extraction and
    /// field-level verification.
    ///
    /// When an entry exists for `(object_type, object_id)`, only fields present
    /// in that set are revealed; unrevealed or denied fields are excluded.
    /// When no entry exists for an authorized document, all fields are allowed.
    pub allowed_fields: BTreeMap<(String, String), BTreeSet<String>>,
}

impl VisibilitySet {
    /// Creates an empty visibility set (fail-closed: denies every document).
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Creates a [`VisibilitySet`] permitting the given `(object_type, object_id)` pairs.
    #[must_use]
    pub fn from_pairs<I>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (String, String)>,
    {
        Self {
            allowed_docs: pairs.into_iter().collect(),
            allowed_fields: BTreeMap::new(),
        }
    }

    /// Authorizes a `(object_type, object_id)` document pair.
    pub fn allow_doc(&mut self, object_type: impl Into<String>, object_id: impl Into<String>) {
        self.allowed_docs
            .insert((object_type.into(), object_id.into()));
    }

    /// Revokes visibility for a `(object_type, object_id)` document pair and
    /// removes any field mask associated with it.
    pub fn revoke_doc(&mut self, object_type: &str, object_id: &str) {
        let key = (object_type.to_owned(), object_id.to_owned());
        self.allowed_docs.remove(&key);
        self.allowed_fields.remove(&key);
    }

    /// Restricts snippet and substring visibility for an authorized document
    /// to only the fields in `fields`.
    pub fn set_allowed_fields(
        &mut self,
        object_type: impl Into<String>,
        object_id: impl Into<String>,
        fields: BTreeSet<String>,
    ) {
        self.allowed_fields
            .insert((object_type.into(), object_id.into()), fields);
    }

    /// Returns `true` iff `(object_type, object_id)` is authorized.
    #[must_use]
    pub fn permits_doc(&self, object_type: &str, object_id: &str) -> bool {
        self.allowed_docs
            .contains(&(object_type.to_owned(), object_id.to_owned()))
    }

    /// Returns `true` iff `key` is authorized.
    #[must_use]
    pub fn permits_key(&self, key: &(String, String)) -> bool {
        self.allowed_docs.contains(key)
    }

    /// Returns `true` iff `(object_type, object_id)` is authorized and `field`
    /// is permitted by any per-document field mask.
    #[must_use]
    pub fn permits_field(&self, object_type: &str, object_id: &str, field: &str) -> bool {
        let key = (object_type.to_owned(), object_id.to_owned());
        if !self.allowed_docs.contains(&key) {
            return false;
        }
        match self.allowed_fields.get(&key) {
            Some(fields) => fields.contains(field),
            None => true,
        }
    }

    /// Returns `true` when no documents are authorized.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.allowed_docs.is_empty()
    }

    /// Number of authorized document pairs in this set.
    #[must_use]
    pub fn len(&self) -> usize {
        self.allowed_docs.len()
    }
}

/// Caller-supplied metadata predicate that strictly narrows [`VisibilitySet`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterPredicate {
    /// Require exact equality on `field`.
    Eq {
        /// Filter column name.
        field: String,
        /// Required exact value.
        value: String,
    },
    /// Require `field` to match one of `values`.
    In {
        /// Filter column name.
        field: String,
        /// Permitted exact values.
        values: BTreeSet<String>,
    },
}

impl FilterPredicate {
    /// Returns the filter field name targeted by this predicate.
    #[must_use]
    pub fn field(&self) -> &str {
        match self {
            Self::Eq { field, .. } | Self::In { field, .. } => field.as_str(),
        }
    }
}

/// Pinned lexical analyzer configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyzerPin {
    /// Canonical analyzer identifier.
    pub name: String,
    /// Monotonic analyzer version.
    pub version: u32,
}

impl Default for AnalyzerPin {
    fn default() -> Self {
        Self {
            name: "unicode_alnum_lower".to_owned(),
            version: 1,
        }
    }
}

/// Similarity metric for dense vector embeddings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VectorMetric {
    /// Cosine similarity over unit-normalized vectors.
    Cosine,
    /// Inner product over finite vectors.
    DotProduct,
}

/// Pinned embedding model configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddingPin {
    /// Embedding model identifier.
    pub model_id: String,
    /// Required vector dimensionality (must be `> 0`).
    pub dims: u32,
    /// Vector similarity metric.
    pub metric: VectorMetric,
}

/// Execution mode for a governed hybrid search request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    /// Authorized-corpus BM25 using Block-Max WAND upper-bound pruning.
    Bm25Wand,
    /// Authorized-corpus exhaustive BM25 reference oracle.
    Bm25Exhaustive,
    /// Authorized-corpus exact filtered vector similarity.
    Vector,
    /// Authorized-corpus deterministic trigram substring search.
    Trigram,
    /// Deterministic RRF fusion over all supplied query clauses.
    HybridRrf,
}

/// Governed hybrid search query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchQuery {
    /// Query execution mode.
    pub mode: SearchMode,
    /// Optional lexical query text for BM25.
    pub text: Option<String>,
    /// Optional dense query embedding for vector search.
    pub vector: Option<Vec<f32>>,
    /// Optional exact substring query for trigram search.
    pub substring: Option<String>,
    /// Caller-supplied predicates that strictly narrow [`VisibilitySet`].
    pub filters: Vec<FilterPredicate>,
    /// Maximum number of ranked hits to return.
    pub top_k: u32,
    /// Whether to extract snippets from authorized stored fields for top-k hits.
    pub include_snippets: bool,
}

/// A single governed, deterministically ranked search hit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    /// Ontology object type name.
    pub object_type: String,
    /// Object identifier within `object_type`.
    pub object_id: String,
    /// Live document version matched.
    pub version: u64,
    /// Deterministic relevance score (higher is better).
    pub score: f64,
    /// Optional snippet extracted solely from authorized fields.
    pub snippet: Option<String>,
}

/// Governed search response with exact authorized hit count and WAND stats.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResponse {
    /// Ranked top-k hits with deterministic tie-breaking.
    pub hits: Vec<SearchHit>,
    /// Exact count of live authorized filtered documents matching the query.
    pub total_hits: u64,
    /// Number of posting blocks skipped via Block-Max WAND upper bounds.
    pub blocks_skipped_wand: u64,
}

/// Errors returned by governed search segment encoding, scoring, and storage.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SearchError {
    /// Embedding vector dimension did not match the pinned [`EmbeddingPin::dims`].
    #[error("vector dimension mismatch: expected {expected}, got {actual}")]
    DimensionMismatch {
        /// Expected vector dimensionality.
        expected: u32,
        /// Supplied vector length.
        actual: u32,
    },
    /// Embedding dimensionality must be strictly positive.
    #[error("embedding dimension must be greater than zero")]
    ZeroDimension,
    /// Embedding contained a non-finite (`NaN` or infinite) float coordinate.
    #[error("embedding contains non-finite float value")]
    NonFiniteVector,
    /// Vector query or document embedding supplied without an [`EmbeddingPin`].
    #[error("vector operation requires an embedding pin")]
    MissingEmbeddingPin,
    /// Segment framing, header, or block layout is invalid.
    #[error("invalid search segment: {0}")]
    InvalidSegment(String),
    /// Manifest format, generation lineage, or segment entry is invalid.
    #[error("invalid search manifest: {0}")]
    InvalidManifest(String),
    /// Cryptographic SHA-256 verification failed on a segment header or block.
    #[error("digest mismatch for {label}: expected {expected}, got {actual}")]
    DigestMismatch {
        /// Label of the block or object that failed verification.
        label: String,
        /// Expected lower-case hex SHA-256 digest.
        expected: String,
        /// Recomputed lower-case hex SHA-256 digest.
        actual: String,
    },
    /// Required block was missing or out of bounds in a segment table of contents.
    #[error("missing segment block: {0}")]
    MissingBlock(String),
    /// Compare-and-swap manifest advance conflicted with a concurrent writer.
    #[error("manifest conflict at generation {generation}: {reason}")]
    ManifestConflict {
        /// Manifest generation attempted.
        generation: u64,
        /// Underlying precondition or existence conflict detail.
        reason: String,
    },
    /// Immutable segment object path already exists with differing contents.
    #[error("segment already exists with different bytes: {0}")]
    SegmentAlreadyExists(String),
    /// Segment or manifest analyzer/embedding pin did not match.
    #[error("search pin mismatch: {0}")]
    PinMismatch(String),
    /// Canonical JSON or serde codec error.
    #[error("search codec error: {0}")]
    Codec(String),
    /// Object store or disposable local cache I/O error.
    #[error("search storage error: {0}")]
    Storage(String),
}
