use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::normalize::normalize_name;
use crate::phonetic::blocking_key;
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

fn edit_distance(left: &[char], right: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=right.len()).collect();
    for (depth, left_letter) in left.iter().enumerate() {
        let mut diagonal = depth;
        let mut beside = depth.saturating_add(1);
        let mut cells = row.iter_mut();
        if let Some(edge) = cells.next() {
            *edge = beside;
        }
        for (cell, right_letter) in cells.zip(right) {
            let above = *cell;
            let substituted = diagonal.saturating_add(usize::from(left_letter != right_letter));
            let shifted = above.min(beside).saturating_add(1);
            beside = substituted.min(shifted);
            *cell = beside;
            diagonal = above;
        }
    }
    row.last().copied().unwrap_or(0)
}

fn similar(left: &str, right: &str, min_similarity_permille: u16) -> bool {
    if left == right {
        return true;
    }
    let bounded = |text: &str| -> Option<Vec<char>> {
        let letters: Vec<char> = text.chars().take(EDIT_WINDOW).collect();
        (letters.len() <= MAX_EDIT_CHARS).then_some(letters)
    };
    let (Some(left), Some(right)) = (bounded(left), bounded(right)) else {
        return false;
    };
    let longest = left.len().max(right.len());
    let tolerated = 1_000_usize.saturating_sub(usize::from(min_similarity_permille));
    edit_distance(&left, &right).saturating_mul(1_000) <= longest.saturating_mul(tolerated)
}

fn same(left: Option<String>, right: Option<String>) -> Option<bool> {
    left.zip(right).map(|(left, right)| left == right)
}

fn compare(comparison: &Comparison, left: Option<&str>, right: Option<&str>) -> FieldOutcome {
    let (Some(left), Some(right)) = (left, right) else {
        return FieldOutcome::Missing;
    };
    let agreed = match comparison {
        Comparison::ExactHardKey { normalizer } => {
            same(normalizer.apply(left), normalizer.apply(right))
        }
        Comparison::NormalizedText => same(normalize_name(left), normalize_name(right)),
        Comparison::PhoneticKey => same(blocking_key(left), blocking_key(right)),
        Comparison::NormalizedLevenshtein {
            min_similarity_permille,
        } => normalize_name(left)
            .zip(normalize_name(right))
            .map(|(left, right)| similar(&left, &right, *min_similarity_permille)),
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
    let fields: Vec<FieldScore> = profile
        .profile()
        .fields
        .iter()
        .map(|rule| {
            let outcome = compare(
                &rule.comparison,
                disclosed(left, &rule.field),
                disclosed(right, &rule.field),
            );
            FieldScore {
                field: rule.field.clone(),
                comparison: rule.comparison.clone(),
                outcome,
                weight: match outcome {
                    FieldOutcome::Agree => rule.agree_weight,
                    FieldOutcome::Disagree => rule.disagree_weight,
                    FieldOutcome::Missing | FieldOutcome::Invalid => 0,
                },
            }
        })
        .collect();
    let hard_key = |wanted: FieldOutcome| {
        fields.iter().any(|scored| {
            scored.outcome == wanted && matches!(scored.comparison, Comparison::ExactHardKey { .. })
        })
    };
    let hard_key_agreed = hard_key(FieldOutcome::Agree);
    let hard_key_disagreed = hard_key(FieldOutcome::Disagree);
    let total_score = fields.iter().fold(0_i64, |total, scored| {
        total.saturating_add(i64::from(scored.weight))
    });
    PairScore {
        fields,
        total_score,
        hard_key_agreed,
        hard_key_disagreed,
        profile_digest: profile.digest().to_owned(),
    }
}
