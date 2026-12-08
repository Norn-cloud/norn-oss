//! Match-table patterns: typing, matching, pairwise overlap and a sound
//! exhaustiveness check over scrutinee abstractions.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use norn_ir::v2::matching::{MatchTable, Pat};
use norn_ir::v2::ty::{CoreType, IntRange};

use crate::abs::Abs;
use crate::num::{self, Num};
use crate::value::Value;

fn dec_interval(scale: u8, lo: &str, hi: &str) -> Option<(Num, Num)> {
    if scale > num::MAX_SCALE {
        return None;
    }
    let lo = num::parse_at(lo, scale)?;
    let hi = num::parse_at(hi, scale)?;
    (lo <= hi).then_some((Num { m: lo, s: scale }, Num { m: hi, s: scale }))
}

/// Whether `pat` is well-typed for a column of type `col`.
pub(crate) fn typed(pat: &Pat, col: &CoreType) -> bool {
    match (pat, col) {
        (Pat::Wild, _)
        | (Pat::Bool { .. }, CoreType::Bool)
        | (Pat::None, CoreType::Option { .. })
        | (Pat::EnumIn { .. }, CoreType::Enum { .. })
        | (Pat::TextIn { .. }, CoreType::Text { .. } | CoreType::Currency) => true,
        (Pat::IntRange(range), CoreType::Int(_)) => range.lo <= range.hi,
        (Pat::DecInterval { scale, lo, hi }, CoreType::Decimal(_) | CoreType::Quantity(_)) => {
            dec_interval(*scale, lo.as_str(), hi.as_str()).is_some()
        }
        (Pat::Some { inner }, CoreType::Option { inner: col }) => typed(inner, col),
        _ => false,
    }
}

/// Whether `value` matches `pat`.
pub(crate) fn matches(pat: &Pat, value: &Value) -> bool {
    match (pat, value) {
        (Pat::Wild, _) | (Pat::None, Value::None) => true,
        (Pat::Bool { value: want }, Value::Bool(got)) => want == got,
        (Pat::IntRange(range), Value::Int(n)) => (range.lo..=range.hi).contains(n),
        (Pat::DecInterval { scale, lo, hi }, value) => {
            match (dec_interval(*scale, lo.as_str(), hi.as_str()), value.num()) {
                (Some((lo, hi)), Some(got)) => {
                    matches!(
                        num::compare(lo, got),
                        Some(Ordering::Less | Ordering::Equal)
                    ) && matches!(
                        num::compare(got, hi),
                        Some(Ordering::Less | Ordering::Equal)
                    )
                }
                _ => false,
            }
        }
        (Pat::EnumIn { values } | Pat::TextIn { values }, Value::Text(text)) => {
            values.contains(text)
        }
        (Pat::Some { inner }, Value::Some(value)) => matches(inner, value),
        _ => false,
    }
}

fn ranges_meet(a: IntRange, b: IntRange) -> bool {
    a.lo <= b.hi && b.lo <= a.hi
}

/// Whether some value matches both patterns (conservatively `true`).
pub(crate) fn overlap(a: &Pat, b: &Pat) -> bool {
    match (a, b) {
        (Pat::Bool { value }, Pat::Bool { value: other }) => value == other,
        (Pat::IntRange(a), Pat::IntRange(b)) => ranges_meet(*a, *b),
        (
            Pat::DecInterval { scale, lo, hi },
            Pat::DecInterval {
                scale: scale2,
                lo: lo2,
                hi: hi2,
            },
        ) => match (
            dec_interval(*scale, lo.as_str(), hi.as_str()),
            dec_interval(*scale2, lo2.as_str(), hi2.as_str()),
        ) {
            (Some((lo, hi)), Some((lo2, hi2))) => {
                num::compare(lo, hi2).is_none_or(|ord| ord != Ordering::Greater)
                    && num::compare(lo2, hi).is_none_or(|ord| ord != Ordering::Greater)
            }
            _ => true,
        },
        (Pat::EnumIn { values }, Pat::EnumIn { values: other })
        | (Pat::TextIn { values }, Pat::TextIn { values: other }) => !values.is_disjoint(other),
        (Pat::None, Pat::Some { .. }) | (Pat::Some { .. }, Pat::None) => false,
        (Pat::Some { inner }, Pat::Some { inner: other }) => overlap(inner, other),
        _ => true,
    }
}

/// Whether `pat` alone matches every value `abs` admits.
fn covers(pat: &Pat, abs: &Abs) -> bool {
    match (pat, abs) {
        (Pat::Wild, _) => true,
        (Pat::IntRange(range), Abs::Int { lo, hi }) => range.lo <= *lo && *hi <= range.hi,
        (Pat::DecInterval { scale, lo, hi }, abs) => {
            match (
                dec_interval(*scale, lo.as_str(), hi.as_str()),
                abs.interval(),
            ) {
                (Some((lo, hi)), Some((min, max))) => {
                    matches!(
                        num::compare(lo, min),
                        Some(Ordering::Less | Ordering::Equal)
                    ) && matches!(
                        num::compare(max, hi),
                        Some(Ordering::Less | Ordering::Equal)
                    )
                }
                _ => false,
            }
        }
        (Pat::EnumIn { values }, Abs::Enum(admitted)) => admitted.is_subset(values),
        (
            Pat::Some { inner },
            Abs::Opt {
                may_none: false,
                inner: abs,
            },
        ) => covers(inner, abs),
        _ => false,
    }
}

/// Whether the union of `pats` matches every value `abs` admits.
fn column_covered(pats: &[&Pat], abs: &Abs) -> bool {
    if pats.iter().any(|pat| covers(pat, abs)) {
        return true;
    }
    match abs {
        Abs::Bool => [true, false]
            .iter()
            .all(|want| pats.iter().any(|pat| **pat == Pat::Bool { value: *want })),
        Abs::Int { lo, hi } => {
            let mut ranges: Vec<IntRange> = pats
                .iter()
                .filter_map(|pat| {
                    if let Pat::IntRange(range) = pat {
                        Some(*range)
                    } else {
                        None
                    }
                })
                .collect();
            ranges.sort_unstable();
            let mut next = *lo;
            for range in ranges {
                if range.lo > next {
                    return false;
                }
                if range.hi >= *hi {
                    return true;
                }
                next = next.max(range.hi.saturating_add(1));
            }
            false
        }
        Abs::Enum(admitted) => {
            let mut seen = BTreeSet::new();
            for pat in pats {
                if let Pat::EnumIn { values } = pat {
                    seen.extend(values.iter());
                }
            }
            admitted.iter().all(|value| seen.contains(value))
        }
        Abs::Opt { may_none, inner } => {
            let none = !*may_none || pats.iter().any(|pat| **pat == Pat::None);
            let somes: Vec<&Pat> = pats
                .iter()
                .filter_map(|pat| {
                    if let Pat::Some { inner } = pat {
                        Some(&**inner)
                    } else {
                        None
                    }
                })
                .collect();
            none && column_covered(&somes, inner)
        }
        Abs::Dec { .. }
        | Abs::Currency
        | Abs::Text { .. }
        | Abs::Instant
        | Abs::Date { .. }
        | Abs::Duration
        | Abs::List { .. }
        | Abs::Record(_)
        | Abs::Json => false,
    }
}

/// Whether some unguarded arm matches every scrutinee: a single column by the
/// union of its arms, several columns by one arm covering all of them.
pub(crate) fn exhaustive(table: &MatchTable, scrutinees: &[Abs]) -> bool {
    let unguarded: Vec<&[Pat]> = table
        .arms
        .iter()
        .filter(|arm| arm.guard.is_none())
        .map(|arm| arm.pats.as_slice())
        .collect();
    if let [abs] = scrutinees {
        let column: Vec<&Pat> = unguarded.iter().filter_map(|pats| pats.first()).collect();
        return column_covered(&column, abs);
    }
    unguarded.iter().any(|pats| {
        pats.len() == scrutinees.len()
            && pats
                .iter()
                .zip(scrutinees)
                .all(|(pat, abs)| covers(pat, abs))
    })
}
