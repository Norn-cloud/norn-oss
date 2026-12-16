use super::profiler::{ColumnProfile, TableProfile, count};
use super::relations::LinkDraft;
use super::snake;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const PII_TOKENS: [&str; 10] = [
    "email",
    "phone",
    "mobile",
    "msisdn",
    "ssn",
    "passport",
    "iban",
    "dob",
    "birthdate",
    "birthday",
];
const PII_PHRASES: [&str; 5] = [
    "date_of_birth",
    "birth_date",
    "national_id",
    "tax_id",
    "card_number",
];
const COMMERCIAL_TOKENS: [&str; 11] = [
    "salary",
    "salaries",
    "wage",
    "wages",
    "cost",
    "costs",
    "margin",
    "commission",
    "compensation",
    "bonus",
    "payroll",
];

type Detector = (&'static str, fn(&str) -> bool);

const VALUE_DETECTORS: [Detector; 5] = [
    ("email", is_email),
    ("iban", is_iban),
    ("payment_card", is_card),
    ("national_id", is_national_id),
    ("phone", is_phone),
];

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MarkingProposal {
    pub dataset: String,
    pub column: String,
    pub marking: String,
    pub category: &'static str,
    pub detector: &'static str,
    pub matched_rows: u32,
    pub reason: String,
    #[serde(skip)]
    pub source: (usize, usize),
}

fn is_email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !value.chars().any(char::is_whitespace)
        && !domain.contains('@')
        && domain.split('.').count() >= 2
        && domain.split('.').all(|label| !label.is_empty())
        && domain
            .rsplit('.')
            .next()
            .is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|ch| ch.is_ascii_alphabetic()))
}

fn dotted_quad(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

fn iso_date(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    parts.iter().map(|p| p.len()).eq([4, 2, 2])
        && parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit()))
}

fn is_phone(value: &str) -> bool {
    if dotted_quad(value)
        || iso_date(value)
        || super::exact::parse_dec(value).is_some() && !value.starts_with('+')
    {
        return false;
    }
    let digits = value.chars().filter(char::is_ascii_digit).count();
    value
        .chars()
        .all(|ch| ch.is_ascii_digit() || matches!(ch, '+' | '-' | '(' | ')' | ' ' | '.'))
        && matches!(value.rfind('+'), None | Some(0))
        && (7..=15).contains(&digits)
        && (value.starts_with('+') || value.contains([' ', '-', '(', ')', '.']))
}

fn luhn(digits: &[u32]) -> bool {
    if digits.iter().all(|digit| *digit == 0) {
        return false;
    }
    let sum = digits
        .iter()
        .rev()
        .enumerate()
        .fold(0_u32, |sum, (index, digit)| {
            let doubled = if index.checked_rem(2) == Some(1) {
                digit.saturating_mul(2)
            } else {
                *digit
            };
            let folded = if doubled > 9 {
                doubled.saturating_sub(9)
            } else {
                doubled
            };
            sum.saturating_add(folded)
        });
    sum.checked_rem(10) == Some(0)
}

fn is_card(value: &str) -> bool {
    let digits: Option<Vec<u32>> = value
        .chars()
        .filter(|ch| !matches!(ch, ' ' | '-'))
        .map(|ch| ch.to_digit(10))
        .collect();
    digits.is_some_and(|digits| (13..=19).contains(&digits.len()) && luhn(&digits))
}

fn is_iban(value: &str) -> bool {
    let chars: Vec<char> = value
        .chars()
        .filter(|ch| *ch != ' ')
        .map(|ch| ch.to_ascii_uppercase())
        .collect();
    let shape = (15..=34).contains(&chars.len())
        && chars.iter().take(2).all(char::is_ascii_uppercase)
        && chars.iter().skip(2).take(2).all(char::is_ascii_digit)
        && chars.iter().all(char::is_ascii_alphanumeric);
    shape
        && chars
            .iter()
            .skip(4)
            .chain(chars.iter().take(4))
            .try_fold(0_u32, |rem, ch| {
                let value = ch.to_digit(36)?;
                let shift = if value < 10 { 10 } else { 100 };
                rem.checked_mul(shift)?.checked_add(value)?.checked_rem(97)
            })
            == Some(1)
}

fn is_national_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 11
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 3 | 6) {
                *byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        })
}

fn by_value(column: &ColumnProfile) -> Option<(&'static str, u32)> {
    VALUE_DETECTORS
        .iter()
        .map(|(name, test)| {
            let matched = count(column.values.iter().flatten().filter(|v| test(v)).count());
            (*name, matched)
        })
        .find(|(_, matched)| *matched > 0)
}

fn by_name(column: &ColumnProfile) -> Option<(&'static str, &'static str, String)> {
    let native = snake(&column.name);
    let tokens: BTreeSet<&str> = native.split('_').collect();
    if let Some(token) = PII_TOKENS.iter().find(|token| tokens.contains(*token)) {
        return Some(("pii", "name", (*token).to_owned()));
    }
    if let Some(phrase) = PII_PHRASES.iter().find(|phrase| native.contains(*phrase)) {
        return Some(("pii", "name", (*phrase).to_owned()));
    }
    COMMERCIAL_TOKENS
        .iter()
        .find(|token| column.kind.numeric() && tokens.contains(*token))
        .map(|token| ("commercial", "name", (*token).to_owned()))
}

pub(super) fn detect(
    namespace: &str,
    tables: &[TableProfile],
    links: &[LinkDraft],
) -> Vec<MarkingProposal> {
    let mut proposals = Vec::new();
    for (table_index, table) in tables.iter().enumerate() {
        for (column_index, column) in table.columns.iter().enumerate() {
            let (category, detector, matched_rows, reason) =
                if let Some((detector, matched)) = by_value(column) {
                    let reason = format!(
                        "{matched} of {} sampled values match the {detector} pattern",
                        column.present_rows
                    );
                    ("pii", detector, matched, reason)
                } else if let Some((category, detector, token)) = by_name(column) {
                    let reason = format!("column name contains {token:?}");
                    (category, detector, column.present_rows, reason)
                } else {
                    continue;
                };
            proposals.push(MarkingProposal {
                dataset: table.dataset.clone(),
                column: column.name.clone(),
                marking: format!("{namespace}.{category}"),
                category,
                detector,
                matched_rows,
                reason,
                source: (table_index, column_index),
            });
        }
    }
    let mut neighbors = BTreeMap::<_, BTreeSet<_>>::new();
    for link in links {
        let Some(target) = tables.get(link.target_index) else {
            continue;
        };
        for (&index, name) in link.source_columns.iter().zip(&link.target_columns) {
            let Some(other) = target.column(name) else {
                continue;
            };
            let a = (link.source.0, index);
            let b = (link.target_index, other);
            neighbors.entry(a).or_default().insert(b);
            neighbors.entry(b).or_default().insert(a);
        }
    }
    let mut pii: BTreeSet<_> = proposals
        .iter()
        .filter(|m| m.category == "pii")
        .map(|m| m.source)
        .collect();
    let mut pending: Vec<_> = pii.iter().copied().collect();
    while let Some(node) = pending.pop() {
        for &peer in neighbors.get(&node).into_iter().flatten() {
            if pii.insert(peer) {
                pending.push(peer);
            }
        }
    }
    proposals.retain(|m| m.category == "pii" || !pii.contains(&m.source));
    for marking in &proposals {
        pii.remove(&marking.source);
    }
    for source in pii {
        let Some(table) = tables.get(source.0) else {
            continue;
        };
        let Some(column) = table.columns.get(source.1) else {
            continue;
        };
        proposals.push(MarkingProposal {
            dataset: table.dataset.clone(),
            column: column.name.clone(),
            marking: format!("{namespace}.pii"),
            category: "pii",
            detector: "linked_key",
            matched_rows: 0,
            reason: "a related key has a sensitivity proposal".into(),
            source,
        });
    }
    proposals.sort_by_key(|m| m.source);
    proposals
}
