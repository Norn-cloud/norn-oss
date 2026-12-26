use std::collections::BTreeSet;

use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::is_combining_mark;

const FIELD_TOKENS: usize = 1_024;
const TOKEN_CHARS: usize = 64;
const SYMBOL_BYTES: usize = 4;
const TYPO_CHARS: usize = 5;
const STEM_CHARS: usize = 3;
const ARTICLE: &str = "ال";
const TATWEEL: char = '\u{0640}';

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Token {
    pub(crate) forms: BTreeSet<String>,
    pub(crate) start: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Quality {
    Typo,
    Prefix,
    Exact,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Term {
    forms: BTreeSet<String>,
    prefix: bool,
    typo: bool,
}

fn joins(symbol: char) -> bool {
    symbol.is_alphanumeric()
        || is_combining_mark(symbol)
        || matches!(symbol, TATWEEL | '\u{200c}' | '\u{200d}')
}

const fn fold(symbol: char) -> char {
    match symbol {
        'أ' | 'إ' | 'آ' | 'ٱ' => 'ا',
        'ى' => 'ي',
        'ة' => 'ه',
        '٠' | '۰' => '0',
        '١' | '۱' => '1',
        '٢' | '۲' => '2',
        '٣' | '۳' => '3',
        '٤' | '۴' => '4',
        '٥' | '۵' => '5',
        '٦' | '۶' => '6',
        '٧' | '۷' => '7',
        '٨' | '۸' => '8',
        '٩' | '۹' => '9',
        other => other,
    }
}

fn folded(word: &str) -> String {
    word.nfkd()
        .flat_map(char::to_lowercase)
        .filter(|symbol| !is_combining_mark(*symbol) && *symbol != TATWEEL)
        .map(fold)
        .filter(|symbol| symbol.is_alphanumeric())
        .take(TOKEN_CHARS)
        .collect()
}

fn forms(word: &str) -> BTreeSet<String> {
    let whole = folded(word);
    let stem = whole
        .strip_prefix(ARTICLE)
        .filter(|stem| stem.chars().count() >= STEM_CHARS)
        .map(str::to_owned);
    stem.into_iter()
        .chain((!whole.is_empty()).then_some(whole))
        .collect()
}

pub(crate) fn tokens(text: &str) -> Vec<Token> {
    let mut found = Vec::new();
    let mut open: Option<(usize, String)> = None;
    let ended = std::iter::once((text.len(), ' '));
    for (at, symbol) in text.char_indices().chain(ended) {
        if joins(symbol) {
            open.get_or_insert_with(|| (at, String::new()))
                .1
                .push(symbol);
        } else if let Some((start, word)) = open.take() {
            let forms = forms(&word);
            if !forms.is_empty() {
                found.push(Token { forms, start });
            }
            if found.len() == FIELD_TOKENS {
                break;
            }
        }
    }
    found
}

fn tolerates_typo(form: &str) -> bool {
    form.chars().count() >= TYPO_CHARS && !form.chars().any(char::is_numeric)
}

fn one_edit(left: &str, right: &str) -> bool {
    if left.len().abs_diff(right.len()) > SYMBOL_BYTES {
        return false;
    }
    let same = left
        .chars()
        .zip(right.chars())
        .take_while(|(left, right)| left == right)
        .count();
    let mut left = left.chars().skip(same).collect::<Vec<_>>();
    let mut right = right.chars().skip(same).collect::<Vec<_>>();
    while left.last().is_some() && left.last() == right.last() {
        left.pop();
        right.pop();
    }
    match (left.as_slice(), right.as_slice()) {
        ([], [_]) | ([_], [] | [_]) => true,
        ([first, second], [third, fourth]) => first == fourth && second == third,
        _ => false,
    }
}

impl Term {
    pub(crate) fn whole(token: Token) -> Self {
        Self {
            forms: token.forms,
            prefix: false,
            typo: false,
        }
    }

    pub(crate) const fn forms(&self) -> &BTreeSet<String> {
        &self.forms
    }

    pub(crate) const fn prefix(&self) -> bool {
        self.prefix
    }

    pub(crate) fn scans(&self) -> bool {
        self.typo && self.forms.iter().any(|form| tolerates_typo(form))
    }

    pub(crate) fn quality(&self, stored: &str) -> Option<Quality> {
        self.forms
            .iter()
            .filter_map(|form| {
                if form == stored {
                    Some(Quality::Exact)
                } else if self.prefix && stored.starts_with(form.as_str()) {
                    Some(Quality::Prefix)
                } else if self.typo
                    && tolerates_typo(form)
                    && !stored.chars().any(char::is_numeric)
                    && one_edit(form, stored)
                {
                    Some(Quality::Typo)
                } else {
                    None
                }
            })
            .max()
    }
}

#[must_use]
pub fn search_terms(text: &str) -> Vec<Term> {
    let mut terms = tokens(text)
        .into_iter()
        .map(|token| Term {
            forms: token.forms,
            prefix: false,
            typo: true,
        })
        .collect::<Vec<_>>();
    if text.chars().next_back().is_some_and(joins)
        && let Some(last) = terms.last_mut()
    {
        last.prefix = true;
    }
    terms
}

#[must_use]
pub fn search_words(text: &str) -> Vec<String> {
    tokens(text)
        .into_iter()
        .filter_map(|token| {
            token
                .forms
                .into_iter()
                .min_by_key(|form| form.chars().count())
        })
        .collect()
}
