//! Trigram-indexed exact regex grep (inspired by `kosha-grep`) with strict
//! [`AllowedSet`] pre-filtering.

use std::collections::{BTreeMap, BTreeSet};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::{AllowedSet, DocId, SearchError};

/// A regex match within a permitted document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrepMatch {
    /// Document containing the match.
    pub doc_id: DocId,
    /// Stable document key.
    pub key: String,
    /// Matched substring slice from the document text.
    pub matched: String,
}

/// Pure-Rust trigram inverted index accelerating exact regex search.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrigramIndex {
    postings: BTreeMap<[u8; 3], Vec<DocId>>,
    texts: Vec<String>,
}

impl TrigramIndex {
    /// Creates an empty trigram index.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Indexes document `doc_id` with raw text `text`.
    pub fn add_document(&mut self, doc_id: DocId, text: &str) {
        if let Ok(idx) = usize::try_from(doc_id) {
            if idx >= self.texts.len() {
                self.texts.resize(idx.saturating_add(1), String::new());
            }
            if let Some(slot) = self.texts.get_mut(idx) {
                text.clone_into(slot);
            }
        }

        let unique = extract_trigrams(text);
        for trigram in unique {
            let list = self.postings.entry(trigram).or_default();
            if list.last().copied() != Some(doc_id) {
                list.push(doc_id);
            }
        }
    }

    /// Runs exact regex `pattern` over documents permitted by `allowed`.
    ///
    /// When `literal_hint` contains at least 3 ASCII/UTF-8 bytes, trigram
    /// postings prune the candidate set before regex verification; otherwise
    /// all permitted documents are verified directly.
    ///
    /// # Errors
    /// Returns [`SearchError::InvalidRegex`] if `pattern` fails to compile.
    pub fn grep(
        &self,
        pattern: &str,
        literal_hint: Option<&str>,
        limit: usize,
        allowed: &AllowedSet,
        doc_keys: &[String],
    ) -> Result<Vec<GrepMatch>, SearchError> {
        if limit == 0 || allowed.is_empty() || self.texts.is_empty() {
            return Ok(Vec::new());
        }

        let regex =
            Regex::new(pattern).map_err(|err| SearchError::InvalidRegex(err.to_string()))?;
        let hint = literal_hint.unwrap_or_else(|| longest_literal_run(pattern));
        let candidates = self.candidate_doc_ids(hint, allowed);

        let mut matches: Vec<GrepMatch> = Vec::new();
        for doc_id in candidates {
            if matches.len() >= limit {
                break;
            }
            let Some(idx) = usize::try_from(doc_id).ok() else {
                continue;
            };
            let Some(text) = self.texts.get(idx) else {
                continue;
            };
            let Some(key) = doc_keys.get(idx) else {
                continue;
            };
            if let Some(found) = regex.find(text) {
                matches.push(GrepMatch {
                    doc_id,
                    key: key.clone(),
                    matched: found.as_str().to_owned(),
                });
            }
        }
        Ok(matches)
    }

    /// Number of distinct trigrams indexed.
    #[must_use]
    pub fn trigram_count(&self) -> usize {
        self.postings.len()
    }

    fn candidate_doc_ids(&self, hint: &str, allowed: &AllowedSet) -> Vec<DocId> {
        let trigrams = extract_trigrams(hint);
        if trigrams.is_empty() {
            let mut all = Vec::new();
            for idx in 0..self.texts.len() {
                if let Ok(doc_id) = DocId::try_from(idx)
                    && allowed.permits(doc_id)
                {
                    all.push(doc_id);
                }
            }
            return all;
        }

        let mut lists: Vec<&[DocId]> = Vec::with_capacity(trigrams.len());
        for trigram in &trigrams {
            let Some(list) = self.postings.get(trigram) else {
                return Vec::new();
            };
            lists.push(list.as_slice());
        }
        lists.sort_by_key(|list| list.len());

        let Some((&first, rest)) = lists.split_first() else {
            return Vec::new();
        };
        let mut current: Vec<DocId> = first
            .iter()
            .copied()
            .filter(|&doc_id| allowed.permits(doc_id))
            .collect();

        for other in rest {
            current = intersect_sorted(&current, other);
            if current.is_empty() {
                break;
            }
        }
        current
    }
}

fn extract_trigrams(text: &str) -> BTreeSet<[u8; 3]> {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut out = BTreeSet::new();
    for window in bytes.windows(3) {
        if let [a, b, c] = *window {
            out.insert([a, b, c]);
        }
    }
    out
}

/// Extracts the longest contiguous run of regex-safe literal characters.
fn longest_literal_run(pattern: &str) -> &str {
    if pattern.contains('|') || pattern.contains("(?i") {
        return "";
    }
    let mut best = "";
    let mut start: Option<usize> = None;
    let mut escaped = false;
    for (idx, ch) in pattern.char_indices() {
        if escaped {
            escaped = false;
            start = None;
            continue;
        }
        if ch == '\\' {
            if let Some(s) = start
                && let Some(slice) = pattern.get(s..idx)
                && slice.len() > best.len()
            {
                best = slice;
            }
            start = None;
            escaped = true;
            continue;
        }
        let is_meta = matches!(
            ch,
            '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$'
        );
        if is_meta {
            if let Some(s) = start {
                let end = if matches!(ch, '?' | '*') && idx > s {
                    idx.saturating_sub(1)
                } else {
                    idx
                };
                if let Some(slice) = pattern.get(s..end)
                    && slice.len() > best.len()
                {
                    best = slice;
                }
            }
            start = None;
        } else if start.is_none() {
            start = Some(idx);
        }
    }
    if let Some(s) = start
        && let Some(slice) = pattern.get(s..)
        && slice.len() > best.len()
    {
        best = slice;
    }
    best
}

fn intersect_sorted(lhs: &[DocId], rhs: &[DocId]) -> Vec<DocId> {
    let mut out = Vec::new();
    let mut i: usize = 0;
    let mut j: usize = 0;
    while let (Some(&a), Some(&b)) = (lhs.get(i), rhs.get(j)) {
        match a.cmp(&b) {
            std::cmp::Ordering::Less => i = i.saturating_add(1),
            std::cmp::Ordering::Greater => j = j.saturating_add(1),
            std::cmp::Ordering::Equal => {
                out.push(a);
                i = i.saturating_add(1);
                j = j.saturating_add(1);
            }
        }
    }
    out
}
