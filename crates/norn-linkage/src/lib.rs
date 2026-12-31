#![forbid(unsafe_code)]
#![deny(
    clippy::disallowed_types,
    clippy::float_arithmetic,
    clippy::integer_division,
    clippy::modulo_arithmetic
)]

mod normalize;
mod phonetic;
mod profile;
mod score;

pub use normalize::{
    MAX_INPUT_BYTES, normalize_e164_phone, normalize_email, normalize_email_mailbox,
    normalize_iban, normalize_name, normalize_tax_id,
};
pub use phonetic::blocking_key;
pub use profile::{
    AdmittedProfile, Comparison, FieldRule, KeyNormalizer, MAX_RULES, MAX_WEIGHT, MatchProfile,
    ProfileError,
};
pub use score::{FieldOutcome, FieldScore, MAX_EDIT_CHARS, PairScore, Record, score_pair};
