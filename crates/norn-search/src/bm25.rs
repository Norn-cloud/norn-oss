//! Deterministic BM25 full-text inverted index with strict [`AllowedSet`]
//! pre-filtering.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

use crate::{AllowedSet, DocId, SearchHit};

const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;

/// Posting entry `(doc_id, term_frequency)` inside an inverted index list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Posting {
    /// Document containing the term.
    pub doc_id: DocId,
    /// Number of occurrences of the term in `doc_id`.
    pub tf: u32,
}

/// Pure-Rust BM25 inverted index.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Bm25Index {
    postings: BTreeMap<String, Vec<Posting>>,
    doc_lengths: Vec<u32>,
    total_tokens: u64,
}

impl Bm25Index {
    /// Creates an empty BM25 index.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Indexes document `doc_id` with full text `text`.
    ///
    /// Documents must be added in sequential [`DocId`] order (`0, 1, 2, ...`).
    pub fn add_document(&mut self, doc_id: DocId, text: &str) {
        let mut counts: BTreeMap<String, u32> = BTreeMap::new();
        let mut length: u32 = 0;

        for token in tokenize(text) {
            let entry = counts.entry(token).or_insert(0);
            *entry = entry.saturating_add(1);
            length = length.saturating_add(1);
        }

        for (term, tf) in counts {
            self.postings
                .entry(term)
                .or_default()
                .push(Posting { doc_id, tf });
        }

        if let Ok(idx) = usize::try_from(doc_id) {
            if idx >= self.doc_lengths.len() {
                self.doc_lengths.resize(idx.saturating_add(1), 0);
            }
            if let Some(slot) = self.doc_lengths.get_mut(idx) {
                *slot = length;
            }
        }
        self.total_tokens = self.total_tokens.saturating_add(u64::from(length));
    }

    /// Searches for `query`, returning up to `top_k` hits strictly filtered by
    /// `allowed` before scoring.
    #[must_use]
    pub fn search(
        &self,
        query: &str,
        top_k: usize,
        allowed: &AllowedSet,
        doc_keys: &[String],
    ) -> Vec<SearchHit> {
        if top_k == 0 || allowed.is_empty() || self.doc_lengths.is_empty() {
            return Vec::new();
        }

        let terms = tokenize(query);
        if terms.is_empty() {
            return Vec::new();
        }

        let allowed_n = u32_to_f64(u32::try_from(allowed.len()).unwrap_or(u32::MAX));
        let avg_dl = self.average_allowed_doc_len(allowed);
        let mut scores: BTreeMap<DocId, f64> = BTreeMap::new();

        for term in terms {
            let Some(list) = self.postings.get(&term) else {
                continue;
            };

            let mut df_allowed: u32 = 0;
            for posting in list {
                if allowed.permits(posting.doc_id) {
                    df_allowed = df_allowed.saturating_add(1);
                }
            }
            if df_allowed == 0 {
                continue;
            }

            let df = f64::from(df_allowed);
            let idf = ((allowed_n - df + 0.5) / (df + 0.5) + 1.0).ln();

            for posting in list {
                if !allowed.permits(posting.doc_id) {
                    continue;
                }
                let tf = f64::from(posting.tf);
                let dl = usize::try_from(posting.doc_id)
                    .ok()
                    .and_then(|idx| self.doc_lengths.get(idx).copied())
                    .map_or(avg_dl, f64::from);
                let denom = tf + BM25_K1 * (1.0 - BM25_B + BM25_B * (dl / avg_dl));
                let delta = if denom > 0.0 {
                    idf * ((tf * (BM25_K1 + 1.0)) / denom)
                } else {
                    0.0
                };
                let acc = scores.entry(posting.doc_id).or_insert(0.0);
                *acc += delta;
            }
        }

        let mut hits: Vec<SearchHit> = scores
            .into_iter()
            .filter_map(|(doc_id, score)| {
                let idx = usize::try_from(doc_id).ok()?;
                let key = doc_keys.get(idx)?.clone();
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
        hits
    }

    /// Number of indexed documents.
    #[must_use]
    pub fn doc_count(&self) -> usize {
        self.doc_lengths.len()
    }

    fn average_allowed_doc_len(&self, allowed: &AllowedSet) -> f64 {
        let mut total: u64 = 0;
        let mut count: u32 = 0;
        for (idx, len) in self.doc_lengths.iter().enumerate() {
            if let Ok(doc_id) = DocId::try_from(idx)
                && allowed.permits(doc_id)
            {
                total = total.saturating_add(u64::from(*len));
                count = count.saturating_add(1);
            }
        }
        if count == 0 || total == 0 {
            return 1.0;
        }
        let total_f = u32_to_f64(u32::try_from(total).unwrap_or(u32::MAX));
        (total_f / f64::from(count)).max(1.0)
    }
}

/// Splits text into lowercase Unicode word tokens.
#[must_use]
pub fn tokenize(text: &str) -> Vec<String> {
    text.unicode_words()
        .map(str::to_lowercase)
        .filter(|tok| !tok.is_empty())
        .collect()
}

fn u32_to_f64(value: u32) -> f64 {
    f64::from(value)
}
