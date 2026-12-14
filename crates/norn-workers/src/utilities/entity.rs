use std::collections::{BTreeMap, BTreeSet};

use rapidfuzz::distance::levenshtein;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::parsers::text::normalize_digits_cow;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entity<'a> {
    pub id: &'a str,
    pub name: &'a str,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    pub score_per_mille: usize,
    pub edit_score_per_mille: usize,
    pub token_score_per_mille: usize,
    pub shared_tokens: Vec<String>,
}

/// Build deterministic token and prefix blocks for vendor, SKU, or customer data.
#[derive(Clone, Debug)]
pub struct Index {
    names: BTreeMap<String, Name>,
    blocks: BTreeMap<String, BTreeSet<String>>,
}

impl Index {
    /// Multiple aliases for one ID can be indexed by their stable source IDs.
    pub fn new<'a>(entities: impl IntoIterator<Item = Entity<'a>>) -> crate::Result<Self> {
        let mut names = BTreeMap::new();
        let mut blocks: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        for entity in entities {
            let name = Name::parse(entity.name);
            for key in name.blocks() {
                blocks.entry(key).or_default().insert(entity.id.to_owned());
            }
            if names.insert(entity.id.to_owned(), name).is_some() {
                return Err(crate::invalid("entity index", "duplicate ID"));
            }
        }
        Ok(Self { names, blocks })
    }

    /// Rank blocked candidates using edit similarity and token overlap.
    #[must_use]
    pub fn rank(&self, query: &str, max_results: usize) -> Vec<Candidate> {
        let query = Name::parse(query);
        let ids: BTreeSet<_> = query
            .blocks()
            .into_iter()
            .filter_map(|key| self.blocks.get(&key))
            .flatten()
            .collect();
        let mut candidates: Vec<_> = ids
            .into_iter()
            .filter_map(|id| self.names.get(id).map(|name| score(id, &query, name)))
            .collect();
        candidates.sort_unstable_by(|a, b| {
            b.score_per_mille
                .cmp(&a.score_per_mille)
                .then_with(|| a.id.cmp(&b.id))
        });
        candidates.truncate(max_results);
        candidates
    }
}

#[derive(Clone, Debug)]
struct Name {
    normalized: String,
    char_len: usize,
    tokens: BTreeSet<String>,
}

impl Name {
    fn parse(name: &str) -> Self {
        let raw = normalize_digits_cow(name);
        let cleaned: String = raw
            .nfkc()
            .flat_map(char::to_lowercase)
            .filter(|ch| !unicode_normalization::char::is_combining_mark(*ch))
            .collect();
        let mut normalized = String::with_capacity(cleaned.len());
        let mut tokens = BTreeSet::new();
        for word in cleaned
            .split(|ch: char| !ch.is_alphanumeric())
            .filter(|word| !word.is_empty())
        {
            if !normalized.is_empty() {
                normalized.push(' ');
            }
            normalized.push_str(word);
            insert_token(&mut tokens, word);
        }
        let char_len = normalized.chars().count();
        Self {
            normalized,
            char_len,
            tokens,
        }
    }

    fn blocks(&self) -> impl IntoIterator<Item = String> + '_ {
        self.tokens.iter().flat_map(|token| {
            let prefix: String = token.chars().take(2).collect();
            let suffix: String = token.chars().rev().take(2).collect();
            [
                format!("token:{token}"),
                format!("prefix:{prefix}"),
                format!("suffix:{suffix}"),
            ]
        })
    }
}

fn score(id: &str, a: &Name, b: &Name) -> Candidate {
    let length = a.char_len.max(b.char_len);
    let edits = levenshtein::distance(a.normalized.chars(), b.normalized.chars());
    let edit_score = ratio(length.saturating_sub(edits), length);
    let shared_tokens: Vec<_> = a.tokens.intersection(&b.tokens).cloned().collect();
    let union_len = a
        .tokens
        .len()
        .saturating_add(b.tokens.len())
        .saturating_sub(shared_tokens.len());
    let token_score = ratio(shared_tokens.len(), union_len);
    Candidate {
        id: id.to_owned(),
        score_per_mille: edit_score
            .saturating_mul(7)
            .saturating_add(token_score.saturating_mul(3))
            / 10,
        edit_score_per_mille: edit_score,
        token_score_per_mille: token_score,
        shared_tokens,
    }
}

fn ratio(value: usize, total: usize) -> usize {
    value
        .saturating_mul(1000)
        .checked_div(total)
        .unwrap_or_default()
}

fn insert_token(tokens: &mut BTreeSet<String>, word: &str) {
    if !tokens.contains(word) {
        tokens.insert(word.to_owned());
    }
}
