mod analyzer;
mod bits_core;
mod dictionary;
mod doc_bits;
mod documents;
mod follow;
mod governed;
#[cfg(test)]
mod legacy_writer;
pub mod manifest;
mod packed;
mod packed_writer;
mod posting_list;
mod postings;
mod ranking;
mod related;
mod revision_core;
pub mod scoring;
mod sealed;
pub mod segment;
mod segment_reader;
pub mod store;
mod stored_text;
#[cfg(all(test, feature = "native"))]
mod tests;
pub mod types;
mod typos;
#[allow(
    unreachable_pub,
    reason = "Verus needs public types for the open specification; the module stays crate-private"
)]
mod visibility_core;
mod wire;

pub use analyzer::{extract_trigrams, fold, tokenize};
pub use follow::{AnswerLimits, Followed, Listed, Removed, SearchChanges};
pub use governed::{ReadableRecords, SearchSnapshot};
pub use manifest::{MANIFEST_FORMAT, SearchManifest, SegmentManifestEntry};
pub use related::{HeldMeaning, MEANING_ONE, ReadableText, related};
pub use revision_core::{LiveDocRef, selects_live_revision};
pub use scoring::{
    AuthorizedCorpus, AuthorizedDoc, BM25_B, BM25_K1, RRF_K, TrigramOutcome, VectorOutcome,
    bm25_block_upper_bound, bm25_idf, bm25_term_score, canonical_query_terms, cmp_hits,
    dot_product_f64, extract_snippet, rrf_fuse, score_vectors_exact, trigram_candidates,
    validate_and_prepare_vector, verify_trigram_matches,
};
pub use sealed::SealedSegment;
pub use segment::{
    BlockEntry, BlockKind, DocMetaBlock, DocMetaEntry, DocStoreBlock, EncodedSegment,
    FilterColBlock, PostingBlock, PostingBlockMeta, PostingBlockSummary, PostingDirBlock,
    PostingEntry, SEGMENT_FORMAT, SEGMENT_MAGIC, SegmentBuildConfig, SegmentToc, StoredDocFields,
    StoredVectorEntry, TrigramBlock, VectorBlock,
};
pub use segment_reader::{OpenSegment, Ready, SegmentHost};
#[cfg(feature = "native")]
pub use store::{DisaggregatedSearchStore, DisposableSearchCache, LoadedManifest, SearchIoStats};
pub use types::{
    AnalyzerPin, Correction, DocKey, EmbeddingPin, FilterPredicate, SearchDocument, SearchError,
    SearchHit, SearchMode, SearchQuery, SearchResponse, VectorMetric, VisibilitySet,
};
