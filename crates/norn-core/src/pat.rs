#![doc = " Match-table patterns at run time, and the scrutinee refinement admission"]
#![doc = " hands to the match authority."]
#![doc = ""]
#![doc = " Typing, exhaustiveness and `unique` disjointness are decided by"]
#![doc = " `norn-match` alone ([`norn_match::analyze_match`]), so admission and the"]
#![doc = " decision DAG never disagree; this module only matches one value against"]
#![doc = " one pattern for the source-order evaluator."]

use std::cmp::Ordering;
use std::collections::BTreeSet;

use norn_ir::v2::matching::{MatchTable, Pat};
use norn_ir::v2::ty::{CoreType, DecimalTy};

use crate::abs::Abs;
use crate::num::{self, Num};
use crate::value::Value;

#[doc = " A match-table pattern with decimal interval bounds pre-parsed once at"]
#[doc = " admission."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompiledPat {
    Wild,
    Bool(bool),
    IntRange { lo: i64, hi: i64 },
    DecInterval(Option<(Num, Num)>),
    TextIn(BTreeSet<String>),
    None,
    Some(Box<CompiledPat>),
}

fn dec_interval(scale: u8, lo: &str, hi: &str) -> Option<(Num, Num)> {
    if scale > num::MAX_SCALE {
        return None;
    }
    let lo = num::parse_at(lo, scale)?;
    let hi = num::parse_at(hi, scale)?;
    (lo <= hi).then_some((Num { m: lo, s: scale }, Num { m: hi, s: scale }))
}

impl CompiledPat {
    #[doc = " Pre-parse `pat` once at admission."]
    pub(crate) fn compile(pat: &Pat) -> Self {
        match pat {
            Pat::Wild => Self::Wild,
            Pat::Bool { value } => Self::Bool(*value),
            Pat::IntRange(range) => Self::IntRange {
                lo: range.lo,
                hi: range.hi,
            },
            Pat::DecInterval { scale, lo, hi } => {
                Self::DecInterval(dec_interval(*scale, lo.as_str(), hi.as_str()))
            }
            Pat::EnumIn { values } | Pat::TextIn { values } => Self::TextIn(values.clone()),
            Pat::None => Self::None,
            Pat::Some { inner } => Self::Some(Box::new(Self::compile(inner))),
        }
    }

    #[doc = " Whether `value` matches this pre-compiled pattern."]
    pub(crate) fn matches(&self, value: &Value) -> bool {
        match (self, value) {
            (Self::Wild, _) | (Self::None, Value::None) => true,
            (Self::Bool(want), Value::Bool(got)) => want == got,
            (Self::IntRange { lo, hi }, Value::Int(n)) => (lo..=hi).contains(&n),
            (Self::DecInterval(Some((lo, hi))), value) => {
                let Some(got) = value.num() else {
                    return false;
                };
                if lo.s == got.s && hi.s == got.s {
                    (lo.m..=hi.m).contains(&got.m)
                } else {
                    matches!(
                        num::compare(*lo, got),
                        Some(Ordering::Less | Ordering::Equal)
                    ) && matches!(
                        num::compare(got, *hi),
                        Some(Ordering::Less | Ordering::Equal)
                    )
                }
            }
            (Self::TextIn(values), Value::Text(text)) => values.contains(text),
            (Self::Some(inner), Value::Some(value)) => inner.matches(value),
            _ => false,
        }
    }
}

fn narrow_decimal(ty: &mut DecimalTy, scale: u8, lo: i128, hi: i128) {
    if ty.scale == scale {
        ty.lo = norn_match::decimal::format_units(lo, scale);
        ty.hi = norn_match::decimal::format_units(hi, scale);
    }
}

#[doc = " `table` with each numeric column refined to the range its scrutinee"]
#[doc = " abstraction admits, so coverage and disjointness are decided over the"]
#[doc = " values that can reach the match. Patterns are untouched: the authority"]
#[doc = " clips numeric patterns to the column."]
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
