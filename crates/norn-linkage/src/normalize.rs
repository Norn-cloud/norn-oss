use unicode_normalization::UnicodeNormalization;

pub const MAX_INPUT_BYTES: usize = 4_096;

const MIN_TAX_ID_LENGTH: usize = 5;
const MAX_EMAIL_LENGTH: usize = 254;
const MAX_LOCAL_PART_LENGTH: usize = 64;
const MAX_DOMAIN_LABEL_LENGTH: usize = 63;
const MAX_BARE_NATIONAL_DIGITS: usize = 10;

const NAME_MARKS: [(char, char); 10] = [
    ('\u{0300}', '\u{036F}'),
    ('\u{0610}', '\u{061A}'),
    ('\u{0640}', '\u{0640}'),
    ('\u{064B}', '\u{065F}'),
    ('\u{0670}', '\u{0670}'),
    ('\u{06D6}', '\u{06DC}'),
    ('\u{06DF}', '\u{06E8}'),
    ('\u{06EA}', '\u{06ED}'),
    ('\u{08D3}', '\u{08E1}'),
    ('\u{08E3}', '\u{08FF}'),
];
const INVISIBLE: [(char, char); 7] = [
    ('\u{00AD}', '\u{00AD}'),
    ('\u{061C}', '\u{061C}'),
    ('\u{200B}', '\u{200F}'),
    ('\u{202A}', '\u{202E}'),
    ('\u{2060}', '\u{2069}'),
    ('\u{FE00}', '\u{FE0F}'),
    ('\u{FEFF}', '\u{FEFF}'),
];
const DASHES: &str = "-\u{2010}\u{2011}\u{2012}\u{2013}\u{2014}\u{2015}\u{2212}";
const BRACKETS: [char; 2] = ['(', ')'];
const APOSTROPHES: &str = "'`\u{2018}\u{2019}\u{02BC}";
const QUOTES_AND_BULLETS: &str = "\u{201C}\u{201D}\u{201E}\u{00AB}\u{00BB}\u{00B7}\u{2022}";
const ARABIC_PUNCTUATION: &str = "\u{060C}\u{061B}\u{061F}\u{066A}\u{06D4}";
const REFUSED_IN_LOCAL_PART: &str = "()<>[]:;,\\\"@";

fn bounded(raw: &str) -> Option<&str> {
    (raw.len() <= MAX_INPUT_BYTES).then_some(raw)
}

fn within(ranges: &[(char, char)], letter: char) -> bool {
    ranges
        .iter()
        .any(|&(first, last)| (first..=last).contains(&letter))
}

fn is_invisible(letter: char) -> bool {
    within(&INVISIBLE, letter)
}

fn is_punctuation(letter: char) -> bool {
    letter.is_control()
        || letter.is_ascii_punctuation()
        || DASHES.contains(letter)
        || QUOTES_AND_BULLETS.contains(letter)
        || ARABIC_PUNCTUATION.contains(letter)
}

fn fold_digit(letter: char) -> char {
    let zero = match letter {
        '\u{0660}'..='\u{0669}' => 0x0660,
        '\u{06F0}'..='\u{06F9}' => 0x06F0,
        _ => return letter,
    };
    u32::from(letter)
        .checked_sub(zero)
        .and_then(|digit| char::from_digit(digit, 10))
        .unwrap_or(letter)
}

fn alphanumeric_key(raw: &str) -> Option<String> {
    let mut key = String::new();
    for letter in bounded(raw)?.chars().map(fold_digit) {
        if letter.is_ascii_alphanumeric() {
            key.push(letter.to_ascii_uppercase());
        } else if !(letter.is_whitespace()
            || is_invisible(letter)
            || is_punctuation(letter)
            || APOSTROPHES.contains(letter))
        {
            return None;
        }
    }
    Some(key)
}

fn is_repeated_digit(id: &str) -> bool {
    ('0'..='9').any(|digit| id.chars().all(|letter| letter == digit))
}

#[must_use]
pub fn normalize_tax_id(raw: &str) -> Option<String> {
    alphanumeric_key(raw).filter(|id| id.len() >= MIN_TAX_ID_LENGTH && !is_repeated_digit(id))
}

fn is_local_part(local: &str) -> bool {
    (1..=MAX_LOCAL_PART_LENGTH).contains(&local.len())
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .chars()
            .all(|letter| letter.is_ascii_graphic() && !REFUSED_IN_LOCAL_PART.contains(letter))
}

fn is_domain(domain: &str) -> bool {
    domain.contains('.')
        && domain.split('.').all(|label| {
            (1..=MAX_DOMAIN_LABEL_LENGTH).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

#[must_use]
pub fn normalize_email(raw: &str) -> Option<String> {
    let address = bounded(raw)?
        .trim_matches(|letter: char| letter.is_whitespace() || is_invisible(letter))
        .to_ascii_lowercase();
    let (local, domain) = address.split_once('@')?;
    let valid = address.len() <= MAX_EMAIL_LENGTH && is_local_part(local) && is_domain(domain);
    valid.then_some(address)
}

#[must_use]
pub fn normalize_email_mailbox(raw: &str) -> Option<String> {
    let address = normalize_email(raw)?;
    let (local, domain) = address.split_once('@')?;
    let mailbox = local.split('+').next()?;
    is_local_part(mailbox).then(|| format!("{mailbox}@{domain}"))
}

pub(crate) fn is_country_code(code: &str) -> bool {
    (1..=3).contains(&code.len())
        && !code.starts_with('0')
        && code.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_phone_spacing(letter: char) -> bool {
    letter.is_whitespace() || is_invisible(letter) || DASHES.contains(letter) || letter == '.'
}

fn is_international_prefix(text: &str) -> bool {
    let bare = text.replace(BRACKETS, "");
    bare.strip_prefix('+')
        .or_else(|| bare.strip_prefix("00"))
        .is_some_and(is_country_code)
}

fn without_optional_trunk(compact: &str) -> String {
    match compact.split_once("(0)") {
        Some((prefix, rest)) if is_international_prefix(prefix) => format!("{prefix}{rest}"),
        _ => compact.to_owned(),
    }
}

#[must_use]
pub fn normalize_e164_phone(raw: &str, default_country_code: &str) -> Option<String> {
    if !is_country_code(default_country_code) {
        return None;
    }
    let compact: String = bounded(raw)?
        .chars()
        .map(fold_digit)
        .filter(|&letter| !is_phone_spacing(letter))
        .collect();
    let written = without_optional_trunk(&compact).replace(BRACKETS, "");
    let digits = written.strip_prefix('+').unwrap_or(&written);
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = if written.starts_with('+') {
        digits.to_owned()
    } else if let Some(rest) = digits.strip_prefix("00") {
        rest.to_owned()
    } else if let Some(rest) = digits.strip_prefix('0') {
        format!("{default_country_code}{rest}")
    } else if digits.len() > MAX_BARE_NATIONAL_DIGITS && digits.starts_with(default_country_code) {
        digits.to_owned()
    } else {
        format!("{default_country_code}{digits}")
    };
    ((8..=15).contains(&number.len()) && !number.starts_with('0')).then(|| format!("+{number}"))
}

#[must_use]
pub fn normalize_iban(raw: &str) -> Option<String> {
    let iban = alphanumeric_key(raw)?;
    let (country, rest) = iban.split_at_checked(2)?;
    let (check, account) = rest.split_at_checked(2)?;
    if !(15..=34).contains(&iban.len())
        || !country.bytes().all(|byte| byte.is_ascii_uppercase())
        || !check.bytes().all(|byte| byte.is_ascii_digit())
        || !("02"..="98").contains(&check)
    {
        return None;
    }
    let remainder = account
        .chars()
        .chain(country.chars())
        .chain(check.chars())
        .try_fold(0_u32, |carry, letter| {
            let value = letter.to_digit(36)?;
            let shift = if value < 10 { 10 } else { 100 };
            carry
                .checked_mul(shift)?
                .checked_add(value)?
                .checked_rem(97)
        })?;
    (remainder == 1).then_some(iban)
}

fn fold_name_letter(letter: char) -> char {
    match letter {
        'أ' | 'إ' | 'آ' | 'ٱ' => 'ا',
        'ى' | 'ی' => 'ي',
        'ة' => 'ه',
        'ک' => 'ك',
        other if is_punctuation(other) => ' ',
        other => fold_digit(other),
    }
}

fn normalize_name_ascii(raw: &str) -> Option<String> {
    let mut name = String::with_capacity(raw.len());
    let mut pending_space = false;
    for &byte in raw.as_bytes() {
        if byte.is_ascii_alphanumeric() {
            if pending_space {
                name.push(' ');
                pending_space = false;
            }
            name.push(char::from(byte.to_ascii_lowercase()));
        } else if !matches!(byte, b'\'' | b'`') && !name.is_empty() {
            pending_space = true;
        }
    }
    (!name.is_empty()).then_some(name)
}

fn push_normalized_char(
    name: &mut String,
    pending_space: &mut bool,
    needs_nfkd_check: &mut bool,
    letter: char,
) {
    if letter.is_ascii() {
        let byte = u8::try_from(u32::from(letter)).unwrap_or(0);
        if byte.is_ascii_alphanumeric() {
            if *pending_space {
                name.push(' ');
                *pending_space = false;
            }
            name.push(char::from(byte.to_ascii_lowercase()));
        } else if !matches!(byte, b'\'' | b'`') && !name.is_empty() {
            *pending_space = true;
        }
        return;
    }
    if matches!(letter, '\u{0600}'..='\u{06FF}') {
        if matches!(
            letter,
            '\u{0610}'..='\u{061A}'
                | '\u{061C}'
                | '\u{0640}'
                | '\u{064B}'..='\u{065F}'
                | '\u{0670}'
                | '\u{06D6}'..='\u{06DC}'
                | '\u{06DF}'..='\u{06E8}'
                | '\u{06EA}'..='\u{06ED}'
        ) {
            return;
        }
        if matches!(
            letter,
            '\u{060C}' | '\u{061B}' | '\u{061F}' | '\u{066A}' | '\u{06D4}'
        ) {
            if !name.is_empty() {
                *pending_space = true;
            }
            return;
        }
        if *pending_space {
            name.push(' ');
            *pending_space = false;
        }
        let folded = match letter {
            'أ' | 'إ' | 'آ' | 'ٱ' => 'ا',
            'ى' | 'ی' => 'ي',
            'ة' => 'ه',
            'ک' => 'ك',
            other => fold_digit(other),
        };
        if !matches!(
            folded,
            '0'..='9' | '\u{0621}' | '\u{0627}'..='\u{063A}' | '\u{0641}'..='\u{064A}'
        ) {
            *needs_nfkd_check = true;
        }
        name.push(folded);
        return;
    }
    for lowered in letter.to_lowercase() {
        if within(&NAME_MARKS, lowered) || is_invisible(lowered) || APOSTROPHES.contains(lowered) {
            continue;
        }
        let folded = fold_name_letter(lowered);
        if folded.is_whitespace() {
            if !name.is_empty() {
                *pending_space = true;
            }
        } else {
            if *pending_space {
                name.push(' ');
                *pending_space = false;
            }
            if !folded.is_ascii() {
                *needs_nfkd_check = true;
            }
            name.push(folded);
        }
    }
}

fn collapse_nfkd_whitespace(text: &str) -> String {
    let mut name = String::with_capacity(text.len());
    let mut pending_space = false;
    for letter in text.nfkd() {
        if letter.is_whitespace() {
            if !name.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                name.push(' ');
                pending_space = false;
            }
            name.push(letter);
        }
    }
    name
}

#[must_use]
pub fn normalize_name(raw: &str) -> Option<String> {
    let raw = bounded(raw)?;
    if raw.is_ascii() {
        return normalize_name_ascii(raw);
    }
    let mut name = String::with_capacity(raw.len());
    let mut pending_space = false;
    let mut needs_nfkd_check = false;
    if unicode_normalization::is_nfkd_quick(raw.chars()) == unicode_normalization::IsNormalized::Yes
    {
        for letter in raw.chars() {
            push_normalized_char(&mut name, &mut pending_space, &mut needs_nfkd_check, letter);
        }
    } else {
        for letter in raw.nfkd() {
            push_normalized_char(&mut name, &mut pending_space, &mut needs_nfkd_check, letter);
        }
    }
    if needs_nfkd_check
        && unicode_normalization::is_nfkd_quick(name.chars())
            != unicode_normalization::IsNormalized::Yes
    {
        name = collapse_nfkd_whitespace(&name);
    }
    (!name.is_empty() && name.len() <= MAX_INPUT_BYTES).then_some(name)
}
