use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::codec::canonical_json;

use super::segment::{
    BlockEntry, BlockKind, DocMetaBlock, DocMetaEntry, DocStoreBlock, EncodedSegment,
    FilterColBlock, PostingBlock, PostingBlockMeta, PostingBlockSummary, PostingDirBlock,
    PostingEntry, SEGMENT_FORMAT, SEGMENT_MAGIC, SEGMENT_PREFIX_LEN, SegmentBuildConfig,
    SegmentToc, StoredDocFields, StoredVectorEntry, TrigramBlock, VectorBlock, index_doc_text,
    is_valid_segment_id, prepare_embedding, sha256_hex,
};
use super::types::{AnalyzerPin, EmbeddingPin, SearchDocument, SearchError};

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

pub(super) struct SegmentBuilder;

impl SegmentBuilder {
    pub(super) fn build(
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

    pub(super) fn build_with_config(
        segment_id: impl Into<String>,
        analyzer: AnalyzerPin,
        embedding: Option<EmbeddingPin>,
        docs: &[SearchDocument],
        config: SegmentBuildConfig,
    ) -> Result<EncodedSegment, SearchError> {
        Self::encode(segment_id, analyzer, embedding, docs, config, false)
    }

    pub(super) fn rebuild_prepared(
        segment_id: impl Into<String>,
        analyzer: AnalyzerPin,
        embedding: Option<EmbeddingPin>,
        docs: &[SearchDocument],
        config: SegmentBuildConfig,
    ) -> Result<EncodedSegment, SearchError> {
        Self::encode(segment_id, analyzer, embedding, docs, config, true)
    }

    fn encode(
        segment_id: impl Into<String>,
        analyzer: AnalyzerPin,
        embedding: Option<EmbeddingPin>,
        docs: &[SearchDocument],
        config: SegmentBuildConfig,
        prepared_vectors: bool,
    ) -> Result<EncodedSegment, SearchError> {
        let segment_id = segment_id.into();
        validate_build_inputs(&segment_id, embedding.as_ref(), config)?;
        let sorted_docs = sort_and_validate_docs(docs)?;

        let mut collector = BlockCollector::default();
        let indexed = index_documents(&sorted_docs, embedding.as_ref(), prepared_vectors)?;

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

pub(super) const fn doc_meta_label() -> &'static str {
    "doc_meta"
}

pub(super) fn filter_col_label(field: &str) -> String {
    format!("filter:{field}")
}

pub(super) fn posting_dir_label(bucket: u32) -> String {
    format!("posting_dir:{bucket}")
}

pub(super) fn posting_label(term: &str, chunk_index: u32) -> String {
    format!("posting:{term}#{chunk_index}")
}

pub(super) fn doc_store_label(chunk_index: u32) -> String {
    format!("doc_store#{chunk_index}")
}

pub(super) fn trigram_label(bucket: u32) -> String {
    format!("trigram:{bucket}")
}

pub(super) fn vector_label(chunk_index: u32) -> String {
    format!("vector#{chunk_index}")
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
    prepared_vectors: bool,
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
        let doc_len = index_doc_text(doc, doc.doc_id, &mut out.postings, &mut out.trigrams);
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
            let prepared = prepare_embedding(raw_vec, pin, prepared_vectors)?;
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

fn term_bucket(key: &str, buckets: u32) -> u32 {
    let denom = u64::from(buckets.max(1));
    let mut hash = FNV_OFFSET_BASIS;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    let rem = hash.checked_rem(denom).unwrap_or(0);
    u32::try_from(rem).unwrap_or(0)
}
