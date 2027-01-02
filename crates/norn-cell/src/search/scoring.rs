use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::canonical::nfc_cow;

use super::revision_core::{LiveDocRef, selects_live_revision};
use super::segment::{DocMetaBlock, FilterColBlock, StoredDocFields, VectorBlock};
use super::types::{
    EmbeddingPin, FilterPredicate, SearchError, SearchHit, SearchMode, SearchQuery, VectorMetric,
    VisibilitySet,
};
use super::visibility_core::{Access, DocumentBinding, include_bound_document, scan_complete};

pub const BM25_K1: f64 = 1.2;

pub const BM25_B: f64 = 0.75;

pub const RRF_K: f64 = 60.0;

const MAX_SNIPPET_CHARS: usize = 160;

pub(super) const ROUNDING: f64 = 1.0 + 1.0 / 549_755_813_888.0;

#[derive(Debug)]
pub(super) struct Bm25WandPlanner {
    pub(super) top_k: usize,
    pub(super) prune: bool,
    pub(super) lowest: Option<f64>,
}

impl Bm25WandPlanner {
    pub(super) fn can_prune(&self, kept: usize, upper_bound: f64) -> bool {
        self.prune
            && scan_complete(
                self.top_k,
                kept,
                (upper_bound * ROUNDING).to_bits(),
                self.lowest.map(f64::to_bits),
            )
    }
}

#[must_use]
pub fn tokenize(text: &str) -> Vec<String> {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn folded(text: &str) -> String {
    nfc_cow(text).to_lowercase()
}

#[must_use]
pub fn canonical_query_terms(query: &str) -> Vec<(String, u32)> {
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for term in tokenize(&nfc_cow(query)) {
        let entry = counts.entry(term).or_insert(0);
        *entry = entry.saturating_add(1);
    }
    counts.into_iter().collect()
}

#[must_use]
pub fn extract_trigrams(text: &str) -> BTreeSet<[u8; 3]> {
    let lower = folded(text);
    let bytes = lower.as_bytes();
    let mut out = BTreeSet::new();
    for window in bytes.windows(3) {
        if let [first, second, third] = *window {
            out.insert([first, second, third]);
        }
    }
    out
}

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

#[must_use]
pub fn dot_product_f64(lhs: &[f32], rhs: &[f32]) -> f64 {
    lhs.iter()
        .zip(rhs.iter())
        .fold(0.0_f64, |acc, (a, b)| acc + f64::from(*a) * f64::from(*b))
}

#[must_use]
pub fn u64_to_f64(value: u64) -> f64 {
    let high = u32::try_from(value.checked_shr(32).unwrap_or(0)).unwrap_or(0);
    let low = u32::try_from(value & u64::from(u32::MAX)).unwrap_or(0);
    f64::from(high) * 4_294_967_296.0 + f64::from(low)
}

#[must_use]
pub fn bm25_idf(n_auth: u64, df_auth: u64) -> f64 {
    if n_auth == 0 || df_auth == 0 {
        return 0.0;
    }
    let n_f = u64_to_f64(n_auth);
    let df_f = u64_to_f64(df_auth.min(n_auth));
    (((n_f - df_f + 0.5) / (df_f + 0.5)) + 1.0).ln()
}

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

#[must_use]
pub fn bm25_block_upper_bound(idf: f64, max_tf: u32, min_doc_len: u32, avgdl: f64) -> f64 {
    bm25_term_score(idf, max_tf, min_doc_len, avgdl)
}

#[must_use]
pub fn cmp_hits(lhs: &SearchHit, rhs: &SearchHit) -> Ordering {
    rhs.score
        .total_cmp(&lhs.score)
        .then_with(|| lhs.object_type.cmp(&rhs.object_type))
        .then_with(|| lhs.object_id.cmp(&rhs.object_id))
        .then_with(|| rhs.version.cmp(&lhs.version))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedDoc {
    pub segment_idx: usize,
    pub doc_id: u32,
    pub object_type: String,
    pub object_id: String,
    pub version: u64,
    pub commit_seq: u64,
    pub doc_len: u32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AuthorizedCorpus {
    pub by_location: BTreeMap<(usize, u32), AuthorizedDoc>,
    pub n_auth: u64,
    pub avgdl_auth: f64,
}

impl AuthorizedCorpus {
    #[must_use]
    pub fn resolve(
        segment_metas: &[&DocMetaBlock],
        segment_filters: &[BTreeMap<String, &FilterColBlock>],
        tombstones: &BTreeMap<(String, String), u64>,
        visibility: &VisibilitySet,
        query: &SearchQuery,
    ) -> Self {
        if visibility.is_empty() {
            return Self::default();
        }
        let latest = resolve_latest_authorized(segment_metas, tombstones, visibility, query);
        let mut by_location = BTreeMap::new();
        let mut total_tokens: u64 = 0;

        for doc in latest.into_values() {
            if matches_all_filters(&doc, segment_filters, &query.filters) {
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

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_location.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VectorOutcome {
    pub hits: Vec<SearchHit>,
    pub total_hits: u64,
}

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

#[derive(Debug, Clone, PartialEq)]
pub struct TrigramOutcome {
    pub hits: Vec<SearchHit>,
    pub total_hits: u64,
}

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

#[must_use]
pub fn trigram_candidates(
    corpus: &AuthorizedCorpus,
    substring: &str,
    segment_trigrams: &[BTreeMap<String, Vec<u32>>],
) -> Vec<(usize, u32)> {
    if substring.is_empty() || corpus.is_empty() {
        return Vec::new();
    }
    let trigrams = extract_trigrams(substring);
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

#[must_use]
pub fn verify_trigram_matches(
    corpus: &AuthorizedCorpus,
    substring: &str,
    candidates: &[(usize, u32)],
    stored_docs: &BTreeMap<(usize, u32), StoredDocFields>,
    visibility: &VisibilitySet,
    top_k: u32,
) -> TrigramOutcome {
    let needle = folded(substring);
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

#[must_use]
pub fn extract_snippet(
    stored: &StoredDocFields,
    object_type: &str,
    object_id: &str,
    visibility: &VisibilitySet,
    query_terms: &[String],
    substring: Option<&str>,
) -> Option<String> {
    let needle_lower = substring.map(folded);
    let mut fallback: Option<(&str, &str)> = None;

    for (field, value) in &stored.text_fields {
        if !visibility.permits_field(object_type, object_id, field) || value.is_empty() {
            continue;
        }
        if fallback.is_none() {
            fallback = Some((field.as_str(), value.as_str()));
        }
        let lower = folded(value);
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
    query: &SearchQuery,
) -> BTreeMap<(String, String), AuthorizedDoc> {
    let mut live: BTreeMap<(String, String), AuthorizedDoc> = BTreeMap::new();
    for (segment_idx, meta) in segment_metas.iter().enumerate() {
        for entry in &meta.docs {
            let key = (entry.object_type.clone(), entry.object_id.clone());
            if !visibility.permits_key(&key) {
                continue;
            }
            let reference = LiveDocRef {
                segment_idx,
                doc_id: entry.doc_id,
                version: entry.version,
                commit_seq: entry.commit_seq,
            };
            let prior = live.get(&key).map(|old| LiveDocRef {
                segment_idx: old.segment_idx,
                doc_id: old.doc_id,
                version: old.version,
                commit_seq: old.commit_seq,
            });
            if !selects_live_revision(reference, prior, tombstones.get(&key).copied()) {
                continue;
            }
            let candidate = AuthorizedDoc {
                segment_idx,
                doc_id: entry.doc_id,
                object_type: entry.object_type.clone(),
                object_id: entry.object_id.clone(),
                version: entry.version,
                commit_seq: entry.commit_seq,
                doc_len: if visibility.allowed_fields.contains_key(&key) {
                    0
                } else {
                    entry.doc_len
                },
            };
            live.insert(key, candidate);
        }
    }
    let mut latest: BTreeMap<(String, String), AuthorizedDoc> = BTreeMap::new();
    for (key, candidate) in live {
        let fields = visibility.allowed_fields.get(&key);
        let access = match (visibility.permits_key(&key), fields) {
            (false, _) => Access::Denied,
            (true, Some(_)) => Access::Limited,
            (true, None) => Access::Full,
        };
        let predicate_visible = fields.is_none_or(|allowed| {
            query
                .filters
                .iter()
                .all(|filter| allowed.contains(filter.field()))
        });
        let actual = DocumentBinding {
            segment_idx: candidate.segment_idx,
            doc_id: candidate.doc_id,
            version: candidate.version,
        };
        if !include_bound_document(
            access,
            predicate_visible,
            query.mode == SearchMode::Trigram,
            visibility.bound_document(&key),
            actual,
        ) {
            continue;
        }
        latest.insert(key, candidate);
    }
    latest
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
        let lower = folded(value);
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
