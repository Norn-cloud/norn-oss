use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::normalize::normalize_name;
use crate::phonetic::blocking_key_normalized;
use crate::profile::{AdmittedProfile, Comparison};

pub const MAX_EDIT_CHARS: usize = 128;
const EDIT_WINDOW: usize = MAX_EDIT_CHARS + 1;

pub type Record = BTreeMap<String, Option<String>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldOutcome {
    Agree,
    Disagree,
    Missing,
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldScore {
    pub field: String,
    pub comparison: Comparison,
    pub outcome: FieldOutcome,
    pub weight: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairScore {
    pub fields: Vec<FieldScore>,
    pub total_score: i64,
    pub hard_key_agreed: bool,
    pub hard_key_disagreed: bool,
    pub profile_digest: String,
}

struct NormalizedCache<'a> {
    field: &'a str,
    left: Option<String>,
    right: Option<String>,
}

fn collect_chars(text: &str, buf: &mut [char; MAX_EDIT_CHARS]) -> Option<usize> {
    let mut count = 0_usize;
    for ch in text.chars() {
        let slot = buf.get_mut(count)?;
        *slot = ch;
        count = count.saturating_add(1);
    }
    Some(count)
}

fn similar_slice<T: Copy + Eq>(left: &[T], right: &[T], tolerated: usize) -> bool {
    let longest = left.len().max(right.len());
    let max_edits = longest.saturating_mul(tolerated).div_euclid(1_000);
    if max_edits == 0 {
        return false;
    }
    if left.len().abs_diff(right.len()) > max_edits {
        return false;
    }
    if max_edits >= longest {
        return true;
    }
    let prefix = left
        .iter()
        .zip(right.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let (Some(left), Some(right)) = (left.get(prefix..), right.get(prefix..)) else {
        return false;
    };
    let suffix = left
        .iter()
        .rev()
        .zip(right.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (Some(left), Some(right)) = (
        left.get(..left.len().saturating_sub(suffix)),
        right.get(..right.len().saturating_sub(suffix)),
    ) else {
        return false;
    };
    let (short, long) = if left.len() <= right.len() {
        (left, right)
    } else {
        (right, left)
    };
    let m = long.len();
    if short.is_empty() || m <= max_edits {
        return m <= max_edits;
    }
    let Ok(max_u8) = u8::try_from(max_edits) else {
        return false;
    };
    let inf = max_u8.saturating_add(1);
    let diff = m.saturating_sub(short.len());
    let slack = max_edits.saturating_sub(diff).div_euclid(2);
    let mut row = [inf; EDIT_WINDOW];
    let init_end = diff.saturating_add(slack).min(m);
    if let Some(prefix_row) = row.get_mut(..=init_end) {
        for (j, cell) in prefix_row.iter_mut().enumerate() {
            *cell = u8::try_from(j).unwrap_or(inf);
        }
    }
    for (idx, &left_ch) in short.iter().enumerate() {
        let i = idx.saturating_add(1);
        let j_start = i.saturating_sub(slack).max(1);
        let j_end = i.saturating_add(diff).saturating_add(slack).min(m);
        let mut diagonal = if j_start == 1 {
            u8::try_from(idx).unwrap_or(inf).min(inf)
        } else {
            row.get(j_start.saturating_sub(1)).copied().unwrap_or(inf)
        };
        let mut beside = if j_start == 1 {
            u8::try_from(i).unwrap_or(inf).min(inf)
        } else {
            inf
        };
        let mut row_min = if i <= slack { beside } else { inf };
        let (Some(cells), Some(right_band)) = (
            row.get_mut(j_start..=j_end),
            long.get(j_start.saturating_sub(1)..j_end),
        ) else {
            return false;
        };
        for (cell, &right_ch) in cells.iter_mut().zip(right_band) {
            let above = *cell;
            let substituted = diagonal.saturating_add(u8::from(left_ch != right_ch));
            let shifted = above.min(beside).saturating_add(1);
            beside = substituted.min(shifted);
            *cell = beside;
            diagonal = above;
            row_min = row_min.min(beside);
        }
        if row_min > max_u8 {
            return false;
        }
    }
    row.get(m).copied().is_some_and(|dist| dist <= max_u8)
}

fn similar(left: &str, right: &str, min_similarity_permille: u16) -> bool {
    if left == right {
        return true;
    }
    let tolerated = 1_000_usize.saturating_sub(usize::from(min_similarity_permille));
    if tolerated == 0 {
        return false;
    }
    if left.is_ascii() && right.is_ascii() {
        let (left_bytes, right_bytes) = (left.as_bytes(), right.as_bytes());
        if left_bytes.len() > MAX_EDIT_CHARS || right_bytes.len() > MAX_EDIT_CHARS {
            return false;
        }
        return similar_slice(left_bytes, right_bytes, tolerated);
    }
    let mut left_buf = ['\0'; MAX_EDIT_CHARS];
    let mut right_buf = ['\0'; MAX_EDIT_CHARS];
    let (Some(left_len), Some(right_len)) = (
        collect_chars(left, &mut left_buf),
        collect_chars(right, &mut right_buf),
    ) else {
        return false;
    };
    let (Some(left_chars), Some(right_chars)) =
        (left_buf.get(..left_len), right_buf.get(..right_len))
    else {
        return false;
    };
    similar_slice(left_chars, right_chars, tolerated)
}

fn normalized_pair<'c, 'a>(
    cache: &'c mut Option<NormalizedCache<'a>>,
    field: &'a str,
    left_raw: &str,
    right_raw: &str,
) -> (Option<&'c str>, Option<&'c str>) {
    let hit = cache.as_ref().is_some_and(|entry| entry.field == field);
    if !hit {
        let left = normalize_name(left_raw);
        let right = left.is_some().then(|| normalize_name(right_raw)).flatten();
        *cache = Some(NormalizedCache { field, left, right });
    }
    match cache.as_ref() {
        Some(entry) => (entry.left.as_deref(), entry.right.as_deref()),
        None => (None, None),
    }
}

fn compare<'a>(
    cache: &mut Option<NormalizedCache<'a>>,
    field: &'a str,
    comparison: &Comparison,
    left: Option<&str>,
    right: Option<&str>,
) -> FieldOutcome {
    let (Some(left), Some(right)) = (left, right) else {
        return FieldOutcome::Missing;
    };
    let agreed = match comparison {
        Comparison::ExactHardKey { normalizer } => normalizer
            .apply(left)
            .and_then(|left| normalizer.apply(right).map(|right| left == right)),
        Comparison::NormalizedText => {
            let (left, right) = normalized_pair(cache, field, left, right);
            left.zip(right).map(|(left, right)| left == right)
        }
        Comparison::PhoneticKey => {
            let (left, right) = normalized_pair(cache, field, left, right);
            left.zip(right).map(|(left, right)| {
                blocking_key_normalized(left) == blocking_key_normalized(right)
            })
        }
        Comparison::NormalizedLevenshtein {
            min_similarity_permille,
        } => {
            let (left, right) = normalized_pair(cache, field, left, right);
            left.zip(right)
                .map(|(left, right)| similar(left, right, *min_similarity_permille))
        }
    };
    match agreed {
        Some(true) => FieldOutcome::Agree,
        Some(false) => FieldOutcome::Disagree,
        None => FieldOutcome::Invalid,
    }
}

fn disclosed<'a>(record: &'a Record, field: &str) -> Option<&'a str> {
    record.get(field).and_then(Option::as_deref)
}

#[must_use]
pub fn score_pair(profile: &AdmittedProfile, left: &Record, right: &Record) -> PairScore {
    let rules = &profile.profile().fields;
    let mut fields = Vec::with_capacity(rules.len());
    let mut normalized = None;
    let mut hard_key_agreed = false;
    let mut hard_key_disagreed = false;
    let mut total_score = 0_i64;
    for rule in rules {
        let outcome = compare(
            &mut normalized,
            &rule.field,
            &rule.comparison,
            disclosed(left, &rule.field),
            disclosed(right, &rule.field),
        );
        let weight = match outcome {
            FieldOutcome::Agree => rule.agree_weight,
            FieldOutcome::Disagree => rule.disagree_weight,
            FieldOutcome::Missing | FieldOutcome::Invalid => 0,
        };
        if matches!(rule.comparison, Comparison::ExactHardKey { .. }) {
            match outcome {
                FieldOutcome::Agree => hard_key_agreed = true,
                FieldOutcome::Disagree => hard_key_disagreed = true,
                FieldOutcome::Missing | FieldOutcome::Invalid => {}
            }
        }
        total_score = total_score.saturating_add(i64::from(weight));
        fields.push(FieldScore {
            field: rule.field.clone(),
            comparison: rule.comparison.clone(),
            outcome,
            weight,
        });
    }
    PairScore {
        fields,
        total_score,
        hard_key_agreed,
        hard_key_disagreed,
        profile_digest: profile.digest().to_owned(),
    }
}
