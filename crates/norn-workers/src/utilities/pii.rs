use std::borrow::Cow;
use std::sync::LazyLock;

use aes::Aes256;
use fpe::ff1::{FF1, FlexibleNumeralString};
use hmac::{Hmac, Mac};
use regex::Regex;
use sha2::Sha256;

use crate::parsers::text::normalize_digits_cow;
use crate::{EvidenceProvenance, Result, ResultExt as _, invalid, limit_input};

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Kind {
    Iban,
    Email,
    NationalId,
    Pan,
    Phone,
}

#[derive(Clone, Copy)]
pub enum Treatment<'a> {
    Redact,
    Tokenize(&'a [u8; 32]),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Finding {
    pub kind: Kind,
    /// Byte offset in the original UTF-8 input.
    pub start: usize,
    pub end: usize,
    pub replacement: String,
    /// Domain-separated HMAC of the normalized value, for joins across input formats.
    pub join_key: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Scrubbed {
    pub text: String,
    pub findings: Vec<Finding>,
    pub source: EvidenceProvenance,
}

type Detector = (Kind, Regex, usize);
static DETECTORS: LazyLock<Result<Vec<Detector>>> = LazyLock::new(|| {
    [
        (
            Kind::Iban,
            r"(?i)\b[A-Z]{2}[0-9]{2}(?:[ ]?[A-Z0-9]{4}){2,7}(?:[ ]?[A-Z0-9]{1,3})?\b",
            0,
        ),
        (
            Kind::Email,
            r"(?i)[a-z0-9.!#$%&'*+/=?^_`{|}~\-]+@[a-z0-9](?:[a-z0-9\-]{0,62})(?:\.[a-z0-9](?:[a-z0-9\-]{0,62}))+\b",
            0,
        ),
        (
            Kind::NationalId,
            r"(?i)(?:national[ -]?id|ssn|iqama|رقم الهوية|الرقم القومي)\s*[:#]?\s*(\b[0-9](?:[ -]?[0-9]){7,15}\b)",
            1,
        ),
        (Kind::Pan, r"\b[0-9](?:[ -]?[0-9]){12,18}\b", 0),
        (
            Kind::Phone,
            r"(?:\+[0-9][0-9 .()\-]{6,94}[0-9]\b|\b[0-9]{3}[.\-][0-9]{3}[.\-][0-9]{4}\b|\([0-9]{3}\)[ ]?[0-9]{3}[.\-][0-9]{4}\b)",
            0,
        ),
        (
            Kind::Phone,
            r"(?i)(?:phone|mobile|tel|هاتف|جوال)\s*[:#]?\s*(\+?[0-9][0-9 .()\-]{5,94}[0-9]\b)",
            1,
        ),
    ]
    .into_iter()
    .map(compile_detector)
    .collect()
});

fn compile_detector((kind, pattern, group): (Kind, &str, usize)) -> Result<(Kind, Regex, usize)> {
    Regex::new(pattern)
        .map(|regex| (kind, regex, group))
        .or_invalid("PII detector")
}

/// Scrub deterministic PII patterns before exposing text to an LLM. PAN and
/// IBAN candidates must pass their respective checksums. National IDs are
/// recognized in labeled fields, since their number formats overlap other IDs.
pub fn scrub(input: &str, treatment: Treatment<'_>) -> Result<Scrubbed> {
    limit_input(input.as_bytes())?;
    if input.len() > 4 * 1024 * 1024 {
        return Err(crate::WorkerError::Limit("PII input bytes"));
    }
    let (normalized, offsets) = detection_text(input);
    let detectors = DETECTORS.as_ref().or_invalid("PII detector")?;
    let mut candidates = Vec::new();
    for (kind, pattern, group) in detectors {
        let mut offset = 0;
        while let Some(capture) = pattern.captures_at(&normalized, offset) {
            let Some(found) = capture.get(*group) else {
                break;
            };
            let raw = found.as_str();
            offset = found.end();
            if *kind == Kind::Phone {
                phone_candidates(raw, found.start(), &offsets, &mut candidates);
            } else if let Some((length, canonical)) =
                valid_prefix(*kind, raw, canonical(*kind, raw))
            {
                offset = found.start().saturating_add(length);
                candidates.push((
                    *kind,
                    offsets
                        .get(found.start())
                        .ok_or_else(|| invalid("PII", "invalid match start"))?,
                    offsets
                        .get(offset)
                        .ok_or_else(|| invalid("PII", "invalid match end"))?,
                    canonical,
                ));
            } else if let Some((length, _)) = raw.split_once(' ') {
                offset = found.start().saturating_add(length.len()).saturating_add(1);
            }
        }
    }
    candidates
        .sort_unstable_by_key(|(kind, start, end, _)| (*start, *kind, std::cmp::Reverse(*end)));
    let mut text = String::with_capacity(input.len());
    let mut findings = Vec::new();
    let mut cursor = 0;
    let mut candidates = candidates.into_iter().peekable();
    while let Some((kind, start, primary_end, canonical)) = candidates.next() {
        let mut end = primary_end;
        while let Some((_, next_start, next_end, _)) = candidates.peek() {
            if *next_start >= end {
                break;
            }
            end = end.max(*next_end);
            candidates.next();
        }
        let prefix = input
            .get(cursor..start)
            .ok_or_else(|| invalid("PII", "invalid match boundary"))?;
        let original = input
            .get(start..primary_end)
            .ok_or_else(|| invalid("PII", "invalid match boundary"))?;
        let (replacement, join_key) = match treatment {
            Treatment::Redact => (format!("[{kind:?}]"), None),
            Treatment::Tokenize(key) => tokenize(kind, &canonical, original, key)?,
        };
        text.push_str(prefix);
        text.push_str(&replacement);
        findings.push(Finding {
            kind,
            start,
            end,
            replacement,
            join_key,
        });
        cursor = end;
    }
    text.push_str(
        input
            .get(cursor..)
            .ok_or_else(|| invalid("PII", "invalid final boundary"))?,
    );
    Ok(Scrubbed {
        text,
        findings,
        source: EvidenceProvenance::of(input.as_bytes()),
    })
}

fn is_phone_len(len: usize) -> bool {
    (7..=15).contains(&len)
}

fn digit_count(text: &str) -> usize {
    text.bytes().filter(u8::is_ascii_digit).count()
}

fn phone_candidates(
    mut raw: &str,
    mut start: usize,
    offsets: &OffsetMap,
    candidates: &mut Vec<(Kind, usize, usize, String)>,
) {
    while !raw.is_empty() {
        let total_digits = digit_count(raw);
        let split = |(end, _)| {
            let (left, right) = raw.split_at(end);
            let left_len = digit_count(left);
            let right_len = total_digits.saturating_sub(left_len);
            let right = right.trim_start();
            let right_token = right.split_ascii_whitespace().next().unwrap_or_default();
            let separate = is_phone_len(digit_count(right_token)) || right.starts_with('(');
            let valid_left = is_phone_len(left_len);
            let overlong_token = left_len > 15 && !left.contains(' ');
            (right_len >= 7 && (valid_left || overlong_token) && (separate || total_digits > 15))
                .then_some((separate, end, left_len))
        };
        let boundary = raw
            .match_indices(' ')
            .filter_map(split)
            .max_by_key(|(separate, end, _)| (*separate, std::cmp::Reverse(*end)));
        let (_, end, digits_len) = boundary.unwrap_or((false, raw.len(), total_digits));
        let (selected, remaining) = raw.split_at(end);
        if is_phone_len(digits_len)
            && let (Some(original_start), Some(original_end)) =
                (offsets.get(start), offsets.get(start.saturating_add(end)))
        {
            candidates.push((
                Kind::Phone,
                original_start,
                original_end,
                canonical(Kind::Phone, selected),
            ));
        }
        let trimmed = remaining.trim_start();
        start = start.saturating_add(raw.len().saturating_sub(trimmed.len()));
        raw = trimmed;
    }
}

enum OffsetMap {
    Identity(usize),
    Mapped(Vec<usize>),
}

impl OffsetMap {
    fn get(&self, index: usize) -> Option<usize> {
        match self {
            Self::Identity(len) => (index <= *len).then_some(index),
            Self::Mapped(offsets) => offsets.get(index).copied(),
        }
    }
}

fn detection_text(input: &str) -> (Cow<'_, str>, OffsetMap) {
    let normalized = normalize_digits_cow(input);
    if matches!(normalized, Cow::Borrowed(_)) {
        return (normalized, OffsetMap::Identity(input.len()));
    }
    let mut offsets = Vec::with_capacity(normalized.len().saturating_add(1));
    for ((offset, _), ch) in input.char_indices().zip(normalized.chars()) {
        offsets.extend(std::iter::repeat_n(offset, ch.len_utf8()));
    }
    offsets.push(input.len());
    (normalized, OffsetMap::Mapped(offsets))
}

fn canonical(kind: Kind, value: &str) -> String {
    match kind {
        Kind::Iban => value
            .bytes()
            .filter(u8::is_ascii_alphanumeric)
            .map(|ch| char::from(ch.to_ascii_uppercase()))
            .collect(),
        Kind::Email => value.to_ascii_lowercase(),
        Kind::Pan | Kind::Phone | Kind::NationalId => value
            .bytes()
            .filter(u8::is_ascii_digit)
            .map(char::from)
            .collect(),
    }
}

fn valid_prefix(kind: Kind, raw: &str, value: String) -> Option<(usize, String)> {
    match kind {
        Kind::Iban => {
            if value.parse::<iban::Iban>().is_ok() {
                return Some((raw.len(), value));
            }
            raw.rmatch_indices(' ').find_map(|(end, _)| {
                let prefix = canonical(kind, raw.get(..end)?);
                prefix.parse::<iban::Iban>().ok().map(|_| (end, prefix))
            })
        }
        Kind::Pan => {
            if valid_pan(&value) {
                return Some((raw.len(), value));
            }
            raw.rmatch_indices([' ', '-']).find_map(|(end, _)| {
                let prefix = canonical(kind, raw.get(..end)?);
                valid_pan(&prefix).then_some((end, prefix))
            })
        }
        Kind::Email if value.len() <= 254 => Some((raw.len(), value)),
        Kind::NationalId => Some((raw.len(), value)),
        Kind::Phone | Kind::Email => None,
    }
}

fn valid_pan(value: &str) -> bool {
    (13..=19).contains(&value.len())
        && luhn(value.bytes()) == 0
        && value.bytes().any(|byte| byte != b'0')
}

fn luhn(digits: impl DoubleEndedIterator<Item = u8>) -> u8 {
    let sum = digits.rev().enumerate().fold(0_u32, |sum, (index, ch)| {
        let digit = u32::from(ch.saturating_sub(b'0'));
        let digit = if index % 2 == 0 {
            digit
        } else {
            (digit.saturating_mul(2) % 10).saturating_add(digit / 5)
        };
        sum.saturating_add(digit)
    });
    u8::try_from(sum % 10).unwrap_or_default()
}

fn tokenize(
    kind: Kind,
    value: &str,
    original: &str,
    key: &[u8; 32],
) -> Result<(String, Option<String>)> {
    let tweak: &[u8] = match kind {
        Kind::Iban => b"norn-pii-v1/iban",
        Kind::Email => b"norn-pii-v1/email",
        Kind::NationalId => b"norn-pii-v1/national-id",
        Kind::Pan => b"norn-pii-v1/pan",
        Kind::Phone => b"norn-pii-v1/phone",
    };
    let mut mac = HmacSha256::new_from_slice(key).or_invalid("PII key")?;
    mac.update(tweak);
    mac.update(b"\0");
    mac.update(value.as_bytes());
    let digest = mac.finalize().into_bytes();
    let join_key = Some(format!("{digest:x}"));
    let token = match kind {
        Kind::Pan => {
            let prefix = value
                .get(..value.len().saturating_sub(1))
                .ok_or_else(|| invalid("PAN", "missing checksum"))?;
            let mut token = ff1(prefix, key, tweak, 10)?;
            let checksum = luhn(token.bytes().chain(std::iter::once(b'0')));
            token.push(char::from(
                b'0'.saturating_add((10_u8.saturating_sub(checksum)) % 10),
            ));
            token
        }
        Kind::Phone | Kind::NationalId => ff1(value, key, tweak, 10)?,
        Kind::Iban => tokenize_iban(value, key, tweak, &digest)?,
        Kind::Email => {
            let mut digest = digest.iter().cycle();
            let token: String = value
                .bytes()
                .map(|ch| {
                    let sample = *digest.next().unwrap_or(&0);
                    if ch.is_ascii_alphabetic() {
                        char::from(b'a'.saturating_add(sample % 26))
                    } else if ch.is_ascii_digit() {
                        char::from(b'0'.saturating_add(sample % 10))
                    } else {
                        char::from(ch)
                    }
                })
                .collect();
            return Ok((token, join_key));
        }
    };
    let mut alphanumeric = token.chars();
    let normalized = normalize_digits_cow(original);
    let rendered = normalized
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                alphanumeric.next().map_or(ch, |digit| {
                    if ch.is_ascii_lowercase() {
                        digit.to_ascii_lowercase()
                    } else {
                        digit
                    }
                })
            } else {
                ch
            }
        })
        .collect();
    Ok((rendered, join_key))
}

fn ff1(value: &str, key: &[u8; 32], tweak: &[u8], radix: u32) -> Result<String> {
    let cipher =
        FF1::<Aes256>::new(key, radix).map_err(|error| invalid("FF1", format!("{error:?}")))?;
    let numerals = value
        .chars()
        .map(|ch| {
            ch.to_digit(radix)
                .and_then(|n| u16::try_from(n).ok())
                .ok_or_else(|| invalid("FF1", "invalid numeral"))
        })
        .collect::<Result<Vec<_>>>()?;
    let encrypted = cipher
        .encrypt(tweak, &FlexibleNumeralString::from(numerals))
        .map_err(|error| invalid("FF1", format!("{error:?}")))?;
    Vec::<u16>::from(encrypted)
        .into_iter()
        .map(|n| {
            char::from_digit(u32::from(n), radix)
                .map(|ch| ch.to_ascii_uppercase())
                .ok_or_else(|| invalid("FF1", "invalid output numeral"))
        })
        .collect()
}

fn tokenize_iban(value: &str, key: &[u8; 32], tweak: &[u8], digest: &[u8]) -> Result<String> {
    let country = value
        .get(..2)
        .ok_or_else(|| invalid("IBAN", "missing country code"))?;
    let bban = value
        .get(4..)
        .ok_or_else(|| invalid("IBAN", "missing account identifier"))?;
    let mut country_tweak = tweak.to_vec();
    country_tweak.extend(country.bytes());
    let digits: String = bban.chars().filter(char::is_ascii_digit).collect();
    let digit_token = if digits.len() >= 6 {
        ff1(&digits, key, &country_tweak, 10)?
    } else {
        String::new()
    };
    let mut masked_digits = digit_token.bytes();
    let token: String = bban
        .bytes()
        .zip(digest.iter().copied())
        .map(|(byte, sample)| {
            if byte.is_ascii_digit() {
                char::from(
                    masked_digits
                        .next()
                        .unwrap_or_else(|| b'0'.saturating_add(sample % 10)),
                )
            } else {
                char::from(b'A'.saturating_add(sample % 26))
            }
        })
        .collect();
    let residue = token
        .chars()
        .chain(country.chars())
        .chain("00".chars())
        .fold(0_u32, |sum, ch| {
            let digit = ch.to_digit(36).unwrap_or_default();
            let base = if ch.is_ascii_digit() { 10 } else { 100 };
            (sum.saturating_mul(base).saturating_add(digit)) % 97
        });
    Ok(format!(
        "{country}{:02}{token}",
        98_u32.saturating_sub(residue)
    ))
}
