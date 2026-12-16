#![doc = " `Op::Tally`: count the items of a list that pass an optional single-field"]
#![doc = " filter, or compare their exact sum with an outer scalar."]
#![doc = ""]
#![doc = " Contract shared by [`analyze`] and [`evaluate`]:"]
#![doc = " - The list operand is a list of at most `hard_collection_max_items` items."]
#![doc = "   A filter projects one non-optional scalar record member of each item by"]
#![doc = "   reference and compares it with a non-optional outer scalar: numbers of"]
#![doc = "   one unit, dates, instants and durations under every comparison; bools,"]
#![doc = "   texts, enums and currencies under equality only."]
#![doc = " - `Count` returns `Int` in `0..=max_len` into a binding declared `Int`."]
#![doc = " - `SumCompare` returns `Bool` into a binding declared `Bool`."]
#![doc = " - `SumCompare` sums one numeric term per passing item, a named record"]
#![doc = "   member or the item itself, exactly at the term's fixed scale with no"]
#![doc = "   rounding or narrowing, and compares the total with a numeric outer scalar"]
#![doc = "   of the same unit across scales. An empty sum is exact zero."]
#![doc = " - Every term fits: at most `10_000` terms of magnitude at most `2^96 - 1`"]
#![doc = "   stay inside `i128`, so a tally never traps."]
#![doc = " - Fuel is precharged once through the binding's static cost: `max_len`"]
#![doc = "   times one unit per item, plus the filter's operand weights when present,"]
#![doc = "   plus one unit per summed term."]
#![doc = " - Admission refuses non-list operands, non-record items under a field"]
#![doc = "   projection, missing members, incomparable or non-numeric operands, unit"]
#![doc = "   mismatches and a measure operand that disagrees with its measure. The"]
#![doc = "   evaluator treats any of these at run time as a broken admission"]
#![doc = "   invariant."]

use std::cmp::Ordering;

use norn_ir::ValueLimits;
use norn_ir::v2::core::{BinOp, TallyFilter, TallyMeasure};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::row::RowComparison;
use norn_ir::v2::ty::CoreType;

use crate::abs::{Abs, Fault};
use crate::compiled::{CompiledTallyFilter, CompiledTallyMeasure};
use crate::num::{self, MAX_MANTISSA, Num};
use crate::ops::{self, Traps};
use crate::value::Value;

const MAX_ITEMS: u32 = ValueLimits::DEFAULT.hard_collection_max_items;

const _: () = assert!(
    MAX_ITEMS == 10_000 && 10_000_i128.checked_mul(MAX_MANTISSA).is_some(),
    "an exact tally sum must fit in i128"
);

#[doc = " The outer scalar a measure compares against, if any."]
pub(crate) const fn measure_rhs(measure: &TallyMeasure) -> Option<ValueId> {
    match measure {
        TallyMeasure::Count {} => None,
        TallyMeasure::SumCompare { rhs, .. } => Some(*rhs),
    }
}

const fn comparison(cmp: RowComparison) -> BinOp {
    match cmp {
        RowComparison::Equal => BinOp::Eq,
        RowComparison::NotEqual => BinOp::Ne,
        RowComparison::Less => BinOp::Lt,
        RowComparison::LessOrEqual => BinOp::Le,
        RowComparison::Greater => BinOp::Gt,
        RowComparison::GreaterOrEqual => BinOp::Ge,
    }
}

fn holds(cmp: RowComparison, order: Ordering) -> bool {
    match cmp {
        RowComparison::Equal => order == Ordering::Equal,
        RowComparison::NotEqual => order != Ordering::Equal,
        RowComparison::Less => order == Ordering::Less,
        RowComparison::LessOrEqual => order != Ordering::Greater,
        RowComparison::Greater => order == Ordering::Greater,
        RowComparison::GreaterOrEqual => order != Ordering::Less,
    }
}

fn comparable(cmp: RowComparison, lhs: &Abs, rhs: &Abs) -> Result<(), String> {
    let equality = matches!(cmp, RowComparison::Equal | RowComparison::NotEqual);
    let ok = match (lhs, rhs) {
        (lhs, rhs) if lhs.interval().is_some() && rhs.interval().is_some() => {
            lhs.unit() == rhs.unit()
        }
        (Abs::Date { .. }, Abs::Date { .. })
        | (Abs::Instant, Abs::Instant)
        | (Abs::Duration, Abs::Duration) => true,
        (Abs::Bool, Abs::Bool)
        | (Abs::Text { .. }, Abs::Text { .. })
        | (Abs::Enum(_), Abs::Enum(_))
        | (Abs::Currency, Abs::Currency) => equality,
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err(format!("tally cannot compare {lhs:?} {cmp:?} {rhs:?}"))
    }
}

fn member<'a>(elem: &'a Abs, field: &str) -> Result<&'a Abs, String> {
    let Abs::Record(members) = elem else {
        return Err(format!(
            "tally projects {field} from non-record items {elem:?}"
        ));
    };
    members
        .get(field)
        .ok_or_else(|| format!("tally items have no member {field}"))
}

#[doc = " The abstraction of a tally and its fuel beyond the binding's own."]
pub(crate) fn analyze(
    out: &CoreType,
    list: &Abs,
    filter: Option<(&TallyFilter, &Abs)>,
    (measure, measure_rhs): (&TallyMeasure, Option<&Abs>),
    traps: &mut Traps,
) -> Result<(Abs, u64), String> {
    let Abs::List { max_len, elem } = list else {
        return Err(format!("tally requires a list, got {list:?}"));
    };
    if *max_len > MAX_ITEMS {
        return Err(format!(
            "tally list length {max_len} exceeds the hard limit {MAX_ITEMS}"
        ));
    }
    let mut per_item = 1_u64;
    if let Some((filter, rhs)) = filter {
        let lhs = member(elem, &filter.field)?;
        comparable(filter.cmp, lhs, rhs)?;
        let (_, weight) = ops::binary(comparison(filter.cmp), lhs, rhs, traps)?;
        per_item = per_item.saturating_add(weight);
    }
    let abs = match (measure, measure_rhs) {
        (TallyMeasure::Count {}, None) if matches!(out, CoreType::Int(_)) => Abs::Int {
            lo: 0,
            hi: i64::from(*max_len),
        },
        (TallyMeasure::SumCompare { field, cmp, .. }, Some(rhs)) if *out == CoreType::Bool => {
            let term = match field {
                Some(field) => member(elem, field)?,
                None => elem,
            };
            if term.interval().is_none() || rhs.interval().is_none() {
                return Err(format!(
                    "tally sums numbers against a number, got {term:?} and {rhs:?}"
                ));
            }
            comparable(*cmp, term, rhs)?;
            ops::binary(comparison(*cmp), term, rhs, traps)?;
            per_item = per_item.saturating_add(1);
            Abs::Bool
        }
        (TallyMeasure::Count {}, None) | (TallyMeasure::SumCompare { .. }, Some(_)) => {
            return Err(format!(
                "tally {measure:?} cannot bind a declared {out:?} result"
            ));
        }
        (TallyMeasure::Count {}, Some(_)) | (TallyMeasure::SumCompare { .. }, None) => {
            return Err("tally measure operand disagrees with its measure".into());
        }
    };
    Ok((abs, u64::from(*max_len).saturating_mul(per_item)))
}

fn project<'a>(item: &'a Value, field: &str) -> Result<&'a Value, Fault> {
    let Value::Record(fields) = item else {
        return Err(Fault::Shape);
    };
    fields.get(field).ok_or(Fault::Shape)
}

fn passes(item: &Value, filter: Option<(&CompiledTallyFilter, &Value)>) -> Result<bool, Fault> {
    let Some((filter, rhs)) = filter else {
        return Ok(true);
    };
    let order = project(item, &filter.field)?
        .compare(rhs)
        .ok_or(Fault::Shape)?;
    Ok(holds(filter.cmp, order))
}

#[doc = " The tally of `list`, borrowing every item and projected member."]
pub(crate) fn evaluate(
    list: &Value,
    filter: Option<(&CompiledTallyFilter, &Value)>,
    (measure, measure_rhs): (&CompiledTallyMeasure, Option<&Value>),
) -> Result<Value, Fault> {
    let Value::List(items) = list else {
        return Err(Fault::Shape);
    };
    if !u32::try_from(items.len()).is_ok_and(|len| len <= MAX_ITEMS) {
        return Err(Fault::Shape);
    }
    match (measure, measure_rhs) {
        (CompiledTallyMeasure::Count, None) => {
            let mut count = 0_i64;
            for item in items {
                if passes(item, filter)? {
                    count = count.checked_add(1).ok_or(Fault::Shape)?;
                }
            }
            Ok(Value::Int(count))
        }
        (CompiledTallyMeasure::SumCompare { field, cmp, .. }, Some(rhs)) => {
            let bound = rhs.num().ok_or(Fault::Shape)?;
            let mut total = 0_i128;
            let mut scale: Option<u8> = None;
            for item in items {
                if !passes(item, filter)? {
                    continue;
                }
                let term = match field {
                    Some(field) => project(item, field)?,
                    None => item,
                };
                let term = term.num().ok_or(Fault::Shape)?;
                if *scale.get_or_insert(term.s) != term.s {
                    return Err(Fault::Shape);
                }
                total = total.checked_add(term.m).ok_or(Fault::Shape)?;
            }
            let sum = Num {
                m: total,
                s: scale.unwrap_or(0),
            };
            let order = num::compare(sum, bound).ok_or(Fault::Shape)?;
            Ok(Value::Bool(holds(*cmp, order)))
        }
        (CompiledTallyMeasure::Count, Some(_))
        | (CompiledTallyMeasure::SumCompare { .. }, None) => Err(Fault::Shape),
    }
}
