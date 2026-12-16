#![doc = " Core portable types for governed disaggregated hybrid search."]

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[doc = " Stable external document identity and commit position."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DocKey {
    #[doc = " Ontology object type name."]
    pub object_type: String,
    #[doc = " Object identifier within `object_type`."]
    pub object_id: String,
    #[doc = " Monotonic document version for this `(object_type, object_id)`."]
    pub version: u64,
    #[doc = " Commit sequence at which this version was observed."]
    pub commit_seq: u64,
}

impl DocKey {
    #[doc = " Returns the owned `(object_type, object_id)` identity pair."]
    #[must_use]
    pub fn entity_pair(&self) -> (String, String) {
        (self.object_type.clone(), self.object_id.clone())
    }
}

#[doc = " Document input to [`super::segment::SegmentBuilder`]."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchDocument {
    #[doc = " Segment-local dense document identifier."]
    pub doc_id: u32,
    #[doc = " Ontology object type name."]
    pub object_type: String,
    #[doc = " Object identifier within `object_type`."]
    pub object_id: String,
    #[doc = " Monotonic document version."]
    pub version: u64,
    #[doc = " Commit sequence at which this document version was observed."]
    pub commit_seq: u64,
    #[doc = " Named searchable text fields."]
    pub text_fields: BTreeMap<String, String>,
    #[doc = " Named exact-match filterable metadata fields."]
    pub filter_fields: BTreeMap<String, String>,
    #[doc = " Optional dense embedding vector."]
    pub embedding: Option<Vec<f32>>,
}

#[doc = " Host-derived authoritative visibility filter at the pinned snapshot frontier."]
#[doc = ""]
#[doc = " Unauthorized documents never enter corpus statistics (`N_auth`, `avgdl_auth`,"]
#[doc = " `df_auth`), scoring, ranking, counts, or snippets."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VisibilitySet {
    #[doc = " Authorized `(object_type, object_id)` document pairs."]
    pub allowed_docs: BTreeSet<(String, String)>,
    #[doc = " Optional per-document allowed field mask for snippet extraction and"]
    #[doc = " field-level verification."]
    #[doc = ""]
    #[doc = " When an entry exists for `(object_type, object_id)`, only fields present"]
    #[doc = " in that set are revealed; unrevealed or denied fields are excluded."]
    #[doc = " When no entry exists for an authorized document, all fields are allowed."]
    pub allowed_fields: BTreeMap<(String, String), BTreeSet<String>>,
}

impl VisibilitySet {
    #[doc = " Creates an empty visibility set (fail-closed: denies every document)."]
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    #[doc = " Creates a [`VisibilitySet`] permitting the given `(object_type, object_id)` pairs."]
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

    #[doc = " Authorizes a `(object_type, object_id)` document pair."]
    pub fn allow_doc(&mut self, object_type: impl Into<String>, object_id: impl Into<String>) {
        self.allowed_docs
            .insert((object_type.into(), object_id.into()));
    }

    #[doc = " Revokes visibility for a `(object_type, object_id)` document pair and"]
    #[doc = " removes any field mask associated with it."]
    pub fn revoke_doc(&mut self, object_type: &str, object_id: &str) {
        let key = (object_type.to_owned(), object_id.to_owned());
        self.allowed_docs.remove(&key);
        self.allowed_fields.remove(&key);
    }

    #[doc = " Restricts snippet and substring visibility for an authorized document"]
    #[doc = " to only the fields in `fields`."]
    pub fn set_allowed_fields(
        &mut self,
        object_type: impl Into<String>,
        object_id: impl Into<String>,
        fields: BTreeSet<String>,
    ) {
        self.allowed_fields
            .insert((object_type.into(), object_id.into()), fields);
    }

    #[doc = " Returns `true` iff `(object_type, object_id)` is authorized."]
    #[must_use]
    pub fn permits_doc(&self, object_type: &str, object_id: &str) -> bool {
        self.allowed_docs
            .contains(&(object_type.to_owned(), object_id.to_owned()))
    }

    #[doc = " Returns `true` iff `key` is authorized."]
    #[must_use]
    pub fn permits_key(&self, key: &(String, String)) -> bool {
        self.allowed_docs.contains(key)
    }

    #[doc = " Returns `true` iff `(object_type, object_id)` is authorized and `field`"]
    #[doc = " is permitted by any per-document field mask."]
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

    #[doc = " Returns `true` when no documents are authorized."]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.allowed_docs.is_empty()
    }

    #[doc = " Number of authorized document pairs in this set."]
    #[must_use]
    pub fn len(&self) -> usize {
        self.allowed_docs.len()
    }
}

#[doc = " Caller-supplied metadata predicate that strictly narrows [`VisibilitySet`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterPredicate {
    #[doc = " Require exact equality on `field`."]
    Eq {
        #[doc = " Filter column name."]
        field: String,
        #[doc = " Required exact value."]
        value: String,
    },
    #[doc = " Require `field` to match one of `values`."]
    In {
        #[doc = " Filter column name."]
        field: String,
        #[doc = " Permitted exact values."]
        values: BTreeSet<String>,
    },
}

impl FilterPredicate {
    #[doc = " Returns the filter field name targeted by this predicate."]
    #[must_use]
    pub fn field(&self) -> &str {
        match self {
            Self::Eq { field, .. } | Self::In { field, .. } => field.as_str(),
        }
    }
}

#[doc = " Pinned lexical analyzer configuration."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyzerPin {
    #[doc = " Canonical analyzer identifier."]
    pub name: String,
    #[doc = " Monotonic analyzer version."]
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

#[doc = " Similarity metric for dense vector embeddings."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VectorMetric {
    #[doc = " Cosine similarity over unit-normalized vectors."]
    Cosine,
    #[doc = " Inner product over finite vectors."]
    DotProduct,
}

#[doc = " Pinned embedding model configuration."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddingPin {
    #[doc = " Embedding model identifier."]
    pub model_id: String,
    #[doc = " Required vector dimensionality (must be `> 0`)."]
    pub dims: u32,
    #[doc = " Vector similarity metric."]
    pub metric: VectorMetric,
}

#[doc = " Execution mode for a governed hybrid search request."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    #[doc = " Authorized-corpus BM25 using Block-Max WAND upper-bound pruning."]
    Bm25Wand,
    #[doc = " Authorized-corpus exhaustive BM25 reference oracle."]
    Bm25Exhaustive,
    #[doc = " Authorized-corpus exact filtered vector similarity."]
    Vector,
    #[doc = " Authorized-corpus deterministic trigram substring search."]
    Trigram,
    #[doc = " Deterministic RRF fusion over all supplied query clauses."]
    HybridRrf,
}

#[doc = " Governed hybrid search query."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchQuery {
    #[doc = " Query execution mode."]
    pub mode: SearchMode,
    #[doc = " Optional lexical query text for BM25."]
    pub text: Option<String>,
    #[doc = " Optional dense query embedding for vector search."]
    pub vector: Option<Vec<f32>>,
    #[doc = " Optional exact substring query for trigram search."]
    pub substring: Option<String>,
    #[doc = " Caller-supplied predicates that strictly narrow [`VisibilitySet`]."]
    pub filters: Vec<FilterPredicate>,
    #[doc = " Maximum number of ranked hits to return."]
    pub top_k: u32,
    #[doc = " Whether to extract snippets from authorized stored fields for top-k hits."]
    pub include_snippets: bool,
}

#[doc = " A single governed, deterministically ranked search hit."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    #[doc = " Ontology object type name."]
    pub object_type: String,
    #[doc = " Object identifier within `object_type`."]
    pub object_id: String,
    #[doc = " Live document version matched."]
    pub version: u64,
    #[doc = " Deterministic relevance score (higher is better)."]
    pub score: f64,
    #[doc = " Optional snippet extracted solely from authorized fields."]
    pub snippet: Option<String>,
}

#[doc = " Governed search response with exact authorized hit count and WAND stats."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResponse {
    #[doc = " Ranked top-k hits with deterministic tie-breaking."]
    pub hits: Vec<SearchHit>,
    #[doc = " Exact count of live authorized filtered documents matching the query."]
    pub total_hits: u64,
    #[doc = " Number of posting blocks skipped via Block-Max WAND upper bounds."]
    pub blocks_skipped_wand: u64,
}

#[doc = " Errors returned by governed search segment encoding, scoring, and storage."]
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SearchError {
    #[doc = " Embedding vector dimension did not match the pinned [`EmbeddingPin::dims`]."]
    #[error("vector dimension mismatch: expected {expected}, got {actual}")]
    DimensionMismatch {
        #[doc = " Expected vector dimensionality."]
        expected: u32,
        #[doc = " Supplied vector length."]
        actual: u32,
    },
    #[doc = " Embedding dimensionality must be strictly positive."]
    #[error("embedding dimension must be greater than zero")]
    ZeroDimension,
    #[doc = " Embedding contained a non-finite (`NaN` or infinite) float coordinate."]
    #[error("embedding contains non-finite float value")]
    NonFiniteVector,
    #[doc = " Vector query or document embedding supplied without an [`EmbeddingPin`]."]
    #[error("vector operation requires an embedding pin")]
    MissingEmbeddingPin,
    #[doc = " Segment framing, header, or block layout is invalid."]
    #[error("invalid search segment: {0}")]
    InvalidSegment(String),
    #[doc = " Manifest format, generation lineage, or segment entry is invalid."]
    #[error("invalid search manifest: {0}")]
    InvalidManifest(String),
    #[doc = " Cryptographic SHA-256 verification failed on a segment header or block."]
    #[error("digest mismatch for {label}: expected {expected}, got {actual}")]
    DigestMismatch {
        #[doc = " Label of the block or object that failed verification."]
        label: String,
        #[doc = " Expected lower-case hex SHA-256 digest."]
        expected: String,
        #[doc = " Recomputed lower-case hex SHA-256 digest."]
        actual: String,
    },
    #[doc = " Required block was missing or out of bounds in a segment table of contents."]
    #[error("missing segment block: {0}")]
    MissingBlock(String),
    #[doc = " Compare-and-swap manifest advance conflicted with a concurrent writer."]
    #[error("manifest conflict at generation {generation}: {reason}")]
    ManifestConflict {
        #[doc = " Manifest generation attempted."]
        generation: u64,
        #[doc = " Underlying precondition or existence conflict detail."]
        reason: String,
    },
    #[doc = " Immutable segment object path already exists with differing contents."]
    #[error("segment already exists with different bytes: {0}")]
    SegmentAlreadyExists(String),
    #[doc = " Segment or manifest analyzer/embedding pin did not match."]
    #[error("search pin mismatch: {0}")]
    PinMismatch(String),
    #[doc = " Canonical JSON or serde codec error."]
    #[error("search codec error: {0}")]
    Codec(String),
    #[doc = " Object store or disposable local cache I/O error."]
    #[error("search storage error: {0}")]
    Storage(String),
}
