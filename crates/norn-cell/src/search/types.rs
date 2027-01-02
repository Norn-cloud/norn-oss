use std::collections::{BTreeMap, BTreeSet};

use norn_ir::canonical::nfc_cow;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::segment::StoredDocFields;
use super::visibility_core::{DocumentBinding, projected_fields_valid};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DocKey {
    pub object_type: String,
    pub object_id: String,
    pub version: u64,
    pub commit_seq: u64,
}

impl DocKey {
    #[must_use]
    pub fn entity_pair(&self) -> (String, String) {
        (self.object_type.clone(), self.object_id.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchDocument {
    pub doc_id: u32,
    pub object_type: String,
    pub object_id: String,
    pub version: u64,
    pub commit_seq: u64,
    pub text_fields: BTreeMap<String, String>,
    pub filter_fields: BTreeMap<String, String>,
    pub embedding: Option<Vec<f32>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VisibilitySet {
    pub allowed_docs: BTreeSet<(String, String)>,
    pub allowed_fields: BTreeMap<(String, String), BTreeSet<String>>,
    bound_docs: BTreeMap<(String, String), DocumentBinding>,
}

impl VisibilitySet {
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn from_pairs<I>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (String, String)>,
    {
        Self {
            allowed_docs: pairs.into_iter().collect(),
            allowed_fields: BTreeMap::new(),
            bound_docs: BTreeMap::new(),
        }
    }

    pub fn allow_doc(&mut self, object_type: impl Into<String>, object_id: impl Into<String>) {
        let key = (object_type.into(), object_id.into());
        self.bound_docs.remove(&key);
        self.allowed_docs.insert(key);
    }

    pub fn revoke_doc(&mut self, object_type: &str, object_id: &str) {
        let key = (object_type.to_owned(), object_id.to_owned());
        self.allowed_docs.remove(&key);
        self.allowed_fields.remove(&key);
        self.bound_docs.remove(&key);
    }

    pub fn bind_projection(
        &mut self,
        key: (String, String),
        location: (usize, u32),
        version: u64,
        indexed: &StoredDocFields,
        values: &BTreeMap<String, norn_ir::RuntimeValue>,
        restricted: &BTreeSet<String>,
    ) {
        self.allowed_docs.remove(&key);
        self.allowed_fields.remove(&key);
        self.bound_docs.remove(&key);
        if indexed.doc_id != location.1 {
            return;
        }
        let mut permitted = BTreeSet::new();
        let mut evidence = Vec::new();
        for (fields, text) in [
            (&indexed.text_fields, true),
            (&indexed.filter_fields, false),
        ] {
            for (field, stored) in fields {
                let hidden = restricted.contains(field);
                let current = !hidden
                    && values
                        .get(field)
                        .is_some_and(|value| value.as_str() == Some(stored.as_str()));
                evidence.push((hidden, current, text));
                if !hidden && !restricted.is_empty() {
                    permitted.insert(field.clone());
                }
            }
        }
        if !projected_fields_valid(&evidence) {
            return;
        }
        if !restricted.is_empty() {
            self.allowed_fields.insert(key.clone(), permitted);
        }
        self.bound_docs.insert(
            key.clone(),
            DocumentBinding {
                segment_idx: location.0,
                doc_id: location.1,
                version,
            },
        );
        self.allowed_docs.insert(key);
    }

    pub fn set_allowed_fields(
        &mut self,
        object_type: impl Into<String>,
        object_id: impl Into<String>,
        fields: BTreeSet<String>,
    ) {
        self.allowed_fields
            .insert((object_type.into(), object_id.into()), fields);
    }

    #[must_use]
    pub fn permits_doc(&self, object_type: &str, object_id: &str) -> bool {
        self.allowed_docs
            .contains(&(object_type.to_owned(), object_id.to_owned()))
    }

    #[must_use]
    pub fn permits_key(&self, key: &(String, String)) -> bool {
        self.allowed_docs.contains(key)
    }

    #[must_use]
    pub(crate) fn bound_document(&self, key: &(String, String)) -> Option<DocumentBinding> {
        self.bound_docs.get(key).copied()
    }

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

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.allowed_docs.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.allowed_docs.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterPredicate {
    Eq {
        field: String,
        value: String,
    },
    In {
        field: String,
        values: BTreeSet<String>,
    },
}

impl FilterPredicate {
    #[must_use]
    pub fn field(&self) -> &str {
        match self {
            Self::Eq { field, .. } | Self::In { field, .. } => field.as_str(),
        }
    }
}

#[derive(Debug, Clone, Eq, Serialize, Deserialize)]
pub struct AnalyzerPin {
    pub name: String,
    pub version: u32,
}

impl PartialEq for AnalyzerPin {
    fn eq(&self, other: &Self) -> bool {
        self.version == other.version && nfc_cow(&self.name) == nfc_cow(&other.name)
    }
}

impl Default for AnalyzerPin {
    fn default() -> Self {
        Self {
            name: "folded_words".to_owned(),
            version: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VectorMetric {
    Cosine,
    DotProduct,
}

#[derive(Debug, Clone, Eq, Serialize, Deserialize)]
pub struct EmbeddingPin {
    pub model_id: String,
    pub dims: u32,
    pub metric: VectorMetric,
}

impl PartialEq for EmbeddingPin {
    fn eq(&self, other: &Self) -> bool {
        (self.dims, self.metric) == (other.dims, other.metric)
            && nfc_cow(&self.model_id) == nfc_cow(&other.model_id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    Bm25Wand,
    Bm25Exhaustive,
    Vector,
    Trigram,
    HybridRrf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchQuery {
    pub mode: SearchMode,
    pub text: Option<String>,
    pub vector: Option<Vec<f32>>,
    pub substring: Option<String>,
    pub filters: Vec<FilterPredicate>,
    pub top_k: u32,
    pub include_snippets: bool,
    #[serde(default)]
    pub fix_typos: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub object_type: String,
    pub object_id: String,
    pub version: u64,
    pub score: f64,
    pub snippet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResponse {
    pub hits: Vec<SearchHit>,
    pub total_hits: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub corrections: Vec<Correction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Correction {
    pub word: String,
    pub read_as: String,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SearchError {
    #[error("vector dimension mismatch: expected {expected}, got {actual}")]
    DimensionMismatch { expected: u32, actual: u32 },
    #[error("embedding dimension must be greater than zero")]
    ZeroDimension,
    #[error("embedding contains non-finite float value")]
    NonFiniteVector,
    #[error("vector operation requires an embedding pin")]
    MissingEmbeddingPin,
    #[error("invalid search segment: {0}")]
    InvalidSegment(String),
    #[error("invalid search manifest: {0}")]
    InvalidManifest(String),
    #[error("digest mismatch for {label}: expected {expected}, got {actual}")]
    DigestMismatch {
        label: String,
        expected: String,
        actual: String,
    },
    #[error("missing segment block: {0}")]
    MissingBlock(String),
    #[error("manifest conflict at generation {generation}: {reason}")]
    ManifestConflict { generation: u64, reason: String },
    #[error("segment already exists with different bytes: {0}")]
    SegmentAlreadyExists(String),
    #[error("search pin mismatch: {0}")]
    PinMismatch(String),
    #[error("search codec error: {0}")]
    Codec(String),
    #[error("cell revision changed during search; retry the query")]
    SnapshotMoved,
    #[error("search storage error: {0}")]
    Storage(String),
}
