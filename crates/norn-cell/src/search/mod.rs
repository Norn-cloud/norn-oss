mod analyzer;
pub mod live;
pub mod manifest;
mod revision_core;
pub mod scoring;
pub mod segment;
#[cfg(feature = "native")]
pub mod store;
#[cfg(all(test, feature = "native"))]
mod tests;
pub mod types;
mod visibility_core;

pub use analyzer::{Term, search_terms, search_words};
pub use live::{
    Asking, Candidate, CandidateSource, Candidates, Disclosed, LiveHit, LiveQuery, Meaning,
    Proposal, RECORD_ID_FIELD, SearchScope, Snippet, confirm_candidate,
};
pub use manifest::{MANIFEST_FORMAT, SearchManifest, SegmentManifestEntry};
pub use revision_core::{LiveDocRef, selects_live_revision};
pub use scoring::{
    AuthorizedCorpus, AuthorizedDoc, BM25_B, BM25_K1, Bm25Outcome, Bm25WandPlanner,
    PostingBlockRef, RRF_K, TrigramOutcome, VectorOutcome, bm25_block_upper_bound, bm25_idf,
    bm25_term_score, canonical_query_terms, cmp_hits, dot_product_f64, extract_snippet,
    extract_trigrams, rrf_fuse, score_bm25_block_max_wand, score_bm25_exhaustive,
    score_vectors_exact, tokenize, trigram_candidates, validate_and_prepare_vector,
    verify_trigram_matches,
};
pub use segment::{
    BlockEntry, BlockKind, DocMetaBlock, DocMetaEntry, DocStoreBlock, EncodedSegment,
    FilterColBlock, PostingBlock, PostingBlockMeta, PostingBlockSummary, PostingDirBlock,
    PostingEntry, SEGMENT_FORMAT, SEGMENT_MAGIC, SegmentBuildConfig, SegmentBuilder, SegmentToc,
    StoredDocFields, StoredVectorEntry, TrigramBlock, VectorBlock,
};
#[cfg(feature = "native")]
pub use store::{DisaggregatedSearchStore, DisposableSearchCache, LoadedManifest, SearchIoStats};
pub use types::{
    AnalyzerPin, DocKey, EmbeddingPin, FilterPredicate, SearchDocument, SearchError, SearchHit,
    SearchMode, SearchQuery, SearchResponse, VectorMetric, VisibilitySet,
};
