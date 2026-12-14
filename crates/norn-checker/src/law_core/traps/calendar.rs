//! Non-overflow proof for [`Op::AddSeconds`] trap sites in governing `LawIR`
//! Core programs.
//!
//! `norn-core` tracks `Abs::Instant` without interval bounds, so every
//! [`Op::AddSeconds`] carries a `TrapKind::DateOverflow` trap site. This
//! helper admits that site only when both:
//! 1. the base instant is statically bounded to a valid UTC civil date (e.g.
//!    [`Op::ResolveLocalTimestamp`] in `"UTC"` with a fixed valid
//!    `YYYY-MM-DDT` prefix, or a chain of proven-safe shifts/branches), and
//! 2. the second offset has a statically proven closed integer interval (from
//!    constants, conditional/match branches, `DaysBetween`, or checked
//!    arithmetic over proven bounds — never from unproven row/setting/param
//!    reads),
//!
//! and the shifted nanosecond interval stays strictly within
//! `0001-01-01T00:00:00Z..=9999-12-31T23:59:59.999999999Z`.

use norn_core::Date;
use norn_expr::temporal::DstPolicy;
use norn_ir::calendar::days_from_civil;
use norn_ir::v2::core::{BinOp, CoreProgram, Literal, Op, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

use super::{LawValueIndex, const_text};

const MAX_DEPTH: u8 = 12;
const DATE_PREFIX_BYTES: usize = 11;
const NANOS_PER_SEC: i128 = 1_000_000_000;
const SECS_PER_DAY: i128 = 86_400;
const INSTANT_MIN: i128 = -62_135_596_800_000_000_000;
const INSTANT_MAX: i128 = 253_402_300_799_999_999_999;
const DAYS_BETWEEN_MIN: i64 = -3_652_058;
const DAYS_BETWEEN_MAX: i64 = 3_652_058;

enum TextPrefix {
    Exact(String),
    Prefix(String),
}

fn cap_prefix(text: String) -> Option<TextPrefix> {
    if text.len() >= DATE_PREFIX_BYTES {
        Some(TextPrefix::Prefix(
            text.get(..DATE_PREFIX_BYTES)?.to_owned(),
        ))
    } else {
        Some(TextPrefix::Prefix(text))
    }
}

fn known_text_prefix(id: ValueId, index: &LawValueIndex<'_>, depth: u8) -> Option<TextPrefix> {
    if depth >= MAX_DEPTH {
        return None;
    }
    let binding = index.bindings.get(&id).copied()?;
    let next = depth.saturating_add(1);
    match &binding.op {
        Op::Const {
            value: Literal::Text(text),
        } => {
            if text.len() >= DATE_PREFIX_BYTES {
                Some(TextPrefix::Prefix(
                    text.get(..DATE_PREFIX_BYTES)?.to_owned(),
                ))
            } else {
                Some(TextPrefix::Exact(text.clone()))
            }
        }
        Op::Bin {
            fun: BinOp::Add,
            lhs,
            rhs,
        } if matches!(binding.ty, CoreType::Text { .. }) => {
            match known_text_prefix(*lhs, index, next)? {
                TextPrefix::Prefix(head) => Some(TextPrefix::Prefix(head)),
                TextPrefix::Exact(mut left) => match known_text_prefix(*rhs, index, next)? {
                    TextPrefix::Exact(tail) => {
                        left.push_str(&tail);
                        if left.len() >= DATE_PREFIX_BYTES {
                            cap_prefix(left)
                        } else {
                            Some(TextPrefix::Exact(left))
                        }
                    }
                    TextPrefix::Prefix(tail) => {
                        left.push_str(&tail);
                        cap_prefix(left)
                    }
                },
            }
        }
        Op::Take { text, count } => {
            if usize::try_from(*count).ok()? < DATE_PREFIX_BYTES {
                return None;
            }
            let head = match known_text_prefix(*text, index, next)? {
                TextPrefix::Exact(val) | TextPrefix::Prefix(val) => val,
            };
            if head.len() >= DATE_PREFIX_BYTES && head.is_ascii() {
                cap_prefix(head)
            } else {
                None
            }
        }
        Op::Unwrap { value } | Op::Declassify { value, .. } | Op::Endorse { value, .. } => {
            known_text_prefix(*value, index, next)
        }
        Op::Const { .. }
        | Op::Param { .. }
        | Op::Read { .. }
        | Op::Exists { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
        | Op::DateAddMonths { .. }
        | Op::IntervalsOverlap { .. }
        | Op::StartsWith { .. }
        | Op::Tokens { .. }
        | Op::DaysBetween { .. }
        | Op::SecondsBetween { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::ListConcat { .. }
        | Op::ScaledBinary { .. }
        | Op::Tally { .. }
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::ReadSetting { .. } => None,
    }
}

fn fixed_local_date(id: ValueId, index: &LawValueIndex<'_>) -> Option<Date> {
    let prefix = match known_text_prefix(id, index, 0)? {
        TextPrefix::Exact(text) | TextPrefix::Prefix(text) => text,
    };
    let bytes = prefix.as_bytes();
    if bytes.len() < DATE_PREFIX_BYTES || bytes.get(10) != Some(&b'T') {
        return None;
    }
    Date::parse(prefix.get(..10)?)
}

fn utc_date_instant_bounds(date: Date) -> Option<(i128, i128)> {
    let days = days_from_civil(
        i64::from(date.year()),
        u32::from(date.month()),
        u32::from(date.day()),
    )?;
    let start_sec = i128::from(days).checked_mul(SECS_PER_DAY)?;
    let lo = start_sec.checked_mul(NANOS_PER_SEC)?;
    let hi = start_sec
        .checked_add(SECS_PER_DAY)?
        .checked_mul(NANOS_PER_SEC)?
        .checked_sub(1)?;
    (INSTANT_MIN <= lo && hi <= INSTANT_MAX).then_some((lo, hi))
}

fn shift_instant_bounds(
    (inst_lo, inst_hi): (i128, i128),
    (sec_lo, sec_hi): (i64, i64),
) -> Option<(i128, i128)> {
    let min_delta = i128::from(sec_lo).checked_mul(NANOS_PER_SEC)?;
    let max_delta = i128::from(sec_hi).checked_mul(NANOS_PER_SEC)?;
    let lo = inst_lo.checked_add(min_delta)?;
    let hi = inst_hi.checked_add(max_delta)?;
    (INSTANT_MIN <= lo && hi <= INSTANT_MAX).then_some((lo, hi))
}

fn instant_bounds(
    id: ValueId,
    program: &CoreProgram,
    index: &LawValueIndex<'_>,
    depth: u8,
) -> Option<(i128, i128)> {
    if depth >= MAX_DEPTH {
        return None;
    }
    let binding = index.bindings.get(&id).copied()?;
    let next = depth.saturating_add(1);
    match &binding.op {
        Op::ResolveLocalTimestamp {
            local,
            zone,
            policy,
        } => {
            if const_text(*zone, &index.bindings) != Some("UTC") {
                return None;
            }
            if const_text(*policy, &index.bindings)
                .is_some_and(|text| DstPolicy::parse(text).is_err())
            {
                return None;
            }
            utc_date_instant_bounds(fixed_local_date(*local, index)?)
        }
        Op::AddSeconds { instant, seconds } => {
            let base = instant_bounds(*instant, program, index, next)?;
            let delta = bounded_seconds(*seconds, program, index, next)?;
            shift_instant_bounds(base, delta)
        }
        Op::If {
            then, otherwise, ..
        } => {
            let (left_lo, left_hi) = instant_bounds(then.result, program, index, next)?;
            let (right_lo, right_hi) = instant_bounds(otherwise.result, program, index, next)?;
            Some((left_lo.min(right_lo), left_hi.max(right_hi)))
        }
        Op::Match { table, .. } => {
            let spec = program.tables.get(*table)?;
            let mut acc: Option<(i128, i128)> = None;
            for arm in spec.arms.iter() {
                let (arm_lo, arm_hi) = instant_bounds(arm.body.result, program, index, next)?;
                acc = Some(acc.map_or((arm_lo, arm_hi), |(lo, hi)| {
                    (lo.min(arm_lo), hi.max(arm_hi))
                }));
            }
            acc
        }
        Op::Unwrap { value } | Op::Declassify { value, .. } | Op::Endorse { value, .. } => {
            instant_bounds(*value, program, index, next)
        }
        Op::Const { .. }
        | Op::Param { .. }
        | Op::Read { .. }
        | Op::Exists { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
        | Op::DateAddMonths { .. }
        | Op::IntervalsOverlap { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::Tokens { .. }
        | Op::DaysBetween { .. }
        | Op::SecondsBetween { .. }
        | Op::AddDays { .. }
        | Op::ListConcat { .. }
        | Op::ScaledBinary { .. }
        | Op::Tally { .. }
        | Op::Fold { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::ReadSetting { .. } => None,
    }
}

fn combine_int_bounds(
    fun: BinOp,
    (left_lo, left_hi): (i64, i64),
    (right_lo, right_hi): (i64, i64),
) -> Option<(i64, i64)> {
    match fun {
        BinOp::Add => Some((
            left_lo.checked_add(right_lo)?,
            left_hi.checked_add(right_hi)?,
        )),
        BinOp::Sub => Some((
            left_lo.checked_sub(right_hi)?,
            left_hi.checked_sub(right_lo)?,
        )),
        BinOp::Mul => {
            let ll = left_lo.checked_mul(right_lo)?;
            let lh = left_lo.checked_mul(right_hi)?;
            let hl = left_hi.checked_mul(right_lo)?;
            let hh = left_hi.checked_mul(right_hi)?;
            Some((ll.min(lh).min(hl).min(hh), ll.max(lh).max(hl).max(hh)))
        }
        BinOp::Min => Some((left_lo.min(right_lo), left_hi.min(right_hi))),
        BinOp::Max => Some((left_lo.max(right_lo), left_hi.max(right_hi))),
        BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Eq
        | BinOp::Ne
        | BinOp::Lt
        | BinOp::Le
        | BinOp::Gt
        | BinOp::Ge
        | BinOp::And
        | BinOp::Or => None,
    }
}

fn bounded_seconds(
    id: ValueId,
    program: &CoreProgram,
    index: &LawValueIndex<'_>,
    depth: u8,
) -> Option<(i64, i64)> {
    if depth >= MAX_DEPTH {
        return None;
    }
    let binding = index.bindings.get(&id).copied()?;
    let CoreType::Int(declared) = &binding.ty else {
        return None;
    };
    let next = depth.saturating_add(1);
    let (raw_lo, raw_hi) = match &binding.op {
        Op::Const {
            value: Literal::Int(val),
        } => (*val, *val),
        Op::If {
            then, otherwise, ..
        } => {
            let (left_lo, left_hi) = bounded_seconds(then.result, program, index, next)?;
            let (right_lo, right_hi) = bounded_seconds(otherwise.result, program, index, next)?;
            (left_lo.min(right_lo), left_hi.max(right_hi))
        }
        Op::Match { table, .. } => {
            let spec = program.tables.get(*table)?;
            let mut acc: Option<(i64, i64)> = None;
            for arm in spec.arms.iter() {
                let (arm_lo, arm_hi) = bounded_seconds(arm.body.result, program, index, next)?;
                acc = Some(acc.map_or((arm_lo, arm_hi), |(lo, hi)| {
                    (lo.min(arm_lo), hi.max(arm_hi))
                }));
            }
            acc?
        }
        Op::DaysBetween { .. } => (DAYS_BETWEEN_MIN, DAYS_BETWEEN_MAX),
        Op::Un { fun, arg } => match fun {
            UnOp::Neg => {
                let (arg_lo, arg_hi) = bounded_seconds(*arg, program, index, next)?;
                (arg_hi.checked_neg()?, arg_lo.checked_neg()?)
            }
            UnOp::Abs => {
                let (arg_lo, arg_hi) = bounded_seconds(*arg, program, index, next)?;
                if arg_lo >= 0 {
                    (arg_lo, arg_hi)
                } else if arg_hi <= 0 {
                    (arg_hi.checked_neg()?, arg_lo.checked_neg()?)
                } else {
                    (0, arg_lo.checked_neg()?.max(arg_hi))
                }
            }
            UnOp::Not | UnOp::IsSome | UnOp::Len | UnOp::Trim => return None,
        },
        Op::Bin { fun, lhs, rhs } => {
            let left = bounded_seconds(*lhs, program, index, next)?;
            let right = bounded_seconds(*rhs, program, index, next)?;
            combine_int_bounds(*fun, left, right)?
        }
        Op::Unwrap { value } | Op::Declassify { value, .. } | Op::Endorse { value, .. } => {
            bounded_seconds(*value, program, index, next)?
        }
        Op::Const {
            value:
                Literal::Bool(_)
                | Literal::Decimal(_)
                | Literal::Text(_)
                | Literal::Enum(_)
                | Literal::Date(_)
                | Literal::None,
        }
        | Op::Param { .. }
        | Op::Read { .. }
        | Op::Exists { .. }
        | Op::Div { .. }
        | Op::DateAddMonths { .. }
        | Op::IntervalsOverlap { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::Tokens { .. }
        | Op::SecondsBetween { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::ListConcat { .. }
        | Op::ScaledBinary { .. }
        | Op::Tally { .. }
        | Op::Fold { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::ReadSetting { .. } => return None,
    };
    let lo = raw_lo.max(declared.lo);
    let hi = raw_hi.min(declared.hi);
    (lo <= hi).then_some((lo, hi))
}

/// Proves that `Op::AddSeconds { instant, seconds }` cannot overflow
/// `0001-01-01T00:00:00Z..=9999-12-31T23:59:59.999999999Z`.
pub(super) fn add_seconds_nonoverflow(
    instant: ValueId,
    seconds: ValueId,
    program: &CoreProgram,
    index: &LawValueIndex<'_>,
) -> bool {
    let Some(base) = instant_bounds(instant, program, index, 0) else {
        return false;
    };
    let Some(delta) = bounded_seconds(seconds, program, index, 0) else {
        return false;
    };
    shift_instant_bounds(base, delta).is_some()
}
