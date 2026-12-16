#![doc = " Kosha-style block-addressed immutable search segment (`norn.search.segment/2`)."]
#![doc = ""]
#![doc = " Layout:"]
#![doc = " - Bytes `0..4`: ASCII magic `b\"NSG2\"`"]
#![doc = " - Bytes `4..8`: big-endian `header_len: u32`"]
#![doc = " - Bytes `8..(8 + header_len)`: canonical JSON [`SegmentToc`]"]
#![doc = " - Bytes `(8 + header_len)..`: concatenated independently range-addressable,"]
#![doc = "   SHA-256-verified block payloads (`DocMeta`, `FilterCol`, `PostingDir`,"]
#![doc = "   `Posting`, `DocStore`, `Trigram`, `Vector`)."]

use std::collections::{BTreeMap, BTreeSet};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use transparency_sha2::{Digest as _, Sha256};

use crate::codec::canonical_json;

use super::scoring::{extract_trigrams, term_bucket, tokenize, validate_and_prepare_vector};
use super::types::{AnalyzerPin, EmbeddingPin, SearchDocument, SearchError, VectorMetric};

#[doc = " Canonical format identifier for [`SegmentToc`]."]
pub const SEGMENT_FORMAT: &str = "norn.search.segment/2";

#[doc = " Four-byte framing magic prefix for encoded segments."]
pub const SEGMENT_MAGIC: &[u8; 4] = b"NSG2";

#[doc = " Fixed framing prefix length (`4` bytes magic + `4` bytes `header_len`)."]
pub const SEGMENT_PREFIX_LEN: u64 = 8;

#[doc = " Block chunking configuration for [`SegmentBuilder`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentBuildConfig {
    #[doc = " Maximum postings per [`BlockKind::Posting`] block for Block-Max WAND."]
    pub posting_block_size: u32,
    #[doc = " Maximum documents per [`BlockKind::DocStore`] chunk."]
    pub doc_store_block_size: u32,
    #[doc = " Maximum vectors per [`BlockKind::Vector`] chunk."]
    pub vector_block_size: u32,
    #[doc = " Number of deterministic buckets for [`BlockKind::PostingDir`] blocks."]
    pub term_buckets: u32,
    #[doc = " Number of deterministic buckets for [`BlockKind::Trigram`] blocks."]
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

#[doc = " Kind of independently range-addressable block inside a segment."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    #[doc = " Compact document metadata (`doc_id -> object_type, object_id, version, commit_seq, doc_len`)."]
    DocMeta,
    #[doc = " Per-filter-field inverted column (`value -> sorted doc_ids`)."]
    FilterCol,
    #[doc = " Bucketed lightweight posting directory for exact `df_auth` and WAND upper bounds."]
    PostingDir,
    #[doc = " Chunked posting list payload with per-block `max_tf` and `min_doc_len`."]
    Posting,
    #[doc = " Chunked stored text and filter fields for authorized snippet extraction and compaction."]
    DocStore,
    #[doc = " Bucketed trigram inverted lists for substring candidate generation."]
    Trigram,
    #[doc = " Chunked normalized embeddings with optional coarse partition metadata."]
    Vector,
}

#[doc = " Per-posting-block upper-bound metadata for Block-Max WAND pruning."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostingBlockMeta {
    #[doc = " Indexed term covered by this posting block."]
    pub term: String,
    #[doc = " Zero-based chunk ordinal for `term`."]
    pub chunk_index: u32,
    #[doc = " Minimum segment-local `doc_id` in this block."]
    pub min_doc_id: u32,
    #[doc = " Maximum segment-local `doc_id` in this block."]
    pub max_doc_id: u32,
    #[doc = " Maximum term frequency in this block."]
    pub max_tf: u32,
    #[doc = " Minimum document token length among documents in this block."]
    pub min_doc_len: u32,
    #[doc = " Number of posting entries stored in this block."]
    pub posting_count: u32,
}

#[doc = " Descriptor for one range-addressable, SHA-256-verified block."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockEntry {
    #[doc = " Semantic kind of block."]
    pub kind: BlockKind,
    #[doc = " Unique deterministic label within this segment."]
    pub label: String,
    #[doc = " Absolute byte offset from the start of the encoded segment."]
    pub offset: u64,
    #[doc = " Exact byte length of the block payload."]
    pub len: u64,
    #[doc = " Lower-case hexadecimal SHA-256 digest of the block payload bytes."]
    pub sha256: String,
    #[doc = " Optional Block-Max WAND metadata present on [`BlockKind::Posting`] blocks."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posting_meta: Option<PostingBlockMeta>,
}

#[doc = " Segment table of contents stored in the header block."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentToc {
    #[doc = " Format version tag (`\"norn.search.segment/2\"`)."]
    pub format: String,
    #[doc = " Unique immutable segment identifier."]
    pub segment_id: String,
    #[doc = " Pinned lexical analyzer configuration."]
    pub analyzer: AnalyzerPin,
    #[doc = " Optional pinned embedding model configuration."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding: Option<EmbeddingPin>,
    #[doc = " Number of documents indexed in this segment."]
    pub doc_count: u32,
    #[doc = " Chunk size used for [`BlockKind::DocStore`] blocks."]
    pub doc_store_block_size: u32,
    #[doc = " Bucket count used for [`BlockKind::PostingDir`] blocks."]
    pub term_buckets: u32,
    #[doc = " Bucket count used for [`BlockKind::Trigram`] blocks."]
    pub trigram_buckets: u32,
    #[doc = " Ordered table of range-addressable blocks."]
    pub block_table: Vec<BlockEntry>,
}

impl SegmentToc {
    #[doc = " Verifies that `bytes` matches the expected length and SHA-256 digest for `block_idx`."]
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

    #[doc = " Finds the index and descriptor of a block by `(kind, label)`."]
    #[must_use]
    pub fn find_block(&self, kind: BlockKind, label: &str) -> Option<(usize, &BlockEntry)> {
        self.block_table
            .iter()
            .enumerate()
            .find(|(_idx, entry)| entry.kind == kind && entry.label == label)
    }

    #[doc = " Returns all `(block_idx, &BlockEntry)` entries matching `kind`."]
    #[must_use]
    pub fn blocks_of_kind(&self, kind: BlockKind) -> Vec<(usize, &BlockEntry)> {
        self.block_table
            .iter()
            .enumerate()
            .filter(|(_idx, entry)| entry.kind == kind)
            .collect()
    }

    #[doc = " Decodes and validates a segment header prefix (`NSG2` + `header_len` + `SegmentToc`)."]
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
        let toc: Self =
            serde_json::from_slice(toc_bytes).map_err(|err| SearchError::Codec(err.to_string()))?;
        if toc.format != SEGMENT_FORMAT {
            return Err(SearchError::InvalidSegment(format!(
                "unsupported segment format `{}`",
                toc.format
            )));
        }
        Ok((toc, header_len))
    }
}

#[doc = " Per-document metadata stored inside [`DocMetaBlock`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocMetaEntry {
    #[doc = " Segment-local dense document identifier."]
    pub doc_id: u32,
    #[doc = " Ontology object type name."]
    pub object_type: String,
    #[doc = " Object identifier within `object_type`."]
    pub object_id: String,
    #[doc = " Monotonic document version."]
    pub version: u64,
    #[doc = " Commit sequence at which this version was observed."]
    pub commit_seq: u64,
    #[doc = " Total lexical token count across all text fields of this document."]
    pub doc_len: u32,
}

#[doc = " Payload of a [`BlockKind::DocMeta`] block."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocMetaBlock {
    #[doc = " Document metadata sorted by `doc_id` ascending."]
    pub docs: Vec<DocMetaEntry>,
}

#[doc = " Payload of a [`BlockKind::FilterCol`] block."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterColBlock {
    #[doc = " Filter column field name."]
    pub field: String,
    #[doc = " Exact filter value -> sorted segment-local `doc_id`s."]
    pub values: BTreeMap<String, Vec<u32>>,
}

#[doc = " Lightweight per-block summary stored inside [`PostingDirBlock`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostingBlockSummary {
    #[doc = " Index into [`SegmentToc::block_table`] of the corresponding [`BlockKind::Posting`] block."]
    pub block_index: u32,
    #[doc = " Maximum term frequency inside that posting block."]
    pub max_tf: u32,
    #[doc = " Minimum document token length among docs in that posting block."]
    pub min_doc_len: u32,
    #[doc = " Sorted segment-local `doc_id`s appearing in that posting block."]
    pub doc_ids: Vec<u32>,
}

#[doc = " Payload of a [`BlockKind::PostingDir`] block."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostingDirBlock {
    #[doc = " Deterministic bucket ordinal."]
    pub bucket: u32,
    #[doc = " Term -> ordered list of posting block summaries."]
    pub terms: BTreeMap<String, Vec<PostingBlockSummary>>,
}

#[doc = " Single `(doc_id, tf)` posting inside [`PostingBlock`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostingEntry {
    #[doc = " Segment-local document identifier."]
    pub doc_id: u32,
    #[doc = " Term frequency within `doc_id`."]
    pub tf: u32,
}

#[doc = " Payload of a [`BlockKind::Posting`] block."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostingBlock {
    #[doc = " Indexed term."]
    pub term: String,
    #[doc = " Zero-based chunk ordinal for `term`."]
    pub chunk_index: u32,
    #[doc = " Maximum term frequency in `postings`."]
    pub max_tf: u32,
    #[doc = " Minimum document token length among docs in `postings`."]
    pub min_doc_len: u32,
    #[doc = " Postings sorted by `doc_id` ascending."]
    pub postings: Vec<PostingEntry>,
}

#[doc = " Stored fields for one document inside [`DocStoreBlock`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredDocFields {
    #[doc = " Segment-local document identifier."]
    pub doc_id: u32,
    #[doc = " Original searchable text fields."]
    pub text_fields: BTreeMap<String, String>,
    #[doc = " Original exact-match filter fields."]
    pub filter_fields: BTreeMap<String, String>,
}

#[doc = " Payload of a [`BlockKind::DocStore`] block."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocStoreBlock {
    #[doc = " Zero-based chunk ordinal (`doc_id / doc_store_block_size`)."]
    pub chunk_index: u32,
    #[doc = " Minimum `doc_id` stored in this chunk."]
    pub min_doc_id: u32,
    #[doc = " Maximum `doc_id` stored in this chunk."]
    pub max_doc_id: u32,
    #[doc = " Stored document fields sorted by `doc_id` ascending."]
    pub docs: Vec<StoredDocFields>,
}

#[doc = " Payload of a [`BlockKind::Trigram`] block."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrigramBlock {
    #[doc = " Deterministic trigram bucket ordinal."]
    pub bucket: u32,
    #[doc = " Hex-encoded 3-byte lowercase trigram -> sorted `doc_id`s."]
    pub postings: BTreeMap<String, Vec<u32>>,
}

#[doc = " Stored normalized embedding entry inside [`VectorBlock`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredVectorEntry {
    #[doc = " Segment-local document identifier."]
    pub doc_id: u32,
    #[doc = " IEEE-754 `f32::to_bits()` representation of the prepared vector."]
    pub vector_bits: Vec<u32>,
    #[doc = " Optional deterministic per-document coarse partition identifier."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition_id: Option<u32>,
}

#[doc = " Payload of a [`BlockKind::Vector`] block."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VectorBlock {
    #[doc = " Zero-based chunk ordinal."]
    pub chunk_index: u32,
    #[doc = " Embedding dimensionality."]
    pub dims: u32,
    #[doc = " Similarity metric pinned for this vector block."]
    pub metric: VectorMetric,
    #[doc = " Stored vector entries sorted by `doc_id` ascending."]
    pub entries: Vec<StoredVectorEntry>,
}

#[doc = " Complete encoded immutable search segment."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedSegment {
    #[doc = " Full framed segment bytes (`NSG2` + `header_len` + TOC JSON + block payloads)."]
    pub bytes: Vec<u8>,
    #[doc = " Parsed table of contents with exact absolute block offsets and SHA-256 digests."]
    pub toc: SegmentToc,
    #[doc = " Byte length of the canonical TOC JSON."]
    pub header_len: u32,
    #[doc = " Lower-case hex SHA-256 of the header slice (`0..(8 + header_len)`)."]
    pub toc_sha256: String,
    #[doc = " Lower-case hex SHA-256 of the entire segment payload."]
    pub whole_sha256: String,
}

impl EncodedSegment {
    #[doc = " Decodes a complete segment from raw bytes, verifying the header and every block's SHA-256."]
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

    #[doc = " Reads and SHA-256-verifies block `block_idx` directly from `self.bytes`."]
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

    #[doc = " Reads, verifies, and JSON-decodes block `block_idx`."]
    pub fn decode_block_json<T: DeserializeOwned>(
        &self,
        block_idx: usize,
    ) -> Result<T, SearchError> {
        let raw = self.read_verified_block(block_idx)?;
        serde_json::from_slice(raw).map_err(|err| SearchError::Codec(err.to_string()))
    }
}

#[doc = " Deterministic builder for [`EncodedSegment`]."]
pub struct SegmentBuilder;

impl SegmentBuilder {
    #[doc = " Builds an immutable block-addressed segment using default chunking parameters."]
    pub fn build(
        segment_id: impl Into<String>,
        analyzer: AnalyzerPin,
        embedding: Option<EmbeddingPin>,
        docs: &[SearchDocument],
    ) -> Result<EncodedSegment, SearchError> {
        Self::build_with_config(
            segment_id,
            analyzer,
            embedding,
            docs,
            SegmentBuildConfig::default(),
        )
    }

    #[doc = " Builds an immutable block-addressed segment with explicit [`SegmentBuildConfig`]."]
    pub fn build_with_config(
        segment_id: impl Into<String>,
        analyzer: AnalyzerPin,
        embedding: Option<EmbeddingPin>,
        docs: &[SearchDocument],
        config: SegmentBuildConfig,
    ) -> Result<EncodedSegment, SearchError> {
        let segment_id = segment_id.into();
        validate_build_inputs(&segment_id, embedding.as_ref(), config)?;
        let sorted_docs = sort_and_validate_docs(docs)?;

        let mut collector = BlockCollector::default();
        let indexed = index_documents(&sorted_docs, embedding.as_ref())?;

        push_doc_meta_block(&mut collector, &indexed.doc_metas)?;
        push_filter_blocks(&mut collector, &indexed.filter_cols)?;
        push_posting_and_dir_blocks(&mut collector, &indexed.postings, &indexed.doc_lens, config)?;
        push_doc_store_blocks(&mut collector, &sorted_docs, config.doc_store_block_size)?;
        push_trigram_blocks(&mut collector, &indexed.trigrams, config.trigram_buckets)?;
        if let Some(pin) = embedding.as_ref() {
            push_vector_blocks(
                &mut collector,
                &indexed.vectors,
                pin,
                config.vector_block_size,
            )?;
        }

        let doc_count = u32::try_from(sorted_docs.len())
            .map_err(|_err| SearchError::InvalidSegment("doc_count exceeds u32".to_owned()))?;
        let toc = SegmentToc {
            format: SEGMENT_FORMAT.to_owned(),
            segment_id,
            analyzer,
            embedding,
            doc_count,
            doc_store_block_size: config.doc_store_block_size,
            term_buckets: config.term_buckets,
            trigram_buckets: config.trigram_buckets,
            block_table: collector.entries,
        };
        finalize_segment(toc, &collector.payloads)
    }
}

#[doc = " Deterministic label for a [`BlockKind::DocMeta`] block."]
#[must_use]
pub const fn doc_meta_label() -> &'static str {
    "doc_meta"
}

#[doc = " Deterministic label for a [`BlockKind::FilterCol`] block."]
#[must_use]
pub fn filter_col_label(field: &str) -> String {
    format!("filter:{field}")
}

#[doc = " Deterministic label for a [`BlockKind::PostingDir`] bucket block."]
#[must_use]
pub fn posting_dir_label(bucket: u32) -> String {
    format!("posting_dir:{bucket}")
}

#[doc = " Deterministic label for a [`BlockKind::Posting`] block."]
#[must_use]
pub fn posting_label(term: &str, chunk_index: u32) -> String {
    format!("posting:{term}#{chunk_index}")
}

#[doc = " Deterministic label for a [`BlockKind::DocStore`] chunk block."]
#[must_use]
pub fn doc_store_label(chunk_index: u32) -> String {
    format!("doc_store#{chunk_index}")
}

#[doc = " Deterministic label for a [`BlockKind::Trigram`] bucket block."]
#[must_use]
pub fn trigram_label(bucket: u32) -> String {
    format!("trigram:{bucket}")
}

#[doc = " Deterministic label for a [`BlockKind::Vector`] chunk block."]
#[must_use]
pub fn vector_label(chunk_index: u32) -> String {
    format!("vector#{chunk_index}")
}

#[doc = " Computes lower-case hex SHA-256 of arbitrary bytes."]
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[derive(Default)]
struct BlockCollector {
    entries: Vec<BlockEntry>,
    payloads: Vec<Vec<u8>>,
}

impl BlockCollector {
    fn push(
        &mut self,
        kind: BlockKind,
        label: String,
        payload: Vec<u8>,
        posting_meta: Option<PostingBlockMeta>,
    ) -> Result<u32, SearchError> {
        let block_index = u32::try_from(self.entries.len())
            .map_err(|_err| SearchError::InvalidSegment("block count exceeds u32".to_owned()))?;
        let len = u64::try_from(payload.len())
            .map_err(|_err| SearchError::InvalidSegment("block payload too large".to_owned()))?;
        let sha256 = sha256_hex(&payload);
        self.entries.push(BlockEntry {
            kind,
            label,
            offset: 0,
            len,
            sha256,
            posting_meta,
        });
        self.payloads.push(payload);
        Ok(block_index)
    }
}

struct IndexedData {
    doc_metas: Vec<DocMetaEntry>,
    doc_lens: BTreeMap<u32, u32>,
    filter_cols: BTreeMap<String, BTreeMap<String, Vec<u32>>>,
    postings: BTreeMap<String, Vec<PostingEntry>>,
    trigrams: BTreeMap<String, Vec<u32>>,
    vectors: Vec<StoredVectorEntry>,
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

fn validate_build_inputs(
    segment_id: &str,
    embedding: Option<&EmbeddingPin>,
    config: SegmentBuildConfig,
) -> Result<(), SearchError> {
    if !is_valid_segment_id(segment_id) {
        return Err(SearchError::InvalidSegment(format!(
            "segment_id `{segment_id}` must be a safe non-empty single path segment"
        )));
    }
    if config.posting_block_size == 0
        || config.doc_store_block_size == 0
        || config.vector_block_size == 0
        || config.term_buckets == 0
        || config.trigram_buckets == 0
    {
        return Err(SearchError::InvalidSegment(
            "segment build block sizes and bucket counts must be > 0".to_owned(),
        ));
    }
    if let Some(pin) = embedding
        && pin.dims == 0
    {
        return Err(SearchError::ZeroDimension);
    }
    Ok(())
}

fn sort_and_validate_docs(docs: &[SearchDocument]) -> Result<Vec<&SearchDocument>, SearchError> {
    let mut sorted: Vec<&SearchDocument> = docs.iter().collect();
    sorted.sort_by_key(|doc| doc.doc_id);
    let mut seen = BTreeSet::new();
    for doc in &sorted {
        if !seen.insert(doc.doc_id) {
            return Err(SearchError::InvalidSegment(format!(
                "duplicate doc_id {} in segment",
                doc.doc_id
            )));
        }
    }
    Ok(sorted)
}

fn index_documents(
    docs: &[&SearchDocument],
    embedding_pin: Option<&EmbeddingPin>,
) -> Result<IndexedData, SearchError> {
    let mut out = IndexedData {
        doc_metas: Vec::with_capacity(docs.len()),
        doc_lens: BTreeMap::new(),
        filter_cols: BTreeMap::new(),
        postings: BTreeMap::new(),
        trigrams: BTreeMap::new(),
        vectors: Vec::new(),
    };
    for doc in docs {
        let doc_len = index_doc_text(doc, &mut out.postings, &mut out.trigrams);
        out.doc_lens.insert(doc.doc_id, doc_len);
        out.doc_metas.push(DocMetaEntry {
            doc_id: doc.doc_id,
            object_type: doc.object_type.clone(),
            object_id: doc.object_id.clone(),
            version: doc.version,
            commit_seq: doc.commit_seq,
            doc_len,
        });
        for (field, value) in &doc.filter_fields {
            out.filter_cols
                .entry(field.clone())
                .or_default()
                .entry(value.clone())
                .or_default()
                .push(doc.doc_id);
        }
        if let Some(raw_vec) = doc.embedding.as_deref() {
            let pin = embedding_pin.ok_or(SearchError::MissingEmbeddingPin)?;
            let prepared = validate_and_prepare_vector(raw_vec, pin)?;
            let partition_id = Some(coarse_partition_id(&prepared));
            let vector_bits = prepared.into_iter().map(f32::to_bits).collect();
            out.vectors.push(StoredVectorEntry {
                doc_id: doc.doc_id,
                vector_bits,
                partition_id,
            });
        }
    }
    Ok(out)
}

fn index_doc_text(
    doc: &SearchDocument,
    postings: &mut BTreeMap<String, Vec<PostingEntry>>,
    trigrams: &mut BTreeMap<String, Vec<u32>>,
) -> u32 {
    let mut tf_map: BTreeMap<String, u32> = BTreeMap::new();
    let mut doc_trigrams: BTreeSet<[u8; 3]> = BTreeSet::new();
    let mut doc_len: u32 = 0;

    for text in doc.text_fields.values() {
        for token in tokenize(text) {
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
            doc_id: doc.doc_id,
            tf,
        });
    }
    for tri in doc_trigrams {
        trigrams
            .entry(hex::encode(tri))
            .or_default()
            .push(doc.doc_id);
    }
    doc_len
}

fn coarse_partition_id(vector: &[f32]) -> u32 {
    let mut bits: u32 = 0;
    for (idx, coord) in vector.iter().take(8).enumerate() {
        if *coord >= 0.0
            && let Ok(shift) = u32::try_from(idx)
            && let Some(mask) = 1_u32.checked_shl(shift)
        {
            bits |= mask;
        }
    }
    bits
}

fn push_doc_meta_block(
    collector: &mut BlockCollector,
    doc_metas: &[DocMetaEntry],
) -> Result<(), SearchError> {
    let block = DocMetaBlock {
        docs: doc_metas.to_vec(),
    };
    let bytes = encode_canonical(&block)?;
    let _idx = collector.push(BlockKind::DocMeta, doc_meta_label().to_owned(), bytes, None)?;
    Ok(())
}

fn push_filter_blocks(
    collector: &mut BlockCollector,
    filter_cols: &BTreeMap<String, BTreeMap<String, Vec<u32>>>,
) -> Result<(), SearchError> {
    for (field, values) in filter_cols {
        let block = FilterColBlock {
            field: field.clone(),
            values: values.clone(),
        };
        let bytes = encode_json_bytes(&block)?;
        let _idx = collector.push(BlockKind::FilterCol, filter_col_label(field), bytes, None)?;
    }
    Ok(())
}

fn push_posting_and_dir_blocks(
    collector: &mut BlockCollector,
    postings: &BTreeMap<String, Vec<PostingEntry>>,
    doc_lens: &BTreeMap<u32, u32>,
    config: SegmentBuildConfig,
) -> Result<(), SearchError> {
    let chunk_size = usize::try_from(config.posting_block_size)
        .map_err(|_err| SearchError::InvalidSegment("posting_block_size overflow".to_owned()))?;
    let mut dir_buckets: BTreeMap<u32, BTreeMap<String, Vec<PostingBlockSummary>>> =
        BTreeMap::new();

    for (term, entries) in postings {
        let bucket = term_bucket(term, config.term_buckets);
        let term_summaries = dir_buckets
            .entry(bucket)
            .or_default()
            .entry(term.clone())
            .or_default();

        for (chunk_idx_usize, chunk) in entries.chunks(chunk_size).enumerate() {
            let chunk_index = u32::try_from(chunk_idx_usize)
                .map_err(|_err| SearchError::InvalidSegment("chunk index overflow".to_owned()))?;
            let summary = push_one_posting_block(collector, term, chunk_index, chunk, doc_lens)?;
            term_summaries.push(summary);
        }
    }

    for (bucket, terms) in dir_buckets {
        let block = PostingDirBlock { bucket, terms };
        let bytes = encode_json_bytes(&block)?;
        let _idx = collector.push(
            BlockKind::PostingDir,
            posting_dir_label(bucket),
            bytes,
            None,
        )?;
    }
    Ok(())
}

fn push_one_posting_block(
    collector: &mut BlockCollector,
    term: &str,
    chunk_index: u32,
    chunk: &[PostingEntry],
    doc_lens: &BTreeMap<u32, u32>,
) -> Result<PostingBlockSummary, SearchError> {
    let mut max_tf: u32 = 0;
    let mut min_doc_len: u32 = u32::MAX;
    let mut doc_ids = Vec::with_capacity(chunk.len());
    for entry in chunk {
        if entry.tf > max_tf {
            max_tf = entry.tf;
        }
        let dl = doc_lens.get(&entry.doc_id).copied().unwrap_or(1);
        if dl < min_doc_len {
            min_doc_len = dl;
        }
        doc_ids.push(entry.doc_id);
    }
    if min_doc_len == u32::MAX {
        min_doc_len = 1;
    }
    let min_doc_id = chunk.first().map_or(0, |entry| entry.doc_id);
    let max_doc_id = chunk.last().map_or(0, |entry| entry.doc_id);
    let posting_count = u32::try_from(chunk.len())
        .map_err(|_err| SearchError::InvalidSegment("posting chunk too large".to_owned()))?;

    let block = PostingBlock {
        term: term.to_owned(),
        chunk_index,
        max_tf,
        min_doc_len,
        postings: chunk.to_vec(),
    };
    let meta = PostingBlockMeta {
        term: term.to_owned(),
        chunk_index,
        min_doc_id,
        max_doc_id,
        max_tf,
        min_doc_len,
        posting_count,
    };
    let bytes = encode_canonical(&block)?;
    let block_index = collector.push(
        BlockKind::Posting,
        posting_label(term, chunk_index),
        bytes,
        Some(meta),
    )?;
    Ok(PostingBlockSummary {
        block_index,
        max_tf,
        min_doc_len,
        doc_ids,
    })
}

fn push_doc_store_blocks(
    collector: &mut BlockCollector,
    docs: &[&SearchDocument],
    doc_store_block_size: u32,
) -> Result<(), SearchError> {
    let mut chunks: BTreeMap<u32, Vec<StoredDocFields>> = BTreeMap::new();
    for doc in docs {
        let chunk_index = doc.doc_id.checked_div(doc_store_block_size).unwrap_or(0);
        chunks
            .entry(chunk_index)
            .or_default()
            .push(StoredDocFields {
                doc_id: doc.doc_id,
                text_fields: doc.text_fields.clone(),
                filter_fields: doc.filter_fields.clone(),
            });
    }
    for (chunk_index, stored_docs) in chunks {
        let min_doc_id = stored_docs.first().map_or(0, |doc| doc.doc_id);
        let max_doc_id = stored_docs.last().map_or(0, |doc| doc.doc_id);
        let block = DocStoreBlock {
            chunk_index,
            min_doc_id,
            max_doc_id,
            docs: stored_docs,
        };
        let bytes = encode_json_bytes(&block)?;
        let _idx = collector.push(
            BlockKind::DocStore,
            doc_store_label(chunk_index),
            bytes,
            None,
        )?;
    }
    Ok(())
}

fn push_trigram_blocks(
    collector: &mut BlockCollector,
    trigrams: &BTreeMap<String, Vec<u32>>,
    trigram_buckets: u32,
) -> Result<(), SearchError> {
    let mut buckets: BTreeMap<u32, BTreeMap<String, Vec<u32>>> = BTreeMap::new();
    for (tri_hex, doc_ids) in trigrams {
        let bucket = term_bucket(tri_hex, trigram_buckets);
        buckets
            .entry(bucket)
            .or_default()
            .insert(tri_hex.clone(), doc_ids.clone());
    }
    for (bucket, postings) in buckets {
        let block = TrigramBlock { bucket, postings };
        let bytes = encode_json_bytes(&block)?;
        let _idx = collector.push(BlockKind::Trigram, trigram_label(bucket), bytes, None)?;
    }
    Ok(())
}

fn push_vector_blocks(
    collector: &mut BlockCollector,
    vectors: &[StoredVectorEntry],
    pin: &EmbeddingPin,
    vector_block_size: u32,
) -> Result<(), SearchError> {
    let chunk_size = usize::try_from(vector_block_size)
        .map_err(|_err| SearchError::InvalidSegment("vector_block_size overflow".to_owned()))?;
    for (chunk_idx_usize, chunk) in vectors.chunks(chunk_size).enumerate() {
        let chunk_index = u32::try_from(chunk_idx_usize).map_err(|_err| {
            SearchError::InvalidSegment("vector chunk index overflow".to_owned())
        })?;
        let block = VectorBlock {
            chunk_index,
            dims: pin.dims,
            metric: pin.metric,
            entries: chunk.to_vec(),
        };
        let bytes = encode_canonical(&block)?;
        let _idx = collector.push(BlockKind::Vector, vector_label(chunk_index), bytes, None)?;
    }
    Ok(())
}

fn finalize_segment(
    mut toc: SegmentToc,
    payloads: &[Vec<u8>],
) -> Result<EncodedSegment, SearchError> {
    let mut base_offset: u64 = 0;
    let mut toc_bytes = Vec::new();
    let mut converged = false;

    for _iter in 0..10_u8 {
        assign_offsets(&mut toc.block_table, base_offset)?;
        toc_bytes = encode_canonical(&toc)?;
        let header_len = u32::try_from(toc_bytes.len())
            .map_err(|_err| SearchError::InvalidSegment("TOC exceeds u32 bytes".to_owned()))?;
        let needed_base = SEGMENT_PREFIX_LEN
            .checked_add(u64::from(header_len))
            .ok_or_else(|| SearchError::InvalidSegment("header offset overflow".to_owned()))?;
        if needed_base == base_offset {
            converged = true;
            break;
        }
        base_offset = needed_base;
    }
    if !converged {
        return Err(SearchError::InvalidSegment(
            "segment TOC offsets failed to converge".to_owned(),
        ));
    }

    let header_len = u32::try_from(toc_bytes.len())
        .map_err(|_err| SearchError::InvalidSegment("TOC exceeds u32 bytes".to_owned()))?;
    let payload_total: usize = payloads.iter().try_fold(0_usize, |acc, p| {
        acc.checked_add(p.len())
            .ok_or_else(|| SearchError::InvalidSegment("segment size overflow".to_owned()))
    })?;
    let total_len = 8_usize
        .checked_add(toc_bytes.len())
        .and_then(|v| v.checked_add(payload_total))
        .ok_or_else(|| SearchError::InvalidSegment("segment total size overflow".to_owned()))?;

    let mut bytes = Vec::with_capacity(total_len);
    bytes.extend_from_slice(SEGMENT_MAGIC);
    bytes.extend_from_slice(&header_len.to_be_bytes());
    bytes.extend_from_slice(&toc_bytes);
    let toc_sha256 = sha256_hex(&bytes);
    for payload in payloads {
        bytes.extend_from_slice(payload);
    }
    let whole_sha256 = sha256_hex(&bytes);

    Ok(EncodedSegment {
        bytes,
        toc,
        header_len,
        toc_sha256,
        whole_sha256,
    })
}

fn assign_offsets(entries: &mut [BlockEntry], base_offset: u64) -> Result<(), SearchError> {
    let mut cursor = base_offset;
    for entry in entries {
        entry.offset = cursor;
        cursor = cursor
            .checked_add(entry.len)
            .ok_or_else(|| SearchError::InvalidSegment("block offset overflow".to_owned()))?;
    }
    Ok(())
}

fn encode_canonical<T: Serialize>(value: &T) -> Result<Vec<u8>, SearchError> {
    let text = canonical_json(value).map_err(|err| SearchError::Codec(err.to_string()))?;
    Ok(text.into_bytes())
}

fn encode_json_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>, SearchError> {
    let text = serde_json::to_string(value).map_err(|err| SearchError::Codec(err.to_string()))?;
    Ok(text.into_bytes())
}
