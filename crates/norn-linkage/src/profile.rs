use std::fmt;

use norn_canonical::{CanonicalJsonError, domain_hash_hex};
use serde::{Deserialize, Serialize};

use crate::normalize::{
    is_country_code, normalize_e164_phone, normalize_email, normalize_email_mailbox,
    normalize_iban, normalize_tax_id,
};
use crate::score::PairScore;

pub const MAX_RULES: usize = 64;
pub const MAX_WEIGHT: i32 = 1_000_000;

const PROFILE_DOMAIN: &[u8] = b"norn.linkage.match-profile/v1\0";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum KeyNormalizer {
    TaxId,
    Email,
    EmailMailbox,
    Iban,
    Phone { default_country_code: String },
}

impl KeyNormalizer {
    pub(crate) fn apply(&self, raw: &str) -> Option<String> {
        match self {
            Self::TaxId => normalize_tax_id(raw),
            Self::Email => normalize_email(raw),
            Self::EmailMailbox => normalize_email_mailbox(raw),
            Self::Iban => normalize_iban(raw),
            Self::Phone {
                default_country_code,
            } => normalize_e164_phone(raw, default_country_code),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Comparison {
    ExactHardKey { normalizer: KeyNormalizer },
    NormalizedText,
    PhoneticKey,
    NormalizedLevenshtein { min_similarity_permille: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldRule {
    pub field: String,
    pub comparison: Comparison,
    pub agree_weight: i32,
    pub disagree_weight: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatchProfile {
    pub fields: Vec<FieldRule>,
    pub auto_review_threshold: i64,
    pub hard_key_conflict_blocks: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileError {
    RuleCount { count: usize },
    ThresholdNotPositive { threshold: i64 },
    InvalidField { field: String },
    WeightOutOfRange { field: String },
    SimilarityOutOfRange { field: String },
    InvalidCountryCode { field: String },
    RepeatedRule { field: String },
    Digest(CanonicalJsonError),
}

impl fmt::Display for ProfileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RuleCount { count } => {
                write!(
                    formatter,
                    "a match profile needs 1 to {MAX_RULES} field rules, found {count}"
                )
            }
            Self::ThresholdNotPositive { threshold } => {
                write!(
                    formatter,
                    "autoReviewThreshold must be at least 1, found {threshold}"
                )
            }
            Self::InvalidField { field } => {
                write!(
                    formatter,
                    "field name {field:?} must be nonempty text in Unicode NFC"
                )
            }
            Self::WeightOutOfRange { field } => {
                write!(
                    formatter,
                    "{field:?}: use agreeWeight 0..={MAX_WEIGHT}, disagreeWeight -{MAX_WEIGHT}..=0"
                )
            }
            Self::SimilarityOutOfRange { field } => {
                write!(
                    formatter,
                    "{field:?}: minSimilarityPermille must be 1 to 1000"
                )
            }
            Self::InvalidCountryCode { field } => {
                write!(
                    formatter,
                    "{field:?}: defaultCountryCode must be 1 to 3 digits without a leading zero"
                )
            }
            Self::RepeatedRule { field } => {
                write!(formatter, "{field:?}: the same comparison is listed twice")
            }
            Self::Digest(error) => write!(formatter, "match profile digest failed: {error}"),
        }
    }
}

impl std::error::Error for ProfileError {}

fn is_nfc_field(value: &str) -> bool {
    value.is_ascii() || unicode_normalization::is_nfc(value)
}

impl FieldRule {
    fn check(&self) -> Result<(), ProfileError> {
        let field = || self.field.clone();
        if self.field.is_empty() || !is_nfc_field(&self.field) {
            return Err(ProfileError::InvalidField { field: field() });
        }
        let lowest = MAX_WEIGHT.saturating_neg();
        if !(0..=MAX_WEIGHT).contains(&self.agree_weight)
            || !(lowest..=0).contains(&self.disagree_weight)
        {
            return Err(ProfileError::WeightOutOfRange { field: field() });
        }
        match &self.comparison {
            Comparison::NormalizedLevenshtein {
                min_similarity_permille,
            } if !(1..=1_000).contains(min_similarity_permille) => {
                Err(ProfileError::SimilarityOutOfRange { field: field() })
            }
            Comparison::ExactHardKey {
                normalizer:
                    KeyNormalizer::Phone {
                        default_country_code,
                    },
            } if !is_country_code(default_country_code) => {
                Err(ProfileError::InvalidCountryCode { field: field() })
            }
            Comparison::ExactHardKey { .. }
            | Comparison::NormalizedText
            | Comparison::PhoneticKey
            | Comparison::NormalizedLevenshtein { .. } => Ok(()),
        }
    }

    fn repeats(&self, other: &Self) -> bool {
        self.field == other.field && self.comparison == other.comparison
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedProfile {
    profile: MatchProfile,
    digest: String,
}

impl MatchProfile {
    pub fn admit(mut self) -> Result<AdmittedProfile, ProfileError> {
        let count = self.fields.len();
        if !(1..=MAX_RULES).contains(&count) {
            return Err(ProfileError::RuleCount { count });
        }
        if self.auto_review_threshold < 1 {
            return Err(ProfileError::ThresholdNotPositive {
                threshold: self.auto_review_threshold,
            });
        }
        self.fields.iter().try_for_each(FieldRule::check)?;
        self.fields.sort();
        let following = self.fields.iter().skip(1);
        if let Some((rule, _)) = self
            .fields
            .iter()
            .zip(following)
            .find(|(rule, next)| rule.repeats(next))
        {
            return Err(ProfileError::RepeatedRule {
                field: rule.field.clone(),
            });
        }
        let digest = domain_hash_hex(PROFILE_DOMAIN, &self).map_err(ProfileError::Digest)?;
        Ok(AdmittedProfile {
            profile: self,
            digest,
        })
    }
}

impl AdmittedProfile {
    #[must_use]
    pub fn profile(&self) -> &MatchProfile {
        &self.profile
    }

    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }

    #[must_use]
    pub fn proposes_review(&self, pair: &PairScore) -> bool {
        pair.profile_digest == self.digest
            && pair.total_score >= self.profile.auto_review_threshold
            && !(self.profile.hard_key_conflict_blocks && pair.hard_key_disagreed)
    }
}
