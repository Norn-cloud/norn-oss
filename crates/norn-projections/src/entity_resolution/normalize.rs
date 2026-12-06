//! Production-grade Arabic and multilingual text normalization, exact string
//! comparators (Jaro-Winkler, normalized Levenshtein, token Jaccard via
//! `rapidfuzz`), and deterministic prefix/phonetic blocking keys (`#27`, `#207`).
//!
//! Ring 0 — pure, deterministic, zero IO, `wasm32-unknown-unknown` compatible.

use std::collections::BTreeSet;

use super::{normalize_float, usize_to_f64};

/// Deterministic blocking key strategy for candidate pair generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BlockingKeySpec {
    /// Full normalized field value as a single blocking key.
    ExactNormalized,
    /// First `chars` non-space characters of the normalized value.
    Prefix {
        /// Maximum number of characters to retain.
        chars: usize,
    },
    /// First `chars` characters of the leading normalized token.
    FirstTokenPrefix {
        /// Maximum number of leading token characters to retain.
        chars: usize,
    },
    /// Multilingual Latin and Arabic phonetic consonant-skeleton key.
    Phonetic,
    /// Up to `max_tokens` distinct normalized tokens as individual blocking keys.
    Tokens {
        /// Maximum number of sorted tokens emitted per field value.
        max_tokens: usize,
    },
}

/// Map a single Arabic or Arabic-Indic character to its canonical normalized
/// form, returning `None` for tashkeel diacritics and tatweel elongation marks
/// that should be stripped.
#[must_use]
pub const fn normalize_arabic_char(ch: char) -> Option<char> {
    match ch {
        '\u{0610}'..='\u{061A}'
        | '\u{0640}'
        | '\u{064B}'..='\u{065F}'
        | '\u{0670}'
        | '\u{06D6}'..='\u{06ED}' => None,
        '\u{0622}' | '\u{0623}' | '\u{0625}' | '\u{0671}' => Some('\u{0627}'),
        '\u{0629}' => Some('\u{0647}'),
        '\u{0649}' | '\u{06CC}' => Some('\u{064A}'),
        '\u{06A9}' => Some('\u{0643}'),
        '\u{0660}' | '\u{06F0}' => Some('0'),
        '\u{0661}' | '\u{06F1}' => Some('1'),
        '\u{0662}' | '\u{06F2}' => Some('2'),
        '\u{0663}' | '\u{06F3}' => Some('3'),
        '\u{0664}' | '\u{06F4}' => Some('4'),
        '\u{0665}' | '\u{06F5}' => Some('5'),
        '\u{0666}' | '\u{06F6}' => Some('6'),
        '\u{0667}' | '\u{06F7}' => Some('7'),
        '\u{0668}' | '\u{06F8}' => Some('8'),
        '\u{0669}' | '\u{06F9}' => Some('9'),
        other => Some(other),
    }
}

/// Normalize multilingual and Arabic text for deterministic entity matching:
///
/// - Strips Arabic tashkeel/diacritics (`U+064B..=U+065F`, `U+0670`,
///   Quranic marks) and tatweel (`U+0640`).
/// - Folds Alef forms (`أ إ آ ٱ` to `ا`), Taa Marbuta (`ة` to `ه`),
///   Alef Maksura / Farsi Yeh (`ى ی` to `ي`), and Keheh (`ک` to `ك`).
/// - Normalizes Eastern Arabic-Indic (`٠..٩`) and Extended Arabic-Indic
///   (`۰..۹`) digits to ASCII `0..9`.
/// - Lowercases Unicode letters and folds punctuation and whitespace into
///   single ASCII spaces with trimmed ends.
#[must_use]
pub fn normalize_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pending_space = false;

    for raw in input.chars() {
        let Some(mapped) = normalize_arabic_char(raw) else {
            continue;
        };
        if mapped.is_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            for lower in mapped.to_lowercase() {
                out.push(lower);
            }
        } else if !out.is_empty() {
            pending_space = true;
        }
    }

    out
}

/// Split normalized text into non-empty whitespace-delimited tokens.
#[must_use]
pub fn tokenize_normalized(input: &str) -> Vec<String> {
    let norm = normalize_text(input);
    norm.split_whitespace().map(str::to_owned).collect()
}

/// Compute exact character-level Levenshtein edit distance over Unicode scalar
/// values using `rapidfuzz`.
#[must_use]
pub fn levenshtein_distance(left: &str, right: &str) -> usize {
    rapidfuzz::distance::levenshtein::distance(left.chars(), right.chars())
}

/// Compute normalized Levenshtein similarity in `[0.0, 1.0]` after applying
/// [`normalize_text`] to both inputs using `rapidfuzz`.
#[must_use]
pub fn normalized_levenshtein_similarity(left: &str, right: &str) -> f64 {
    let norm_left = normalize_text(left);
    let norm_right = normalize_text(right);
    let sim = rapidfuzz::distance::levenshtein::normalized_similarity(
        norm_left.chars(),
        norm_right.chars(),
    );
    normalize_float(sim.clamp(0.0, 1.0))
}

/// Compute Jaro similarity in `[0.0, 1.0]` after applying [`normalize_text`]
/// to both inputs using `rapidfuzz`.
#[must_use]
pub fn jaro_similarity(left: &str, right: &str) -> f64 {
    let norm_left = normalize_text(left);
    let norm_right = normalize_text(right);
    let sim = rapidfuzz::distance::jaro::similarity(norm_left.chars(), norm_right.chars());
    normalize_float(sim.clamp(0.0, 1.0))
}

/// Compute Jaro-Winkler similarity in `[0.0, 1.0]` (scaling factor `0.1`,
/// maximum prefix length `4`) after applying [`normalize_text`] to both inputs
/// using `rapidfuzz`.
#[must_use]
pub fn jaro_winkler_similarity(left: &str, right: &str) -> f64 {
    let norm_left = normalize_text(left);
    let norm_right = normalize_text(right);
    let sim = rapidfuzz::distance::jaro_winkler::similarity(norm_left.chars(), norm_right.chars());
    normalize_float(sim.clamp(0.0, 1.0))
}

/// Compute token-set Jaccard similarity in `[0.0, 1.0]` after normalizing and
/// tokenizing both inputs.
#[must_use]
pub fn token_jaccard_similarity(left: &str, right: &str) -> f64 {
    let set_left: BTreeSet<String> = tokenize_normalized(left).into_iter().collect();
    let set_right: BTreeSet<String> = tokenize_normalized(right).into_iter().collect();
    if set_left.is_empty() && set_right.is_empty() {
        return 1.0;
    }
    if set_left.is_empty() || set_right.is_empty() {
        return 0.0;
    }
    let intersection = set_left.intersection(&set_right).count();
    let union = set_left.union(&set_right).count();
    if union == 0 {
        return 0.0;
    }
    normalize_float((usize_to_f64(intersection) / usize_to_f64(union)).clamp(0.0, 1.0))
}

/// Compute a deterministic prefix blocking key taking up to `prefix_chars`
/// non-space characters from [`normalize_text`].
#[must_use]
pub fn prefix_blocking_key(input: &str, prefix_chars: usize) -> String {
    if prefix_chars == 0 {
        return String::new();
    }
    normalize_text(input)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .take(prefix_chars)
        .collect()
}

/// Compute a deterministic multilingual phonetic blocking key supporting both
/// Latin (Soundex-style consonant classes) and Arabic (emphatic/guttural
/// consonant equivalence classes) tokens.
#[must_use]
pub fn phonetic_blocking_key(input: &str) -> String {
    let tokens = tokenize_normalized(input);
    let mut parts = Vec::with_capacity(tokens.len());
    for token in tokens {
        let key = phonetic_token_key(&token);
        if !key.is_empty() {
            parts.push(key);
        }
    }
    parts.join("_")
}

/// Compute sorted, deduplicated blocking keys for a field value according to
/// `spec`.
#[must_use]
pub fn compute_blocking_keys(input: &str, spec: BlockingKeySpec) -> Vec<String> {
    let mut keys = BTreeSet::new();
    match spec {
        BlockingKeySpec::ExactNormalized => {
            let norm = normalize_text(input);
            if !norm.is_empty() {
                keys.insert(norm);
            }
        }
        BlockingKeySpec::Prefix { chars } => {
            let key = prefix_blocking_key(input, chars);
            if !key.is_empty() {
                keys.insert(key);
            }
        }
        BlockingKeySpec::FirstTokenPrefix { chars } => {
            if chars > 0
                && let Some(first) = tokenize_normalized(input).first()
            {
                let key: String = first.chars().take(chars).collect();
                if !key.is_empty() {
                    keys.insert(key);
                }
            }
        }
        BlockingKeySpec::Phonetic => {
            let key = phonetic_blocking_key(input);
            if !key.is_empty() {
                keys.insert(key);
            }
        }
        BlockingKeySpec::Tokens { max_tokens } => {
            if max_tokens > 0 {
                let unique: BTreeSet<String> = tokenize_normalized(input).into_iter().collect();
                for token in unique.into_iter().take(max_tokens) {
                    keys.insert(token);
                }
            }
        }
    }
    keys.into_iter().collect()
}

fn phonetic_token_key(token: &str) -> String {
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    if is_arabic_letter(first) {
        return arabic_phonetic_key(token);
    }
    if first.is_ascii_alphabetic() {
        return latin_soundex_key(token);
    }
    token.chars().take(6).collect()
}

const fn is_arabic_letter(ch: char) -> bool {
    matches!(ch, '\u{0621}'..='\u{064A}')
}

fn latin_soundex_key(token: &str) -> String {
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(4);
    out.push(first.to_ascii_lowercase());
    let mut prev_code = latin_soundex_code(first);
    for ch in chars {
        if out.len() >= 4 {
            break;
        }
        let code = latin_soundex_code(ch);
        if let Some(digit) = code
            && Some(digit) != prev_code
        {
            out.push(digit);
        }
        if !matches!(ch.to_ascii_lowercase(), 'h' | 'w') {
            prev_code = code;
        }
    }
    out
}

const fn latin_soundex_code(ch: char) -> Option<char> {
    match ch.to_ascii_lowercase() {
        'b' | 'f' | 'p' | 'v' => Some('1'),
        'c' | 'g' | 'j' | 'k' | 'q' | 's' | 'x' | 'z' => Some('2'),
        'd' | 't' => Some('3'),
        'l' => Some('4'),
        'm' | 'n' => Some('5'),
        'r' => Some('6'),
        _ => None,
    }
}

fn arabic_phonetic_key(token: &str) -> String {
    let mut out = String::new();
    let mut prev: Option<char> = None;
    for (idx, ch) in token.chars().enumerate() {
        let mapped = match ch {
            '\u{0627}' | '\u{0648}' | '\u{064A}' if idx > 0 => continue,
            '\u{0637}' | '\u{062A}' => '\u{062A}',
            '\u{0638}' | '\u{0636}' | '\u{0630}' | '\u{0632}' => '\u{0632}',
            '\u{0635}' | '\u{0633}' | '\u{062B}' => '\u{0633}',
            '\u{0642}' | '\u{0643}' => '\u{0643}',
            '\u{062D}' | '\u{062E}' | '\u{0647}' => '\u{0647}',
            '\u{0639}' | '\u{063A}' => '\u{0639}',
            other => other,
        };
        if prev != Some(mapped) {
            out.push(mapped);
            prev = Some(mapped);
        }
        if out.chars().count() >= 6 {
            break;
        }
    }
    out
}
