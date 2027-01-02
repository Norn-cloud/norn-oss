use std::collections::{BTreeMap, BTreeSet};

use norn_ir::canonical::nfc_cow;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use transparency_sha2::{Digest as _, Sha256};

use super::scoring::{extract_trigrams, tokenize, validate_and_prepare_vector};
use super::types::{AnalyzerPin, EmbeddingPin, SearchDocument, SearchError, VectorMetric};

pub const SEGMENT_FORMAT: &str = "norn.search.segment/2";

pub const SEGMENT_MAGIC: &[u8; 4] = b"NSG2";

pub const SEGMENT_PREFIX_LEN: u64 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentBuildConfig {
    pub posting_block_size: u32,
    pub doc_store_block_size: u32,
    pub vector_block_size: u32,
    pub term_buckets: u32,
    pub trigram_buckets: u32,
}

impl Default for SegmentBuildConfig {
    fn default() -> Self {
        Self {
            posting_block_size: 16,
            doc_store_block_size: 16,
            vector_block_size: 32,
            term_buckets: 16,
            trigram_buckets: 16,
        }
    }
}

impl SegmentBuildConfig {
    pub fn validate(self) -> Result<(), SearchError> {
        if self.posting_block_size == 0
            || self.doc_store_block_size == 0
            || self.vector_block_size == 0
            || self.term_buckets == 0
            || self.trigram_buckets == 0
        {
            return Err(SearchError::InvalidSegment(
                "segment build block sizes and bucket counts must be > 0".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    DocMeta,
    FilterCol,
    PostingDir,
    Posting,
    DocStore,
    Trigram,
    Vector,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostingBlockMeta {
    pub term: String,
    pub chunk_index: u32,
    pub min_doc_id: u32,
    pub max_doc_id: u32,
    pub max_tf: u32,
    pub min_doc_len: u32,
    pub posting_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockEntry {
    pub kind: BlockKind,
    pub label: String,
    pub offset: u64,
    pub len: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posting_meta: Option<PostingBlockMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentToc {
    pub format: String,
    pub segment_id: String,
    pub analyzer: AnalyzerPin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding: Option<EmbeddingPin>,
    pub doc_count: u32,
    pub doc_store_block_size: u32,
    pub term_buckets: u32,
    pub trigram_buckets: u32,
    pub block_table: Vec<BlockEntry>,
}

impl SegmentToc {
    pub fn verify_block(&self, block_idx: usize, bytes: &[u8]) -> Result<(), SearchError> {
        let entry = self
            .block_table
            .get(block_idx)
            .ok_or_else(|| SearchError::MissingBlock(format!("block index {block_idx}")))?;
        let actual_len = u64::try_from(bytes.len())
            .map_err(|_err| SearchError::InvalidSegment("block length overflow".to_owned()))?;
        if actual_len != entry.len {
            return Err(SearchError::InvalidSegment(format!(
                "block `{}` length mismatch: expected {}, got {actual_len}",
                entry.label, entry.len
            )));
        }
        let actual_digest = sha256_hex(bytes);
        if actual_digest != entry.sha256 {
            return Err(SearchError::DigestMismatch {
                label: entry.label.clone(),
                expected: entry.sha256.clone(),
                actual: actual_digest,
            });
        }
        Ok(())
    }

    #[must_use]
    pub fn find_block(&self, kind: BlockKind, label: &str) -> Option<(usize, &BlockEntry)> {
        self.block_table
            .iter()
            .enumerate()
            .find(|(_idx, entry)| entry.kind == kind && entry.label == label)
    }

    #[must_use]
    pub fn blocks_of_kind(&self, kind: BlockKind) -> Vec<(usize, &BlockEntry)> {
        self.block_table
            .iter()
            .enumerate()
            .filter(|(_idx, entry)| entry.kind == kind)
            .collect()
    }

    pub fn decode_header(header_bytes: &[u8]) -> Result<(Self, u32), SearchError> {
        let prefix_len = usize::try_from(SEGMENT_PREFIX_LEN)
            .map_err(|_err| SearchError::InvalidSegment("prefix length overflow".to_owned()))?;
        if header_bytes.len() < prefix_len {
            return Err(SearchError::InvalidSegment(
                "truncated segment header prefix".to_owned(),
            ));
        }
        let magic = header_bytes
            .get(..4)
            .ok_or_else(|| SearchError::InvalidSegment("missing segment magic".to_owned()))?;
        if magic != SEGMENT_MAGIC {
            return Err(SearchError::InvalidSegment(
                "unrecognized segment magic".to_owned(),
            ));
        }
        let len_slice = header_bytes
            .get(4..8)
            .ok_or_else(|| SearchError::InvalidSegment("missing header length".to_owned()))?;
        let len_arr: [u8; 4] = len_slice.try_into().map_err(|_err| {
            SearchError::InvalidSegment("invalid header length bytes".to_owned())
        })?;
        let header_len = u32::from_be_bytes(len_arr);
        let header_len_usize = usize::try_from(header_len)
            .map_err(|_err| SearchError::InvalidSegment("header length overflow".to_owned()))?;
        let toc_end = prefix_len
            .checked_add(header_len_usize)
            .ok_or_else(|| SearchError::InvalidSegment("header end overflow".to_owned()))?;
        let toc_bytes = header_bytes
            .get(prefix_len..toc_end)
            .ok_or_else(|| SearchError::InvalidSegment("truncated segment TOC".to_owned()))?;
        let toc: Self = crate::codec::from_json_bytes(toc_bytes)
            .map_err(|err| SearchError::Codec(err.to_string()))?;
        if toc.format != SEGMENT_FORMAT {
            return Err(SearchError::InvalidSegment(format!(
                "unsupported segment format `{}`",
                toc.format
            )));
        }
        Ok((toc, header_len))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocMetaEntry {
    pub doc_id: u32,
    pub object_type: String,
    pub object_id: String,
    pub version: u64,
    pub commit_seq: u64,
    pub doc_len: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocMetaBlock {
    pub docs: Vec<DocMetaEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterColBlock {
    pub field: String,
    pub values: BTreeMap<String, Vec<u32>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostingBlockSummary {
    pub block_index: u32,
    pub max_tf: u32,
    pub min_doc_len: u32,
    pub doc_ids: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostingDirBlock {
    pub bucket: u32,
    pub terms: BTreeMap<String, Vec<PostingBlockSummary>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostingEntry {
    pub doc_id: u32,
    pub tf: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostingBlock {
    pub term: String,
    pub chunk_index: u32,
    pub max_tf: u32,
    pub min_doc_len: u32,
    pub postings: Vec<PostingEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredDocFields {
    pub doc_id: u32,
    pub text_fields: BTreeMap<String, String>,
    pub filter_fields: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocStoreBlock {
    pub chunk_index: u32,
    pub min_doc_id: u32,
    pub max_doc_id: u32,
    pub docs: Vec<StoredDocFields>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrigramBlock {
    pub bucket: u32,
    pub postings: BTreeMap<String, Vec<u32>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredVectorEntry {
    pub doc_id: u32,
    pub vector_bits: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition_id: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VectorBlock {
    pub chunk_index: u32,
    pub dims: u32,
    pub metric: VectorMetric,
    pub entries: Vec<StoredVectorEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedSegment {
    pub bytes: Vec<u8>,
    pub toc: SegmentToc,
    pub header_len: u32,
    pub toc_sha256: String,
    pub whole_sha256: String,
}

impl EncodedSegment {
    pub fn decode_from_bytes(bytes: Vec<u8>) -> Result<Self, SearchError> {
        let (toc, header_len) = SegmentToc::decode_header(&bytes)?;
        let header_end_u64 = SEGMENT_PREFIX_LEN
            .checked_add(u64::from(header_len))
            .ok_or_else(|| SearchError::InvalidSegment("header end overflow".to_owned()))?;
        let header_end = usize::try_from(header_end_u64)
            .map_err(|_err| SearchError::InvalidSegment("header end usize overflow".to_owned()))?;
        let header_slice = bytes
            .get(..header_end)
            .ok_or_else(|| SearchError::InvalidSegment("truncated header".to_owned()))?;
        let toc_sha256 = sha256_hex(header_slice);
        let whole_sha256 = sha256_hex(&bytes);

        let segment = Self {
            bytes,
            toc,
            header_len,
            toc_sha256,
            whole_sha256,
        };
        for idx in 0..segment.toc.block_table.len() {
            let _verified = segment.read_verified_block(idx)?;
        }
        Ok(segment)
    }

    pub fn read_verified_block(&self, block_idx: usize) -> Result<&[u8], SearchError> {
        let entry = self
            .toc
            .block_table
            .get(block_idx)
            .ok_or_else(|| SearchError::MissingBlock(format!("block index {block_idx}")))?;
        let end_u64 = entry
            .offset
            .checked_add(entry.len)
            .ok_or_else(|| SearchError::InvalidSegment("block end overflow".to_owned()))?;
        let start = usize::try_from(entry.offset)
            .map_err(|_err| SearchError::InvalidSegment("block start overflow".to_owned()))?;
        let end = usize::try_from(end_u64)
            .map_err(|_err| SearchError::InvalidSegment("block end usize overflow".to_owned()))?;
        let slice = self
            .bytes
            .get(start..end)
            .ok_or_else(|| SearchError::InvalidSegment("block range out of bounds".to_owned()))?;
        self.toc.verify_block(block_idx, slice)?;
        Ok(slice)
    }

    pub fn decode_block_json<T: DeserializeOwned>(
        &self,
        block_idx: usize,
    ) -> Result<T, SearchError> {
        let raw = self.read_verified_block(block_idx)?;
        crate::codec::from_json_bytes(raw).map_err(|err| SearchError::Codec(err.to_string()))
    }
}

#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub(super) fn is_valid_segment_id(segment_id: &str) -> bool {
    !segment_id.is_empty()
        && segment_id != "."
        && segment_id != ".."
        && segment_id != "manifest.json"
        && !segment_id
            .chars()
            .any(|ch| ch == '/' || ch == '\\' || ch.is_control())
}

pub(super) fn prepare_embedding(
    raw: &[f32],
    pin: &EmbeddingPin,
    prepared: bool,
) -> Result<Vec<f32>, SearchError> {
    let normalized = validate_and_prepare_vector(raw, pin)?;
    if !prepared || pin.metric != VectorMetric::Cosine {
        return Ok(normalized);
    }
    if normalized
        .iter()
        .zip(raw)
        .any(|(a, b)| (a - b).abs() > 1e-6)
    {
        return Err(SearchError::InvalidSegment(
            "invalid prepared cosine vector".to_owned(),
        ));
    }
    Ok(raw.to_vec())
}

pub(super) fn index_doc_text(
    doc: &SearchDocument,
    doc_number: u32,
    postings: &mut BTreeMap<String, Vec<PostingEntry>>,
    trigrams: &mut BTreeMap<String, Vec<u32>>,
) -> u32 {
    let mut tf_map: BTreeMap<String, u32> = BTreeMap::new();
    let mut doc_trigrams: BTreeSet<[u8; 3]> = BTreeSet::new();
    let mut doc_len: u32 = 0;

    for text in doc.text_fields.values() {
        for token in tokenize(&nfc_cow(text)) {
            let count = tf_map.entry(token).or_insert(0);
            *count = count.saturating_add(1);
            doc_len = doc_len.saturating_add(1);
        }
        for tri in extract_trigrams(text) {
            doc_trigrams.insert(tri);
        }
    }
    for (term, tf) in tf_map {
        postings.entry(term).or_default().push(PostingEntry {
            doc_id: doc_number,
            tf,
        });
    }
    for tri in doc_trigrams {
        trigrams
            .entry(hex::encode(tri))
            .or_default()
            .push(doc_number);
    }
    doc_len
}
