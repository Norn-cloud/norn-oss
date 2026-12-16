#![doc = " Authorized-corpus-exact BM25, Block-Max WAND, vector, trigram, and RRF scoring."]
#![doc = ""]
#![doc = " Strict hidden-document non-interference: unauthorized, tombstoned, superseded,"]
#![doc = " and filtered-out documents never enter `N_auth`, `avgdl_auth`, `df_auth`,"]
#![doc = " scores, ranks, counts, or snippets."]

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use super::segment::{
    DocMetaBlock, FilterColBlock, PostingBlock, PostingBlockSummary, StoredDocFields, VectorBlock,
};
use super::types::{
    EmbeddingPin, FilterPredicate, SearchError, SearchHit, VectorMetric, VisibilitySet,
};

#[doc = " Standard BM25 term-frequency saturation constant (`k1 = 1.2`)."]
pub const BM25_K1: f64 = 1.2;

#[doc = " Standard BM25 length-normalization constant (`b = 0.75`)."]
pub const BM25_B: f64 = 0.75;

#[doc = " Standard Reciprocal Rank Fusion smoothing constant (`k = 60.0`)."]
pub const RRF_K: f64 = 60.0;

const MAX_SNIPPET_CHARS: usize = 160;
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

#[doc = " Splits text into lowercase Unicode alphanumeric tokens deterministically."]
#[must_use]
pub fn tokenize(text: &str) -> Vec<String> {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(str::to_lowercase)
        .collect()
}

#[doc = " Returns query terms deduplicated and sorted lexicographically with query frequency."]
#[must_use]
pub fn canonical_query_terms(query: &str) -> Vec<(String, u32)> {
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for term in tokenize(query) {
        let entry = counts.entry(term).or_insert(0);
        *entry = entry.saturating_add(1);
    }
    counts.into_iter().collect()
}

#[doc = " Extracts unique 3-byte trigrams from lowercased UTF-8 text."]
#[must_use]
pub fn extract_trigrams(text: &str) -> BTreeSet<[u8; 3]> {
    let lower = text.to_lowercase();
    let bytes = lower.as_bytes();
    let mut out = BTreeSet::new();
    for window in bytes.windows(3) {
        if let [first, second, third] = *window {
            out.insert([first, second, third]);
        }
    }
    out
}

#[doc = " Maps a term or trigram key deterministically into `0..buckets`."]
#[must_use]
pub fn term_bucket(key: &str, buckets: u32) -> u32 {
    let denom = u64::from(buckets.max(1));
    let mut hash = FNV_OFFSET_BASIS;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    let rem = hash.checked_rem(denom).unwrap_or(0);
    u32::try_from(rem).unwrap_or(0)
}

#[doc = " Validates dimensionality and finiteness of `raw` against `pin`, normalizing"]
#[doc = " unit length when [`VectorMetric::Cosine`] is configured."]
pub fn validate_and_prepare_vector(
    raw: &[f32],
    pin: &EmbeddingPin,
) -> Result<Vec<f32>, SearchError> {
    if pin.dims == 0 {
        return Err(SearchError::ZeroDimension);
    }
    let actual = u32::try_from(raw.len()).unwrap_or(u32::MAX);
    if actual != pin.dims {
        return Err(SearchError::DimensionMismatch {
            expected: pin.dims,
            actual,
        });
    }
    if raw.iter().any(|value| !value.is_finite()) {
        return Err(SearchError::NonFiniteVector);
    }
    match pin.metric {
        VectorMetric::Cosine => Ok(normalize_f32(raw)),
        VectorMetric::DotProduct => Ok(raw.to_vec()),
    }
}

#[doc = " Computes exact `f64` dot product between two equal-length `f32` slices."]
#[must_use]
pub fn dot_product_f64(lhs: &[f32], rhs: &[f32]) -> f64 {
    lhs.iter()
        .zip(rhs.iter())
        .fold(0.0_f64, |acc, (a, b)| acc + f64::from(*a) * f64::from(*b))
}

#[doc = " Converts a `u64` to `f64` without `as` casts."]
#[must_use]
pub fn u64_to_f64(value: u64) -> f64 {
    let high = u32::try_from(value.checked_shr(32).unwrap_or(0)).unwrap_or(0);
    let low = u32::try_from(value & u64::from(u32::MAX)).unwrap_or(0);
    f64::from(high) * 4_294_967_296.0 + f64::from(low)
}

#[doc = " Computes Lucene-style BM25 IDF solely from authorized live corpus counts."]
#[must_use]
pub fn bm25_idf(n_auth: u64, df_auth: u64) -> f64 {
    if n_auth == 0 || df_auth == 0 {
        return 0.0;
    }
    let n_f = u64_to_f64(n_auth);
    let df_f = u64_to_f64(df_auth.min(n_auth));
    (((n_f - df_f + 0.5) / (df_f + 0.5)) + 1.0).ln()
}

#[doc = " Computes a single term's BM25 score contribution."]
#[must_use]
pub fn bm25_term_score(idf: f64, tf: u32, doc_len: u32, avgdl: f64) -> f64 {
    if tf == 0 || idf <= 0.0 {
        return 0.0;
    }
    let tf_f = f64::from(tf);
    let dl_f = f64::from(doc_len);
    let safe_avgdl = if avgdl > 0.0 { avgdl } else { 1.0 };
    let denom = tf_f + BM25_K1 * (1.0 - BM25_B + BM25_B * (dl_f / safe_avgdl));
    if denom > 0.0 {
        idf * ((tf_f * (BM25_K1 + 1.0)) / denom)
    } else {
        0.0
    }
}

#[doc = " Sound BM25 upper bound for any document in a posting block with `max_tf` and `min_doc_len`."]
#[must_use]
pub fn bm25_block_upper_bound(idf: f64, max_tf: u32, min_doc_len: u32, avgdl: f64) -> f64 {
    bm25_term_score(idf, max_tf, min_doc_len, avgdl)
}

#[doc = " Deterministic total ordering for [`SearchHit`] (`score desc, object_type asc, object_id asc`)."]
#[must_use]
pub fn cmp_hits(lhs: &SearchHit, rhs: &SearchHit) -> Ordering {
    rhs.score
        .total_cmp(&lhs.score)
        .then_with(|| lhs.object_type.cmp(&rhs.object_type))
        .then_with(|| lhs.object_id.cmp(&rhs.object_id))
        .then_with(|| rhs.version.cmp(&lhs.version))
}

#[doc = " Live authorized, filter-eligible document resolved across active segments."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedDoc {
    #[doc = " Active segment index containing this live version."]
    pub segment_idx: usize,
    #[doc = " Segment-local dense document identifier."]
    pub doc_id: u32,
    #[doc = " Ontology object type name."]
    pub object_type: String,
    #[doc = " Object identifier within `object_type`."]
    pub object_id: String,
    #[doc = " Live document version."]
    pub version: u64,
    #[doc = " Commit sequence of the live version."]
    pub commit_seq: u64,
    #[doc = " Token length of this live document."]
    pub doc_len: u32,
}

#[doc = " Resolved live authorized filtered corpus across active segments."]
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AuthorizedCorpus {
    #[doc = " Eligible live authorized docs keyed by `(segment_idx, doc_id)`."]
    pub by_location: BTreeMap<(usize, u32), AuthorizedDoc>,
    #[doc = " Exact authorized live filtered document count (`N_auth`)."]
    pub n_auth: u64,
    #[doc = " Exact mean document token length over authorized live filtered docs (`avgdl_auth`)."]
    pub avgdl_auth: f64,
}

impl AuthorizedCorpus {
    #[doc = " Resolves live authorized documents across active segments, dropping hidden,"]
    #[doc = " tombstoned, and superseded versions before strictly narrowing by `filters`."]
    #[must_use]
    pub fn resolve(
        segment_metas: &[&DocMetaBlock],
        segment_filters: &[BTreeMap<String, &FilterColBlock>],
        tombstones: &BTreeMap<(String, String), u64>,
        visibility: &VisibilitySet,
        filters: &[FilterPredicate],
    ) -> Self {
        if visibility.is_empty() {
            return Self::default();
        }
        let latest = resolve_latest_authorized(segment_metas, tombstones, visibility);
        let mut by_location = BTreeMap::new();
        let mut total_tokens: u64 = 0;

        for doc in latest.into_values() {
            if matches_all_filters(&doc, segment_filters, filters) {
                total_tokens = total_tokens.saturating_add(u64::from(doc.doc_len));
                by_location.insert((doc.segment_idx, doc.doc_id), doc);
            }
        }
        let n_auth = u64::try_from(by_location.len()).unwrap_or(u64::MAX);
        let avgdl_auth = if n_auth == 0 || total_tokens == 0 {
            1.0
        } else {
            (u64_to_f64(total_tokens) / u64_to_f64(n_auth)).max(1.0)
        };
        Self {
            by_location,
            n_auth,
            avgdl_auth,
        }
    }

    #[doc = " Returns `true` when zero live authorized filtered documents exist."]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_location.is_empty()
    }
}

#[doc = " Reference to one [`super::segment::BlockKind::Posting`] block in an active segment."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PostingBlockRef {
    #[doc = " Active segment index."]
    pub segment_idx: usize,
    #[doc = " Index into that segment's `SegmentToc::block_table`."]
    pub block_idx: usize,
}

#[doc = " Result of authorized-corpus BM25 evaluation."]
#[derive(Debug, Clone, PartialEq)]
pub struct Bm25Outcome {
    #[doc = " Ranked top-k hits."]
    pub hits: Vec<SearchHit>,
    #[doc = " Exact number of live authorized filtered docs matching at least one query term."]
    pub total_hits: u64,
    #[doc = " Number of posting blocks fetched or scanned."]
    pub blocks_fetched: u64,
    #[doc = " Number of candidate posting blocks pruned via Block-Max WAND upper bounds."]
    pub blocks_skipped_wand: u64,
}

#[derive(Debug, Clone)]
struct TermPlan {
    idf: f64,
    query_tf: u32,
}

#[derive(Debug, Clone)]
struct CandidateDocPlan {
    doc_id: u32,
    object_type: String,
    object_id: String,
    version: u64,
    doc_len: u32,
    upper_bound: f64,
    #[doc = " Canonical ascending `(term_idx, block_ref)` pairs for terms matching this doc."]
    term_blocks: Vec<(usize, PostingBlockRef)>,
}

type DocTermEntry = (usize, PostingBlockRef, f64);
type DocTermMap = BTreeMap<(usize, u32), Vec<DocTermEntry>>;

#[doc = " Portable, I/O-agnostic Block-Max WAND state machine shared by sync and async engines."]
#[derive(Debug, Clone)]
pub struct Bm25WandPlanner {
    top_k: usize,
    avgdl_auth: f64,
    terms: Vec<TermPlan>,
    candidates: Vec<CandidateDocPlan>,
    all_candidate_blocks: BTreeSet<PostingBlockRef>,
    loaded_blocks: BTreeMap<PostingBlockRef, BTreeMap<u32, u32>>,
    top_hits: Vec<SearchHit>,
    cursor: usize,
    done: bool,
    total_hits: u64,
}

impl Bm25WandPlanner {
    #[doc = " Constructs a Block-Max WAND execution plan over `corpus` using compact posting summaries."]
    #[must_use]
    pub fn new(
        corpus: &AuthorizedCorpus,
        query_terms: &[(String, u32)],
        term_summaries: &[Vec<(usize, &PostingBlockSummary)>],
        top_k: u32,
    ) -> Self {
        let top_k_usize = usize::try_from(top_k).unwrap_or(usize::MAX);
        if corpus.is_empty() || query_terms.is_empty() {
            return Self::empty(top_k_usize, corpus.avgdl_auth);
        }

        let mut terms = Vec::with_capacity(query_terms.len());
        let mut all_candidate_blocks = BTreeSet::new();
        let mut per_doc_terms: DocTermMap = BTreeMap::new();

        for (term_idx, (_term, query_tf)) in query_terms.iter().enumerate() {
            let summaries: &[(usize, &PostingBlockSummary)] =
                term_summaries.get(term_idx).map_or(&[], Vec::as_slice);
            let idf = register_term_summaries(
                corpus,
                term_idx,
                *query_tf,
                summaries,
                &mut all_candidate_blocks,
                &mut per_doc_terms,
            );
            terms.push(TermPlan {
                idf,
                query_tf: *query_tf,
            });
        }

        let candidates = build_sorted_candidates(corpus, per_doc_terms);
        let total_hits = u64::try_from(candidates.len()).unwrap_or(u64::MAX);
        let done = top_k_usize == 0 || candidates.is_empty();

        Self {
            top_k: top_k_usize,
            avgdl_auth: corpus.avgdl_auth,
            terms,
            candidates,
            all_candidate_blocks,
            loaded_blocks: BTreeMap::new(),
            top_hits: Vec::new(),
            cursor: 0,
            done,
            total_hits,
        }
    }

    #[doc = " Advances all ready candidates and returns the next unloaded posting blocks"]
    #[doc = " required by the current frontier candidate, or an empty `Vec` when complete."]
    pub fn next_needed_blocks(&mut self) -> Vec<PostingBlockRef> {
        self.advance_ready();
        if self.done {
            return Vec::new();
        }
        let Some(candidate) = self.candidates.get(self.cursor) else {
            self.done = true;
            return Vec::new();
        };
        let mut needed = Vec::new();
        for (_term_idx, block_ref) in &candidate.term_blocks {
            if !self.loaded_blocks.contains_key(block_ref) && !needed.contains(block_ref) {
                needed.push(*block_ref);
            }
        }
        needed
    }

    #[doc = " Supplies a verified, decoded [`PostingBlock`] previously requested by the planner."]
    pub fn provide_block(&mut self, block_ref: PostingBlockRef, block: &PostingBlock) {
        let mut tf_map = BTreeMap::new();
        for entry in &block.postings {
            tf_map.insert(entry.doc_id, entry.tf);
        }
        self.loaded_blocks.insert(block_ref, tf_map);
    }

    #[doc = " Finalizes WAND evaluation and returns the exact governed top-k hits and pruning stats."]
    #[must_use]
    pub fn finish(mut self) -> Bm25Outcome {
        self.advance_ready();
        self.top_hits.sort_by(cmp_hits);
        self.top_hits.truncate(self.top_k);
        let blocks_fetched = u64::try_from(self.loaded_blocks.len()).unwrap_or(0);
        let skipped = self
            .all_candidate_blocks
            .len()
            .saturating_sub(self.loaded_blocks.len());
        let blocks_skipped_wand = u64::try_from(skipped).unwrap_or(0);
        Bm25Outcome {
            hits: self.top_hits,
            total_hits: self.total_hits,
            blocks_fetched,
            blocks_skipped_wand,
        }
    }

    fn empty(top_k: usize, avgdl_auth: f64) -> Self {
        Self {
            top_k,
            avgdl_auth,
            terms: Vec::new(),
            candidates: Vec::new(),
            all_candidate_blocks: BTreeSet::new(),
            loaded_blocks: BTreeMap::new(),
            top_hits: Vec::new(),
            cursor: 0,
            done: true,
            total_hits: 0,
        }
    }

    fn advance_ready(&mut self) {
        while !self.done {
            let Some(candidate) = self.candidates.get(self.cursor) else {
                self.done = true;
                break;
            };
            if self.can_prune(candidate.upper_bound) {
                self.done = true;
                break;
            }
            let ready = candidate
                .term_blocks
                .iter()
                .all(|(_idx, block_ref)| self.loaded_blocks.contains_key(block_ref));
            if !ready {
                break;
            }
            let score = self.score_candidate(candidate);
            let hit = SearchHit {
                object_type: candidate.object_type.clone(),
                object_id: candidate.object_id.clone(),
                version: candidate.version,
                score,
                snippet: None,
            };
            self.push_hit(hit);
            self.cursor = self.cursor.saturating_add(1);
        }
    }

    fn can_prune(&self, upper_bound: f64) -> bool {
        if self.top_k == 0 {
            return true;
        }
        if self.top_hits.len() < self.top_k {
            return false;
        }
        self.top_hits
            .last()
            .is_some_and(|lowest_top| upper_bound < lowest_top.score)
    }

    fn score_candidate(&self, candidate: &CandidateDocPlan) -> f64 {
        let mut total = 0.0_f64;
        for (term_idx, block_ref) in &candidate.term_blocks {
            let Some(plan) = self.terms.get(*term_idx) else {
                continue;
            };
            let tf = self
                .loaded_blocks
                .get(block_ref)
                .and_then(|map| map.get(&candidate.doc_id).copied())
                .unwrap_or(0);
            total += f64::from(plan.query_tf)
                * bm25_term_score(plan.idf, tf, candidate.doc_len, self.avgdl_auth);
        }
        total
    }

    fn push_hit(&mut self, hit: SearchHit) {
        self.top_hits.push(hit);
        self.top_hits.sort_by(cmp_hits);
        if self.top_hits.len() > self.top_k {
            self.top_hits.truncate(self.top_k);
        }
    }
}

#[doc = " Reference oracle computing exact BM25 by scanning every candidate posting block."]
pub fn score_bm25_exhaustive<F>(
    corpus: &AuthorizedCorpus,
    query_terms: &[(String, u32)],
    term_summaries: &[Vec<(usize, &PostingBlockSummary)>],
    top_k: u32,
    mut load_block: F,
) -> Result<Bm25Outcome, SearchError>
where
    F: FnMut(PostingBlockRef) -> Result<PostingBlock, SearchError>,
{
    let top_k_usize = usize::try_from(top_k).unwrap_or(usize::MAX);
    if corpus.is_empty() || query_terms.is_empty() {
        return Ok(Bm25Outcome {
            hits: Vec::new(),
            total_hits: 0,
            blocks_fetched: 0,
            blocks_skipped_wand: 0,
        });
    }

    let mut all_blocks = BTreeSet::new();
    let mut per_doc_terms: DocTermMap = BTreeMap::new();
    let mut terms = Vec::with_capacity(query_terms.len());

    for (term_idx, (_term, query_tf)) in query_terms.iter().enumerate() {
        let summaries: &[(usize, &PostingBlockSummary)] =
            term_summaries.get(term_idx).map_or(&[], Vec::as_slice);
        let idf = register_term_summaries(
            corpus,
            term_idx,
            *query_tf,
            summaries,
            &mut all_blocks,
            &mut per_doc_terms,
        );
        terms.push(TermPlan {
            idf,
            query_tf: *query_tf,
        });
    }

    let mut loaded: BTreeMap<PostingBlockRef, BTreeMap<u32, u32>> = BTreeMap::new();
    for block_ref in &all_blocks {
        let block = load_block(*block_ref)?;
        let mut tf_map = BTreeMap::new();
        for entry in &block.postings {
            tf_map.insert(entry.doc_id, entry.tf);
        }
        loaded.insert(*block_ref, tf_map);
    }

    let total_hits = u64::try_from(per_doc_terms.len()).unwrap_or(u64::MAX);
    let mut hits = Vec::with_capacity(per_doc_terms.len());
    for (loc, term_entries) in per_doc_terms {
        let Some(doc) = corpus.by_location.get(&loc) else {
            continue;
        };
        let score = score_doc_terms(doc, &terms, &term_entries, &loaded, corpus.avgdl_auth);
        hits.push(SearchHit {
            object_type: doc.object_type.clone(),
            object_id: doc.object_id.clone(),
            version: doc.version,
            score,
            snippet: None,
        });
    }
    hits.sort_by(cmp_hits);
    hits.truncate(top_k_usize);
    Ok(Bm25Outcome {
        hits,
        total_hits,
        blocks_fetched: u64::try_from(loaded.len()).unwrap_or(0),
        blocks_skipped_wand: 0,
    })
}

#[doc = " Evaluates authorized-corpus BM25 using Block-Max WAND upper-bound pruning."]
pub fn score_bm25_block_max_wand<F>(
    corpus: &AuthorizedCorpus,
    query_terms: &[(String, u32)],
    term_summaries: &[Vec<(usize, &PostingBlockSummary)>],
    top_k: u32,
    mut load_block: F,
) -> Result<Bm25Outcome, SearchError>
where
    F: FnMut(PostingBlockRef) -> Result<PostingBlock, SearchError>,
{
    let mut planner = Bm25WandPlanner::new(corpus, query_terms, term_summaries, top_k);
    loop {
        let needed = planner.next_needed_blocks();
        if needed.is_empty() {
            break;
        }
        for block_ref in needed {
            let block = load_block(block_ref)?;
            planner.provide_block(block_ref, &block);
        }
    }
    Ok(planner.finish())
}

#[doc = " Exact authorized-corpus filtered vector similarity outcome."]
#[derive(Debug, Clone, PartialEq)]
pub struct VectorOutcome {
    #[doc = " Ranked top-k hits."]
    pub hits: Vec<SearchHit>,
    #[doc = " Exact number of live authorized filtered docs having an embedding."]
    pub total_hits: u64,
}

#[doc = " Evaluates exact cosine or dot-product similarity solely over authorized live documents."]
pub fn score_vectors_exact(
    corpus: &AuthorizedCorpus,
    pin: &EmbeddingPin,
    query_vector: &[f32],
    vector_blocks: &[(usize, &VectorBlock)],
    top_k: u32,
) -> Result<VectorOutcome, SearchError> {
    let prepared_query = validate_and_prepare_vector(query_vector, pin)?;
    if corpus.is_empty() {
        return Ok(VectorOutcome {
            hits: Vec::new(),
            total_hits: 0,
        });
    }
    let top_k_usize = usize::try_from(top_k).unwrap_or(usize::MAX);
    let mut hits = Vec::new();
    let mut matched: u64 = 0;

    for (segment_idx, block) in vector_blocks {
        if block.dims != pin.dims || block.metric != pin.metric {
            return Err(SearchError::PinMismatch(
                "vector block pin does not match manifest embedding pin".to_owned(),
            ));
        }
        for entry in &block.entries {
            let Some(doc) = corpus.by_location.get(&(*segment_idx, entry.doc_id)) else {
                continue;
            };
            let decoded: Vec<f32> = entry
                .vector_bits
                .iter()
                .copied()
                .map(f32::from_bits)
                .collect();
            if decoded.len() != prepared_query.len() {
                return Err(SearchError::DimensionMismatch {
                    expected: pin.dims,
                    actual: u32::try_from(decoded.len()).unwrap_or(u32::MAX),
                });
            }
            let score = dot_product_f64(&prepared_query, &decoded);
            matched = matched.saturating_add(1);
            hits.push(SearchHit {
                object_type: doc.object_type.clone(),
                object_id: doc.object_id.clone(),
                version: doc.version,
                score,
                snippet: None,
            });
        }
    }
    hits.sort_by(cmp_hits);
    hits.truncate(top_k_usize);
    Ok(VectorOutcome {
        hits,
        total_hits: matched,
    })
}

#[doc = " Exact authorized-corpus trigram substring match outcome."]
#[derive(Debug, Clone, PartialEq)]
pub struct TrigramOutcome {
    #[doc = " Ranked top-k hits."]
    pub hits: Vec<SearchHit>,
    #[doc = " Exact number of live authorized filtered docs matching the substring in permitted fields."]
    pub total_hits: u64,
}

#[doc = " Intersects sorted `doc_id` slices deterministically."]
#[must_use]
pub fn intersect_sorted_doc_ids(lhs: &[u32], rhs: &[u32]) -> Vec<u32> {
    let mut out = Vec::new();
    let mut i: usize = 0;
    let mut j: usize = 0;
    while let (Some(&left), Some(&right)) = (lhs.get(i), rhs.get(j)) {
        match left.cmp(&right) {
            Ordering::Less => i = i.saturating_add(1),
            Ordering::Greater => j = j.saturating_add(1),
            Ordering::Equal => {
                out.push(left);
                i = i.saturating_add(1);
                j = j.saturating_add(1);
            }
        }
    }
    out
}

#[doc = " Generates authorized candidate `(segment_idx, doc_id)` locations for `substring`"]
#[doc = " from per-segment trigram posting lists."]
#[must_use]
pub fn trigram_candidates(
    corpus: &AuthorizedCorpus,
    substring: &str,
    segment_trigrams: &[BTreeMap<String, Vec<u32>>],
) -> Vec<(usize, u32)> {
    let needle = substring.to_lowercase();
    if needle.is_empty() || corpus.is_empty() {
        return Vec::new();
    }
    let trigrams = extract_trigrams(&needle);
    let mut by_segment: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
    for &(seg_idx, doc_id) in corpus.by_location.keys() {
        by_segment.entry(seg_idx).or_default().push(doc_id);
    }

    let mut out = Vec::new();
    for (seg_idx, auth_ids) in by_segment {
        if trigrams.is_empty() {
            for doc_id in auth_ids {
                out.push((seg_idx, doc_id));
            }
            continue;
        }
        let Some(seg_map) = segment_trigrams.get(seg_idx) else {
            continue;
        };
        let mut lists: Vec<&[u32]> = Vec::with_capacity(trigrams.len());
        let mut missing = false;
        for tri in &trigrams {
            let key = hex::encode(tri);
            if let Some(list) = seg_map.get(&key) {
                lists.push(list.as_slice());
            } else {
                missing = true;
                break;
            }
        }
        if missing {
            continue;
        }
        lists.sort_by_key(|list| list.len());
        let mut current = auth_ids;
        for list in lists {
            current = intersect_sorted_doc_ids(&current, list);
            if current.is_empty() {
                break;
            }
        }
        for doc_id in current {
            out.push((seg_idx, doc_id));
        }
    }
    out
}

#[doc = " Verifies exact case-insensitive substring matches solely over permitted fields of authorized candidates."]
#[must_use]
pub fn verify_trigram_matches(
    corpus: &AuthorizedCorpus,
    substring: &str,
    candidates: &[(usize, u32)],
    stored_docs: &BTreeMap<(usize, u32), StoredDocFields>,
    visibility: &VisibilitySet,
    top_k: u32,
) -> TrigramOutcome {
    let needle = substring.to_lowercase();
    if needle.is_empty() || candidates.is_empty() {
        return TrigramOutcome {
            hits: Vec::new(),
            total_hits: 0,
        };
    }
    let top_k_usize = usize::try_from(top_k).unwrap_or(usize::MAX);
    let mut hits = Vec::new();
    let mut total_hits: u64 = 0;

    for loc in candidates {
        let Some(doc) = corpus.by_location.get(loc) else {
            continue;
        };
        let Some(stored) = stored_docs.get(loc) else {
            continue;
        };
        let match_count = count_permitted_substring_matches(
            stored,
            &doc.object_type,
            &doc.object_id,
            visibility,
            &needle,
        );
        if match_count > 0 {
            total_hits = total_hits.saturating_add(1);
            hits.push(SearchHit {
                object_type: doc.object_type.clone(),
                object_id: doc.object_id.clone(),
                version: doc.version,
                score: f64::from(match_count),
                snippet: None,
            });
        }
    }
    hits.sort_by(cmp_hits);
    hits.truncate(top_k_usize);
    TrigramOutcome { hits, total_hits }
}

#[doc = " Deterministically fuses ranked lists with Reciprocal Rank Fusion (`1.0 / (60.0 + rank + 1.0)`)."]
#[doc = ""]
#[doc = " Ties are broken deterministically by `(fused_score desc, object_type asc, object_id asc)`."]
#[must_use]
pub fn rrf_fuse(lists: &[&[SearchHit]], top_k: u32) -> Vec<SearchHit> {
    let top_k_usize = usize::try_from(top_k).unwrap_or(usize::MAX);
    if top_k_usize == 0 || lists.is_empty() {
        return Vec::new();
    }
    let mut acc: BTreeMap<(String, String), (u64, f64, Option<String>)> = BTreeMap::new();
    for list in lists {
        for (rank_usize, hit) in list.iter().enumerate() {
            let rank_f = u64_to_f64(u64::try_from(rank_usize).unwrap_or(u64::MAX));
            let contrib = 1.0 / (RRF_K + rank_f + 1.0);
            let key = (hit.object_type.clone(), hit.object_id.clone());
            let entry = acc
                .entry(key)
                .or_insert_with(|| (hit.version, 0.0, hit.snippet.clone()));
            if hit.version > entry.0 {
                entry.0 = hit.version;
            }
            entry.1 += contrib;
            if entry.2.is_none() && hit.snippet.is_some() {
                entry.2.clone_from(&hit.snippet);
            }
        }
    }
    let mut fused: Vec<SearchHit> = acc
        .into_iter()
        .map(
            |((object_type, object_id), (version, score, snippet))| SearchHit {
                object_type,
                object_id,
                version,
                score,
                snippet,
            },
        )
        .collect();
    fused.sort_by(cmp_hits);
    fused.truncate(top_k_usize);
    fused
}

#[doc = " Extracts a deterministic snippet exclusively from fields authorized by `visibility`."]
#[must_use]
pub fn extract_snippet(
    stored: &StoredDocFields,
    object_type: &str,
    object_id: &str,
    visibility: &VisibilitySet,
    query_terms: &[String],
    substring: Option<&str>,
) -> Option<String> {
    let needle_lower = substring.map(str::to_lowercase);
    let mut fallback: Option<(&str, &str)> = None;

    for (field, value) in &stored.text_fields {
        if !visibility.permits_field(object_type, object_id, field) || value.is_empty() {
            continue;
        }
        if fallback.is_none() {
            fallback = Some((field.as_str(), value.as_str()));
        }
        let lower = value.to_lowercase();
        let matched_sub = needle_lower
            .as_deref()
            .is_some_and(|needle| !needle.is_empty() && lower.contains(needle));
        let matched_term = query_terms.iter().any(|term| lower.contains(term.as_str()));
        if matched_sub || matched_term {
            let excerpt = truncate_chars(value, MAX_SNIPPET_CHARS);
            return Some(format!("{field}: {excerpt}"));
        }
    }

    fallback.map(|(field, value)| {
        let excerpt = truncate_chars(value, MAX_SNIPPET_CHARS);
        format!("{field}: {excerpt}")
    })
}

fn normalize_f32(raw: &[f32]) -> Vec<f32> {
    let norm_sq: f64 = raw
        .iter()
        .fold(0.0_f64, |acc, v| acc + f64::from(*v) * f64::from(*v));
    let norm = norm_sq.sqrt();
    if norm <= 0.0 || !norm.is_finite() {
        return vec![0.0_f32; raw.len()];
    }
    raw.iter()
        .map(|val| {
            let scaled = f64::from(*val) / norm;
            f64_to_f32_nearest(scaled)
        })
        .collect()
}

fn f64_to_f32_nearest(value: f64) -> f32 {
    let clamped = value.clamp(f64::from(f32::MIN), f64::from(f32::MAX));
    let text = format!("{clamped:.9e}");
    text.parse::<f32>().unwrap_or(0.0)
}

fn resolve_latest_authorized(
    segment_metas: &[&DocMetaBlock],
    tombstones: &BTreeMap<(String, String), u64>,
    visibility: &VisibilitySet,
) -> BTreeMap<(String, String), AuthorizedDoc> {
    let mut latest: BTreeMap<(String, String), AuthorizedDoc> = BTreeMap::new();
    for (segment_idx, meta) in segment_metas.iter().enumerate() {
        for entry in &meta.docs {
            let key = (entry.object_type.clone(), entry.object_id.clone());
            if !visibility.permits_key(&key) {
                continue;
            }
            if tombstones
                .get(&key)
                .is_some_and(|tomb_ver| entry.version <= *tomb_ver)
            {
                continue;
            }
            let candidate = AuthorizedDoc {
                segment_idx,
                doc_id: entry.doc_id,
                object_type: entry.object_type.clone(),
                object_id: entry.object_id.clone(),
                version: entry.version,
                commit_seq: entry.commit_seq,
                doc_len: entry.doc_len,
            };
            let replace = latest
                .get(&key)
                .is_none_or(|existing| is_newer_doc(&candidate, existing));
            if replace {
                latest.insert(key, candidate);
            }
        }
    }
    latest
}

fn is_newer_doc(candidate: &AuthorizedDoc, existing: &AuthorizedDoc) -> bool {
    (
        candidate.version,
        candidate.commit_seq,
        candidate.segment_idx,
        candidate.doc_id,
    ) > (
        existing.version,
        existing.commit_seq,
        existing.segment_idx,
        existing.doc_id,
    )
}

fn matches_all_filters(
    doc: &AuthorizedDoc,
    segment_filters: &[BTreeMap<String, &FilterColBlock>],
    filters: &[FilterPredicate],
) -> bool {
    if filters.is_empty() {
        return true;
    }
    let Some(cols) = segment_filters.get(doc.segment_idx) else {
        return false;
    };
    for predicate in filters {
        let Some(col) = cols.get(predicate.field()) else {
            return false;
        };
        let matched = match predicate {
            FilterPredicate::Eq { value, .. } => col
                .values
                .get(value)
                .is_some_and(|ids| ids.binary_search(&doc.doc_id).is_ok()),
            FilterPredicate::In { values, .. } => values.iter().any(|val| {
                col.values
                    .get(val)
                    .is_some_and(|ids| ids.binary_search(&doc.doc_id).is_ok())
            }),
        };
        if !matched {
            return false;
        }
    }
    true
}

fn register_term_summaries(
    corpus: &AuthorizedCorpus,
    term_idx: usize,
    query_tf: u32,
    summaries: &[(usize, &PostingBlockSummary)],
    all_candidate_blocks: &mut BTreeSet<PostingBlockRef>,
    per_doc_terms: &mut DocTermMap,
) -> f64 {
    let mut auth_docs: BTreeSet<(usize, u32)> = BTreeSet::new();
    for (segment_idx, summary) in summaries {
        for &doc_id in &summary.doc_ids {
            if corpus.by_location.contains_key(&(*segment_idx, doc_id)) {
                auth_docs.insert((*segment_idx, doc_id));
            }
        }
    }
    let df_auth = u64::try_from(auth_docs.len()).unwrap_or(0);
    if df_auth == 0 {
        return 0.0;
    }
    let idf = bm25_idf(corpus.n_auth, df_auth);

    for (segment_idx, summary) in summaries {
        let Ok(block_idx) = usize::try_from(summary.block_index) else {
            continue;
        };
        let block_ref = PostingBlockRef {
            segment_idx: *segment_idx,
            block_idx,
        };
        let block_ub = f64::from(query_tf)
            * bm25_block_upper_bound(idf, summary.max_tf, summary.min_doc_len, corpus.avgdl_auth);
        let mut block_has_auth = false;
        for &doc_id in &summary.doc_ids {
            let loc = (*segment_idx, doc_id);
            if corpus.by_location.contains_key(&loc) {
                block_has_auth = true;
                per_doc_terms
                    .entry(loc)
                    .or_default()
                    .push((term_idx, block_ref, block_ub));
            }
        }
        if block_has_auth {
            all_candidate_blocks.insert(block_ref);
        }
    }
    idf
}

fn build_sorted_candidates(
    corpus: &AuthorizedCorpus,
    per_doc_terms: DocTermMap,
) -> Vec<CandidateDocPlan> {
    let mut candidates = Vec::with_capacity(per_doc_terms.len());
    for (loc, entries) in per_doc_terms {
        let Some(doc) = corpus.by_location.get(&loc) else {
            continue;
        };
        let mut upper_bound = 0.0_f64;
        let mut term_blocks = Vec::with_capacity(entries.len());
        for (term_idx, block_ref, block_ub) in entries {
            upper_bound += block_ub;
            term_blocks.push((term_idx, block_ref));
        }
        candidates.push(CandidateDocPlan {
            doc_id: doc.doc_id,
            object_type: doc.object_type.clone(),
            object_id: doc.object_id.clone(),
            version: doc.version,
            doc_len: doc.doc_len,
            upper_bound,
            term_blocks,
        });
    }
    candidates.sort_by(|lhs, rhs| {
        rhs.upper_bound
            .total_cmp(&lhs.upper_bound)
            .then_with(|| lhs.object_type.cmp(&rhs.object_type))
            .then_with(|| lhs.object_id.cmp(&rhs.object_id))
            .then_with(|| rhs.version.cmp(&lhs.version))
    });
    candidates
}

fn score_doc_terms(
    doc: &AuthorizedDoc,
    terms: &[TermPlan],
    term_entries: &[DocTermEntry],
    loaded: &BTreeMap<PostingBlockRef, BTreeMap<u32, u32>>,
    avgdl_auth: f64,
) -> f64 {
    let mut total = 0.0_f64;
    for (term_idx, block_ref, _ub) in term_entries {
        let Some(plan) = terms.get(*term_idx) else {
            continue;
        };
        let tf = loaded
            .get(block_ref)
            .and_then(|map| map.get(&doc.doc_id).copied())
            .unwrap_or(0);
        total += f64::from(plan.query_tf) * bm25_term_score(plan.idf, tf, doc.doc_len, avgdl_auth);
    }
    total
}

fn count_permitted_substring_matches(
    stored: &StoredDocFields,
    object_type: &str,
    object_id: &str,
    visibility: &VisibilitySet,
    needle_lower: &str,
) -> u32 {
    let mut total: u32 = 0;
    for (field, value) in &stored.text_fields {
        if !visibility.permits_field(object_type, object_id, field) {
            continue;
        }
        let lower = value.to_lowercase();
        let count = u32::try_from(lower.matches(needle_lower).count()).unwrap_or(u32::MAX);
        total = total.saturating_add(count);
    }
    total
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in text.chars().enumerate() {
        if idx >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}
