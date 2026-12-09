//! Match-table patterns at run time, and the scrutinee refinement admission
//! hands to the match authority.
//!
//! Typing, exhaustiveness and `unique` disjointness are decided by
//! `norn-match` alone ([`norn_match::analyze_match`]), so admission and the
//! decision DAG never disagree; this module only matches one value against
//! one pattern for the source-order evaluator.

use std::cmp::Ordering;

use norn_ir::v2::matching::{MatchTable, Pat};
use norn_ir::v2::ty::{CoreType, DecimalTy};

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

fn narrow_decimal(ty: &mut DecimalTy, scale: u8, lo: i128, hi: i128) {
    if ty.scale == scale {
        ty.lo = norn_match::decimal::format_units(lo, scale);
        ty.hi = norn_match::decimal::format_units(hi, scale);
    }
}

/// `table` with each numeric column refined to the range its scrutinee
/// abstraction admits, so coverage and disjointness are decided over the
/// values that can reach the match. Patterns are untouched: the authority
/// clips numeric patterns to the column.
pub(crate) fn narrowed(table: &MatchTable, scrutinees: &[Abs]) -> MatchTable {
    let mut out = table.clone();
    for (ty, abs) in out.columns.iter_mut().zip(scrutinees) {
        match (ty, abs) {
            (CoreType::Int(range), Abs::Int { lo, hi }) => {
                range.lo = range.lo.max(*lo);
                range.hi = range.hi.min(*hi);
            }
            (CoreType::Decimal(decimal), Abs::Dec { scale, lo, hi, .. }) => {
                narrow_decimal(decimal, *scale, *lo, *hi);
            }
            (CoreType::Quantity(quantity), Abs::Dec { scale, lo, hi, .. }) => {
                narrow_decimal(&mut quantity.amount, *scale, *lo, *hi);
            }
            _ => {}
        }
    }
    out
}
