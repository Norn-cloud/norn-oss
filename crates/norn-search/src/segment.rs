//! Immutable, CRC32-verified hybrid search segment (`BM25 + SPFresh + Trigram`)
//! with deterministic Reciprocal Rank Fusion (RRF) and `object_store` I/O.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::bm25::Bm25Index;
use crate::spfresh::{SpFreshConfig, SpFreshIndex};
use crate::trigram::{GrepMatch, TrigramIndex};
use crate::{AllowedSet, DocId, SearchDoc, SearchError, SearchHit};

const SEGMENT_MAGIC: &[u8; 5] = b"NSEG\x01";
const RRF_K: f64 = 60.0;

/// A self-contained, immutable search segment combining BM25, SPFresh vector
/// ANN, and trigram regex indexing over a shared document key table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchSegment {
    doc_keys: Vec<String>,
    bm25: Bm25Index,
    vectors: Option<SpFreshIndex>,
    trigrams: TrigramIndex,
}

impl SearchSegment {
    /// Builds a [`SearchSegment`] from `docs` and optional vector `config`.
    ///
    /// # Errors
    /// Returns [`SearchError::ZeroDimension`] or [`SearchError::DimensionMismatch`]
    /// if vector indexing is configured and an embedding does not match.
    pub fn build(
        docs: &[SearchDoc],
        vector_config: Option<SpFreshConfig>,
    ) -> Result<Self, SearchError> {
        let mut doc_keys = Vec::with_capacity(docs.len());
        let mut bm25 = Bm25Index::new();
        let mut trigrams = TrigramIndex::new();
        let mut vectors = match vector_config {
            Some(cfg) => Some(SpFreshIndex::new(cfg)?),
            None => None,
        };

        for (idx, doc) in docs.iter().enumerate() {
            let doc_id = DocId::try_from(idx).map_err(|_err| {
                SearchError::InvalidSegment("segment exceeds u32 doc limit".into())
            })?;
            doc_keys.push(doc.key.clone());
            bm25.add_document(doc_id, &doc.text);
            trigrams.add_document(doc_id, &doc.text);
            if let (Some(vec_index), Some(embedding)) = (vectors.as_mut(), doc.embedding.as_deref())
            {
                vec_index.insert(doc_id, embedding)?;
            }
        }

        Ok(Self {
            doc_keys,
            bm25,
            vectors,
            trigrams,
        })
    }

    /// Runs BM25 keyword search strictly pre-filtered by `allowed`.
    #[must_use]
    pub fn search_bm25(&self, query: &str, top_k: usize, allowed: &AllowedSet) -> Vec<SearchHit> {
        self.bm25.search(query, top_k, allowed, &self.doc_keys)
    }

    /// Runs SPFresh vector ANN search strictly pre-filtered by `allowed`.
    ///
    /// # Errors
    /// Returns [`SearchError::DimensionMismatch`] if `embedding` length mismatches.
    pub fn search_vector(
        &self,
        embedding: &[f32],
        top_k: usize,
        allowed: &AllowedSet,
    ) -> Result<Vec<SearchHit>, SearchError> {
        let Some(vec_index) = self.vectors.as_ref() else {
            return Ok(Vec::new());
        };
        vec_index.search(embedding, top_k, allowed, &self.doc_keys)
    }

    /// Runs hybrid BM25 + SPFresh vector search fused with deterministic
    /// Reciprocal Rank Fusion (`1 / (60 + rank)`), strictly pre-filtered by
    /// `allowed`.
    ///
    /// # Errors
    /// Returns [`SearchError::DimensionMismatch`] if `embedding` length mismatches.
    pub fn search_hybrid(
        &self,
        text_query: &str,
        embedding: Option<&[f32]>,
        top_k: usize,
        allowed: &AllowedSet,
    ) -> Result<Vec<SearchHit>, SearchError> {
        if top_k == 0 || allowed.is_empty() {
            return Ok(Vec::new());
        }
        let candidate_k = top_k.saturating_mul(4).max(16);
        let bm25_hits = self.search_bm25(text_query, candidate_k, allowed);
        let vec_hits = match embedding {
            Some(vec) => self.search_vector(vec, candidate_k, allowed)?,
            None => Vec::new(),
        };

        let mut fused: BTreeMap<DocId, f64> = BTreeMap::new();
        for (rank, hit) in bm25_hits.iter().enumerate() {
            let rank_f = f64::from(u32::try_from(rank).unwrap_or(u32::MAX));
            let acc = fused.entry(hit.doc_id).or_insert(0.0);
            *acc += 1.0 / (RRF_K + rank_f + 1.0);
        }
        for (rank, hit) in vec_hits.iter().enumerate() {
            let rank_f = f64::from(u32::try_from(rank).unwrap_or(u32::MAX));
            let acc = fused.entry(hit.doc_id).or_insert(0.0);
            *acc += 1.0 / (RRF_K + rank_f + 1.0);
        }

        let mut hits: Vec<SearchHit> = fused
            .into_iter()
            .filter_map(|(doc_id, score)| {
                let idx = usize::try_from(doc_id).ok()?;
                let key = self.doc_keys.get(idx)?.clone();
                Some(SearchHit { doc_id, key, score })
            })
            .collect();

        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(Ordering::Equal)
                .then_with(|| a.doc_id.cmp(&b.doc_id))
        });
        hits.truncate(top_k);
        Ok(hits)
    }

    /// Runs trigram-accelerated exact regex grep strictly pre-filtered by `allowed`.
    ///
    /// # Errors
    /// Returns [`SearchError::InvalidRegex`] if `pattern` fails to compile.
    pub fn grep(
        &self,
        pattern: &str,
        literal_hint: Option<&str>,
        limit: usize,
        allowed: &AllowedSet,
    ) -> Result<Vec<GrepMatch>, SearchError> {
        self.trigrams
            .grep(pattern, literal_hint, limit, allowed, &self.doc_keys)
    }

    /// Document key table indexed by [`DocId`].
    #[must_use]
    pub fn doc_keys(&self) -> &[String] {
        &self.doc_keys
    }

    /// Borrow the underlying SPFresh index when configured.
    #[must_use]
    pub fn vector_index(&self) -> Option<&SpFreshIndex> {
        self.vectors.as_ref()
    }

    /// Encodes this segment into a CRC32-verified binary envelope:
    /// `MAGIC (5B) || payload_len (u32 BE) || payload || crc32 (u32 BE)`.
    ///
    /// # Errors
    /// Returns [`SearchError::Codec`] or [`SearchError::InvalidSegment`] if
    /// serialization fails or exceeds the 4 GiB envelope limit.
    pub fn encode(&self) -> Result<Vec<u8>, SearchError> {
        let payload = norn_canonical::canonical_json_of(self)
            .map_err(|err| SearchError::Codec(err.to_string()))?;
        let payload_len = u32::try_from(payload.len())
            .map_err(|_err| SearchError::InvalidSegment("segment payload exceeds u32".into()))?;
        let checksum = crc32fast::hash(&payload);

        let total = SEGMENT_MAGIC
            .len()
            .saturating_add(4)
            .saturating_add(payload.len())
            .saturating_add(4);
        let mut buf = Vec::with_capacity(total);
        buf.extend_from_slice(SEGMENT_MAGIC);
        buf.extend_from_slice(&payload_len.to_be_bytes());
        buf.extend_from_slice(&payload);
        buf.extend_from_slice(&checksum.to_be_bytes());
        Ok(buf)
    }

    /// Decodes a segment from bytes, failing closed on bad magic, length
    /// mismatch, or CRC32 corruption.
    ///
    /// # Errors
    /// Returns [`SearchError::InvalidSegment`], [`SearchError::ChecksumMismatch`],
    /// or [`SearchError::Codec`].
    pub fn decode(bytes: &[u8]) -> Result<Self, SearchError> {
        let header_len = SEGMENT_MAGIC.len().saturating_add(4);
        let min_len = header_len.saturating_add(4);
        if bytes.len() < min_len {
            return Err(SearchError::InvalidSegment("truncated segment".into()));
        }
        let magic = bytes
            .get(..SEGMENT_MAGIC.len())
            .ok_or_else(|| SearchError::InvalidSegment("missing magic".into()))?;
        if magic != SEGMENT_MAGIC {
            return Err(SearchError::InvalidSegment(
                "unrecognized segment magic".into(),
            ));
        }

        let len_slice = bytes
            .get(SEGMENT_MAGIC.len()..header_len)
            .ok_or_else(|| SearchError::InvalidSegment("missing length".into()))?;
        let len_arr: [u8; 4] = len_slice
            .try_into()
            .map_err(|_err| SearchError::InvalidSegment("invalid length bytes".into()))?;
        let payload_len = usize::try_from(u32::from_be_bytes(len_arr))
            .map_err(|_err| SearchError::InvalidSegment("payload length overflow".into()))?;

        let payload_end = header_len.saturating_add(payload_len);
        let expected_total = payload_end.saturating_add(4);
        if bytes.len() != expected_total {
            return Err(SearchError::InvalidSegment(format!(
                "length mismatch: expected {expected_total}, got {}",
                bytes.len()
            )));
        }

        let payload = bytes
            .get(header_len..payload_end)
            .ok_or_else(|| SearchError::InvalidSegment("truncated payload".into()))?;
        let crc_slice = bytes
            .get(payload_end..expected_total)
            .ok_or_else(|| SearchError::InvalidSegment("missing checksum".into()))?;
        let crc_arr: [u8; 4] = crc_slice
            .try_into()
            .map_err(|_err| SearchError::InvalidSegment("invalid checksum bytes".into()))?;
        let expected_crc = u32::from_be_bytes(crc_arr);
        let actual_crc = crc32fast::hash(payload);
        if expected_crc != actual_crc {
            return Err(SearchError::ChecksumMismatch {
                expected: expected_crc,
                actual: actual_crc,
            });
        }

        serde_json::from_slice(payload).map_err(|err| SearchError::Codec(err.to_string()))
    }
}

/// Persists an encoded [`SearchSegment`] to an [`object_store::ObjectStore`].
///
/// # Errors
/// Returns [`SearchError::Codec`] or [`SearchError::ObjectStore`].
#[cfg(feature = "object-store")]
pub async fn put_segment(
    store: &dyn object_store::ObjectStore,
    path: &object_store::path::Path,
    segment: &SearchSegment,
) -> Result<(), SearchError> {
    let encoded = segment.encode()?;
    let payload = object_store::PutPayload::from_bytes(bytes::Bytes::from(encoded));
    store
        .put(path, payload)
        .await
        .map_err(|err| SearchError::ObjectStore(err.to_string()))?;
    Ok(())
}

/// Loads and verifies a [`SearchSegment`] from an [`object_store::ObjectStore`].
///
/// # Errors
/// Returns [`SearchError::ObjectStore`], [`SearchError::ChecksumMismatch`],
/// [`SearchError::InvalidSegment`], or [`SearchError::Codec`].
#[cfg(feature = "object-store")]
pub async fn get_segment(
    store: &dyn object_store::ObjectStore,
    path: &object_store::path::Path,
) -> Result<SearchSegment, SearchError> {
    let raw = store
        .get(path)
        .await
        .map_err(|err| SearchError::ObjectStore(err.to_string()))?
        .bytes()
        .await
        .map_err(|err| SearchError::ObjectStore(err.to_string()))?;
    SearchSegment::decode(&raw)
}
