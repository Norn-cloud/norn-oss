mod quotient;

use std::cmp::Ordering;
use std::collections::BTreeSet;

use norn_ir::Rounding;
use norn_ir::v2::core::{
    BinOp, DateOverflowMode, Literal, MAX_TAKE_SCALARS, SECONDS_BETWEEN_SCALE, TrapKind, UnOp,
};
use norn_ir::v2::ty::CoreType;

use crate::abs::{self, Abs, Fault, clamp_dec, clamp_int};
use crate::compiled::CompiledType;
use crate::num::{self, Arith, MAX_MANTISSA, MAX_SCALE, Num};
use crate::value::{self, DATE_MAX, DATE_MIN, Date, Dec, Value};

pub(crate) type Traps = BTreeSet<TrapKind>;

const OVERFLOW: Fault = Fault::Trap(TrapKind::Overflow);

fn neg(value: i128) -> i128 {
    0_i128.saturating_sub(value)
}

fn literal_num(literal: &Literal) -> Option<Num> {
    match literal {
        Literal::Int(n) => Some(Num {
            m: i128::from(*n),
            s: 0,
        }),
        Literal::Decimal(text) => Dec::parse(text.as_str()).map(Dec::num),
        Literal::Bool(_)
        | Literal::Text(_)
        | Literal::Enum(_)
        | Literal::Date(_)
        | Literal::None => None,
    }
}

pub(crate) fn literal(literal: &Literal, ty: &CoreType) -> Result<Abs, String> {
    let bad = || format!("literal {literal:?} cannot have type {ty:?}");
    if let Some((_, unit)) = abs::dec_target(ty) {
        let n = literal_num(literal).ok_or_else(bad)?;
        return Ok(Abs::Dec {
            scale: n.s,
            lo: n.m,
            hi: n.m,
            unit: unit.cloned(),
        });
    }
    Ok(match (literal, ty) {
        (Literal::Bool(_), CoreType::Bool) => Abs::Bool,
        (Literal::Int(n), CoreType::Int(_)) => Abs::Int { lo: *n, hi: *n },
        (Literal::Text(text), CoreType::Text { .. }) => Abs::Text {
            max_bytes: u32::try_from(text.len()).map_err(|_error| bad())?,
        },
        (Literal::Text(text), CoreType::Currency) if norn_ir::is_currency_code(text) => {
            Abs::Currency
        }
        (Literal::Enum(value), CoreType::Enum { values }) if values.contains(value) => {
            Abs::Enum(BTreeSet::from([value.clone()]))
        }
        (Literal::Date(text), CoreType::Date) => {
            let date = Date::parse(text).ok_or_else(bad)?;
            Abs::Date { lo: date, hi: date }
        }
        (Literal::None, CoreType::Option { inner }) => Abs::Opt {
            may_none: true,
            inner: Box::new(Abs::of(inner)?),
        },
        _ => return Err(bad()),
    })
}

pub(crate) fn literal_value(literal: &Literal) -> Option<Value> {
    Some(match literal {
        Literal::Bool(flag) => Value::Bool(*flag),
        Literal::Int(n) => Value::Int(*n),
        Literal::Decimal(text) => Value::Dec(Dec::parse(text.as_str())?),
        Literal::Text(text) | Literal::Enum(text) => Value::Text(text.clone()),
        Literal::Date(text) => Value::Date(Date::parse(text)?),
        Literal::None => Value::None,
    })
}

fn magnitude(lo: i128, hi: i128) -> (i128, i128) {
    if lo >= 0 {
        (lo, hi)
    } else if hi <= 0 {
        (neg(hi), neg(lo))
    } else {
        (0, neg(lo).max(hi))
    }
}

pub(crate) fn unary(fun: UnOp, arg: &Abs, traps: &mut Traps) -> Result<(Abs, u64), String> {
    if fun == UnOp::Trim
        && let Abs::Text { max_bytes } = arg
    {
        return Ok((
            Abs::Text {
                max_bytes: *max_bytes,
            },
            arg.weight(),
        ));
    }
    let abs = match (fun, arg) {
        (UnOp::Not, Abs::Bool) | (UnOp::IsSome, Abs::Opt { .. }) => Abs::Bool,
        (UnOp::Len, Abs::Text { max_bytes: max } | Abs::List { max_len: max, .. }) => Abs::Int {
            lo: 0,
            hi: i64::from(*max),
        },
        (UnOp::Neg, Abs::Int { lo, hi }) => {
            clamp_int(neg(i128::from(*hi)), neg(i128::from(*lo)), traps)
        }
        (UnOp::Abs, Abs::Int { lo, hi }) => {
            let (lo, hi) = magnitude(i128::from(*lo), i128::from(*hi));
            clamp_int(lo, hi, traps)
        }
        (
            fun @ (UnOp::Neg | UnOp::Abs),
            Abs::Dec {
                scale,
                lo,
                hi,
                unit,
            },
        ) => {
            let (lo, hi) = if fun == UnOp::Neg {
                (neg(*hi), neg(*lo))
            } else {
                magnitude(*lo, *hi)
            };
            Abs::Dec {
                scale: *scale,
                lo,
                hi,
                unit: unit.clone(),
            }
        }
        (fun, arg) => return Err(format!("{fun:?} does not apply to {arg:?}")),
    };
    Ok((abs, 0))
}

pub(crate) fn unary_value(fun: UnOp, arg: &Value) -> Result<Value, Fault> {
    let length = |len: usize| {
        i64::try_from(len)
            .map(Value::Int)
            .map_err(|_error| OVERFLOW)
    };
    match (fun, arg) {
        (UnOp::Not, Value::Bool(flag)) => Ok(Value::Bool(!flag)),
        (UnOp::IsSome, Value::None) => Ok(Value::Bool(false)),
        (UnOp::IsSome, Value::Some(_)) => Ok(Value::Bool(true)),
        (UnOp::Len, Value::Text(text)) => length(text.len()),
        (UnOp::Len, Value::List(items)) => length(items.len()),
        (UnOp::Trim, Value::Text(text)) => Ok(Value::Text(text.trim().to_owned())),
        (UnOp::Neg, Value::Int(n)) => n.checked_neg().map(Value::Int).ok_or(OVERFLOW),
        (UnOp::Abs, Value::Int(n)) => n.checked_abs().map(Value::Int).ok_or(OVERFLOW),
        (UnOp::Neg, Value::Dec(dec)) => Dec::new(neg(dec.mantissa()), dec.scale())
            .map(Value::Dec)
            .ok_or(Fault::Shape),
        (UnOp::Abs, Value::Dec(dec)) => Dec::new(dec.mantissa().saturating_abs(), dec.scale())
            .map(Value::Dec)
            .ok_or(Fault::Shape),
        _ => Err(Fault::Shape),
    }
}

fn arith_of(fun: BinOp) -> Option<Arith> {
    match fun {
        BinOp::Add => Some(Arith::Add),
        BinOp::Sub => Some(Arith::Sub),
        BinOp::Mul => Some(Arith::Mul),
        BinOp::Min => Some(Arith::Min),
        BinOp::Max => Some(Arith::Max),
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

const fn ordering_op(fun: BinOp) -> bool {
    matches!(fun, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge)
}

fn comparable(a: &Abs, b: &Abs, ordered: bool) -> bool {
    if a.interval().is_some() && b.interval().is_some() {
        return a.unit() == b.unit();
    }
    match (a, b) {
        (Abs::Date { .. }, Abs::Date { .. })
        | (Abs::Instant, Abs::Instant)
        | (Abs::Duration, Abs::Duration)
        | (Abs::Text { .. }, Abs::Text { .. }) => true,
        (Abs::Bool, Abs::Bool)
        | (Abs::Currency, Abs::Currency)
        | (Abs::Enum(_), Abs::Enum(_) | Abs::Text { .. })
        | (Abs::Text { .. }, Abs::Enum(_))
        | (Abs::Json, Abs::Json) => !ordered,
        (a, b) => !ordered && a.join(b).is_some(),
    }
}

fn corners(op: Arith, (alo, ahi): (Num, Num), (blo, bhi): (Num, Num)) -> Option<(i128, i128)> {
    let mut out: Option<(i128, i128)> = None;
    for x in [alo, ahi] {
        for y in [blo, bhi] {
            let r = num::arith(op, x, y).ok()?;
            out = Some(out.map_or((r.m, r.m), |(lo, hi)| (lo.min(r.m), hi.max(r.m))));
        }
    }
    out
}

fn arith(op: Arith, a: &Abs, b: &Abs, traps: &mut Traps) -> Result<Abs, String> {
    if let (Abs::Int { lo: alo, hi: ahi }, Abs::Int { lo: blo, hi: bhi }) = (a, b) {
        match op {
            Arith::Add => {
                return Ok(clamp_int(
                    i128::from(*alo).saturating_add(i128::from(*blo)),
                    i128::from(*ahi).saturating_add(i128::from(*bhi)),
                    traps,
                ));
            }
            Arith::Sub => {
                return Ok(clamp_int(
                    i128::from(*alo).saturating_sub(i128::from(*bhi)),
                    i128::from(*ahi).saturating_sub(i128::from(*blo)),
                    traps,
                ));
            }
            Arith::Min => {
                return Ok(Abs::Int {
                    lo: (*alo).min(*blo),
                    hi: (*ahi).min(*bhi),
                });
            }
            Arith::Max => {
                return Ok(Abs::Int {
                    lo: (*alo).max(*blo),
                    hi: (*ahi).max(*bhi),
                });
            }
            Arith::Mul => {}
        }
    }
    let bad = || format!("{op:?} does not apply to {a:?} and {b:?}");
    let ordering = matches!(op, Arith::Min | Arith::Max);
    match (a, b) {
        (Abs::Date { lo, hi }, Abs::Date { lo: lo2, hi: hi2 }) if ordering => {
            return Ok(if op == Arith::Min {
                Abs::Date {
                    lo: *lo.min(lo2),
                    hi: *hi.min(hi2),
                }
            } else {
                Abs::Date {
                    lo: *lo.max(lo2),
                    hi: *hi.max(hi2),
                }
            });
        }
        (Abs::Instant, Abs::Instant) | (Abs::Duration, Abs::Duration) if ordering => {
            return Ok(a.clone());
        }
        _ => {}
    }
    let (ia, ib) = (a.interval().ok_or_else(bad)?, b.interval().ok_or_else(bad)?);
    let ints = matches!((a, b), (Abs::Int { .. }, Abs::Int { .. }));
    let (unit, scale) = if op == Arith::Mul {
        let unit = match (a.unit(), b.unit()) {
            (Some(_), Some(_)) => return Err(bad()),
            (unit, None) | (None, unit) => unit.cloned(),
        };
        let scale = ia.0.s.checked_add(ib.0.s).filter(|s| *s <= MAX_SCALE);
        (
            unit,
            scale.ok_or_else(|| format!("product scale exceeds {MAX_SCALE}"))?,
        )
    } else if a.unit() == b.unit() {
        (a.unit().cloned(), ia.0.s.max(ib.0.s))
    } else {
        return Err(bad());
    };
    let range = corners(op, ia, ib).unwrap_or_else(|| {
        traps.insert(TrapKind::Overflow);
        (neg(MAX_MANTISSA), MAX_MANTISSA)
    });
    Ok(if ints {
        clamp_int(range.0, range.1, traps)
    } else {
        clamp_dec(range, scale, unit, traps)
    })
}

pub(crate) fn binary(
    fun: BinOp,
    a: &Abs,
    b: &Abs,
    traps: &mut Traps,
) -> Result<(Abs, u64), String> {
    if fun == BinOp::Add
        && let (Abs::Text { max_bytes: left }, Abs::Text { max_bytes: right }) = (a, b)
    {
        return Ok((
            Abs::Text {
                max_bytes: left.saturating_add(*right),
            },
            0,
        ));
    }
    if let Some(op) = arith_of(fun) {
        return Ok((arith(op, a, b, traps)?, 0));
    }
    let ok = match fun {
        BinOp::TryMul => {
            if !matches!((a, b), (Abs::Dec { .. }, Abs::Dec { .. })) {
                return Err("try-mul requires two decimals".into());
            }
            let mut product_traps = Traps::new();
            let inner = arith(Arith::Mul, a, b, &mut product_traps)?;
            let may_none = product_traps.remove(&TrapKind::Overflow);
            traps.extend(product_traps);
            return Ok((
                Abs::Opt {
                    may_none,
                    inner: Box::new(inner),
                },
                0,
            ));
        }
        BinOp::NearestQuotients => return quotient::range(a, b),
        BinOp::And | BinOp::Or => *a == Abs::Bool && *b == Abs::Bool,
        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Min | BinOp::Max => false,
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            comparable(a, b, ordering_op(fun))
        }
    };
    if !ok {
        return Err(format!("{fun:?} does not apply to {a:?} and {b:?}"));
    }
    Ok((Abs::Bool, a.weight().saturating_add(b.weight())))
}

fn arith_value(op: Arith, a: &Value, b: &Value) -> Result<Value, Fault> {
    let pick = |order: Option<Ordering>| match (order, op) {
        (Some(Ordering::Greater), Arith::Min) | (Some(Ordering::Less), Arith::Max) => Ok(b.clone()),
        (Some(_), Arith::Min | Arith::Max) => Ok(a.clone()),
        _ => Err(Fault::Shape),
    };
    match (a, b) {
        (Value::Date(_), Value::Date(_))
        | (Value::Instant(_), Value::Instant(_))
        | (Value::Duration(_), Value::Duration(_)) => pick(a.compare(b)),
        (Value::Int(left), Value::Int(right)) => {
            let out = match op {
                Arith::Add => left.checked_add(*right),
                Arith::Sub => left.checked_sub(*right),
                Arith::Mul => left.checked_mul(*right),
                Arith::Min => Some((*left).min(*right)),
                Arith::Max => Some((*left).max(*right)),
            };
            out.map(Value::Int).ok_or(OVERFLOW)
        }
        _ => {
            let left = a.num().ok_or(Fault::Shape)?;
            let right = b.num().ok_or(Fault::Shape)?;
            let out = num::arith(op, left, right)?;
            Dec::new(out.m, out.s).map(Value::Dec).ok_or(OVERFLOW)
        }
    }
}

pub(crate) fn binary_value(
    fun: BinOp,
    a: &Value,
    b: &Value,
    output: &CompiledType,
) -> Result<Value, Fault> {
    if fun == BinOp::Add
        && let (Value::Text(left), Value::Text(right)) = (a, b)
    {
        let CompiledType::Text { byte_cap } = output else {
            return Err(Fault::Shape);
        };
        let length = left
            .len()
            .checked_add(right.len())
            .ok_or(Fault::Trap(TrapKind::TextTooLong))?;
        if !u64::try_from(length).is_ok_and(|length| length <= *byte_cap) {
            return Err(Fault::Trap(TrapKind::TextTooLong));
        }
        let mut joined = String::with_capacity(length);
        joined.push_str(left);
        joined.push_str(right);
        return Ok(Value::Text(joined));
    }
    if fun == BinOp::TryMul {
        return match arith_value(Arith::Mul, a, b) {
            Ok(value) => Ok(Value::Some(Box::new(value))),
            Err(Fault::Trap(TrapKind::Overflow)) => Ok(Value::None),
            Err(error) => Err(error),
        };
    }
    if fun == BinOp::NearestQuotients {
        let (Value::Dec(left), Value::Dec(right)) = (a, b) else {
            return Err(Fault::Shape);
        };
        return quotient::nearest(*left, *right);
    }
    if let Some(op) = arith_of(fun) {
        return arith_value(op, a, b);
    }
    if let (BinOp::And | BinOp::Or, Value::Bool(left), Value::Bool(right)) = (fun, a, b) {
        return Ok(Value::Bool(if fun == BinOp::And {
            *left && *right
        } else {
            *left || *right
        }));
    }
    let order = a.compare(b).ok_or(Fault::Shape)?;
    Ok(Value::Bool(match fun {
        BinOp::Eq => order == Ordering::Equal,
        BinOp::Ne => order != Ordering::Equal,
        BinOp::Lt => order == Ordering::Less,
        BinOp::Le => order != Ordering::Greater,
        BinOp::Gt => order == Ordering::Greater,
        BinOp::Ge => order != Ordering::Less,
        BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::Min
        | BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Max
        | BinOp::And
        | BinOp::Or => {
            return Err(Fault::Shape);
        }
    }))
}

fn quotient_unit(num: &Abs, den: &Abs) -> Result<Option<norn_ir::UnitRef>, String> {
    match (num.unit(), den.unit()) {
        (unit, None) => Ok(unit.cloned()),
        (Some(a), Some(b)) if a == b => Ok(None),
        (a, b) => Err(format!("unit {a:?} cannot be divided by {b:?}")),
    }
}

fn halves((lo, hi): (Num, Num)) -> Vec<(Num, Num)> {
    if lo.m > 0 || hi.m < 0 {
        return vec![(lo, hi)];
    }
    let unit = |m: i128| Num { m, s: lo.s };
    let mut out = Vec::new();
    if lo.m < 0 {
        out.push((lo, unit(neg(1))));
    }
    if hi.m > 0 {
        out.push((unit(1), hi));
    }
    out
}

pub(crate) fn divide(
    (num, den): (&Abs, &Abs),
    (scale, rounding): (u8, Rounding),
    ty: &CoreType,
    traps: &mut Traps,
) -> Result<Abs, String> {
    let bad = || format!("division of {num:?} by {den:?} into {ty:?}");
    let (ia, ib) = (
        num.interval().ok_or_else(bad)?,
        den.interval().ok_or_else(bad)?,
    );
    let unit = quotient_unit(num, den)?;
    let int_target = matches!(ty, CoreType::Int(_));
    if scale > MAX_SCALE || (int_target && (scale != 0 || unit.is_some())) {
        return Err(bad());
    }
    if ib.0.m <= 0 && ib.1.m >= 0 {
        traps.insert(TrapKind::DivByZero);
    }
    let mut range: Option<(i128, i128)> = None;
    let mut exact = true;
    let mut overflow = false;
    for (dlo, dhi) in halves(ib) {
        for n in [ia.0, ia.1] {
            for d in [dlo, dhi] {
                let quotient = num::div_operands(n, d, scale)
                    .ok()
                    .and_then(|(n, d)| num::floor_ceil(n, d));
                let Some((floor, ceil)) = quotient else {
                    overflow = true;
                    continue;
                };
                exact &= floor == ceil;
                range = Some(range.map_or((floor, ceil), |(lo, hi)| (lo.min(floor), hi.max(ceil))));
            }
        }
    }
    if overflow {
        traps.insert(TrapKind::Overflow);
        range = Some((neg(MAX_MANTISSA), MAX_MANTISSA));
    }
    let singleton = ia.0 == ia.1 && ib.0 == ib.1;
    if rounding == Rounding::Refuse && !(singleton && exact) {
        traps.insert(TrapKind::RoundingRequired);
    }
    let (lo, hi) = range.unwrap_or((0, 0));
    Ok(if int_target {
        clamp_int(lo, hi, traps)
    } else {
        clamp_dec((lo, hi), scale, unit, traps)
    })
}

pub(crate) fn divide_value(
    (num, den): (&Value, &Value),
    (scale, rounding): (u8, Rounding),
    ty: &CompiledType,
) -> Result<Value, Fault> {
    let (n, d) = (
        num.num().ok_or(Fault::Shape)?,
        den.num().ok_or(Fault::Shape)?,
    );
    let q = num::div(n, d, scale, rounding)?;
    if ty.is_int() {
        return i64::try_from(q).map(Value::Int).map_err(|_error| OVERFLOW);
    }
    Dec::new(q, scale).map(Value::Dec).ok_or(OVERFLOW)
}

pub(crate) fn add_months(
    (date, months): (&Abs, &Abs),
    mode: DateOverflowMode,
    traps: &mut Traps,
) -> Result<Abs, String> {
    let (Abs::Date { lo, hi }, Abs::Int { lo: mlo, hi: mhi }) = (date, months) else {
        return Err(format!("cannot add {months:?} months to {date:?}"));
    };
    let start = value::add_months(*lo, *mlo, DateOverflowMode::Clamp);
    let end = value::add_months(*hi, *mhi, DateOverflowMode::Clamp);
    if start.is_err() || end.is_err() {
        traps.insert(TrapKind::DateOverflow);
    }
    if mode == DateOverflowMode::Reject {
        let safe = if lo == hi && mlo == mhi {
            value::add_months(*lo, *mlo, mode).is_ok()
        } else {
            lo.same_month(*hi) && hi.day() <= 28
        };
        if !safe {
            traps.insert(TrapKind::DateOverflow);
        }
    }
    Ok(Abs::Date {
        lo: start.unwrap_or(DATE_MIN),
        hi: end.unwrap_or(DATE_MAX),
    })
}

pub(crate) fn intervals_overlap(
    (a_start, a_end, b_start, b_end): (&Abs, &Abs, &Abs, &Abs),
    traps: &mut Traps,
) -> Result<Abs, String> {
    if !matches!(
        (a_start, a_end, b_start, b_end),
        (Abs::Instant, Abs::Instant, Abs::Instant, Abs::Instant)
    ) {
        return Err(format!(
            "intervals-overlap requires four Instant operands, got ({a_start:?}, {a_end:?}, {b_start:?}, {b_end:?})"
        ));
    }
    traps.insert(TrapKind::InvalidInterval);
    Ok(Abs::Bool)
}

pub(crate) fn eval_intervals_overlap(
    (a_start, a_end, b_start, b_end): (&Value, &Value, &Value, &Value),
) -> Result<Value, Fault> {
    let (
        Value::Instant(a_start),
        Value::Instant(a_end),
        Value::Instant(b_start),
        Value::Instant(b_end),
    ) = (a_start, a_end, b_start, b_end)
    else {
        return Err(Fault::Shape);
    };
    if a_start >= a_end || b_start >= b_end {
        return Err(Fault::Trap(TrapKind::InvalidInterval));
    }
    Ok(Value::Bool(a_start < b_end && b_start < a_end))
}

const NANOS_PER_SEC: i128 = 1_000_000_000;
const INSTANT_MIN: i128 = -62_135_596_800_000_000_000;
const INSTANT_MAX: i128 = 253_402_300_799_999_999_999;
const TZ_RESOLVE_COST: u64 = 16;

fn date_to_days(date: Date) -> Option<i64> {
    norn_ir::calendar::days_from_civil(
        i64::from(date.year()),
        u32::from(date.month()),
        u32::from(date.day()),
    )
}

fn add_days_date(date: Date, days: i64) -> Result<Date, TrapKind> {
    let base = date_to_days(date).ok_or(TrapKind::DateOverflow)?;
    let target = base.checked_add(days).ok_or(TrapKind::DateOverflow)?;
    let (year, month, day) =
        norn_ir::calendar::civil_from_days(target).ok_or(TrapKind::DateOverflow)?;
    let year = u16::try_from(year).map_err(|_error| TrapKind::DateOverflow)?;
    let month = u8::try_from(month).map_err(|_error| TrapKind::DateOverflow)?;
    let day = u8::try_from(day).map_err(|_error| TrapKind::DateOverflow)?;
    Date::new(year, month, day).ok_or(TrapKind::DateOverflow)
}

pub(crate) fn starts_with((text, prefix): (&Abs, &Abs)) -> Result<(Abs, u64), String> {
    if !matches!((text, prefix), (Abs::Text { .. }, Abs::Text { .. })) {
        return Err(format!(
            "starts-with requires two Text operands, got ({text:?}, {prefix:?})"
        ));
    }
    Ok((Abs::Bool, text.weight().saturating_add(prefix.weight())))
}

pub(crate) fn eval_starts_with((text, prefix): (&Value, &Value)) -> Result<Value, Fault> {
    let (Value::Text(text), Value::Text(prefix)) = (text, prefix) else {
        return Err(Fault::Shape);
    };
    Ok(Value::Bool(text.starts_with(prefix.as_str())))
}

pub(crate) fn take(text: &Abs, count: u32) -> Result<(Abs, u64), String> {
    if count > MAX_TAKE_SCALARS {
        return Err(format!(
            "take count {count} exceeds static limit {MAX_TAKE_SCALARS}"
        ));
    }
    let Abs::Text { max_bytes } = text else {
        return Err(format!("take requires a Text operand, got {text:?}"));
    };
    let out = Abs::Text {
        max_bytes: (*max_bytes).min(count.saturating_mul(4)),
    };
    let cost = out.weight();
    Ok((out, cost))
}

pub(crate) fn eval_take(text: &Value, count: u32) -> Result<Value, Fault> {
    if count > MAX_TAKE_SCALARS {
        return Err(Fault::Shape);
    }
    let Value::Text(text) = text else {
        return Err(Fault::Shape);
    };
    let limit = usize::try_from(count).map_err(|_error| Fault::Shape)?;
    let end = text
        .char_indices()
        .nth(limit)
        .map_or_else(|| text.len(), |(offset, _)| offset);
    let prefix = text.get(..end).ok_or(Fault::Shape)?;
    Ok(Value::Text(prefix.to_owned()))
}

pub(crate) fn days_between((from, to): (&Abs, &Abs)) -> Result<Abs, String> {
    let (Abs::Date { lo: f_lo, hi: f_hi }, Abs::Date { lo: t_lo, hi: t_hi }) = (from, to) else {
        return Err(format!(
            "days-between requires two Date operands, got ({from:?}, {to:?})"
        ));
    };
    let lo = date_to_days(*t_lo)
        .and_then(|t| date_to_days(*f_hi).and_then(|f| t.checked_sub(f)))
        .ok_or_else(|| "date outside calendar range".to_owned())?;
    let hi = date_to_days(*t_hi)
        .and_then(|t| date_to_days(*f_lo).and_then(|f| t.checked_sub(f)))
        .ok_or_else(|| "date outside calendar range".to_owned())?;
    Ok(Abs::Int { lo, hi })
}

pub(crate) fn eval_days_between((from, to): (&Value, &Value)) -> Result<Value, Fault> {
    let (Value::Date(from), Value::Date(to)) = (from, to) else {
        return Err(Fault::Shape);
    };
    let from_days = date_to_days(*from).ok_or(Fault::Trap(TrapKind::DateOverflow))?;
    let to_days = date_to_days(*to).ok_or(Fault::Trap(TrapKind::DateOverflow))?;
    let diff = to_days
        .checked_sub(from_days)
        .ok_or(Fault::Trap(TrapKind::DateOverflow))?;
    Ok(Value::Int(diff))
}

pub(crate) fn seconds_between((from, to): (&Abs, &Abs), traps: &mut Traps) -> Result<Abs, String> {
    if !matches!((from, to), (Abs::Instant, Abs::Instant)) {
        return Err(format!(
            "seconds-between requires two Instant operands, got ({from:?}, {to:?})"
        ));
    }
    traps.insert(TrapKind::Overflow);
    Ok(Abs::Dec {
        scale: SECONDS_BETWEEN_SCALE,
        lo: neg(MAX_MANTISSA),
        hi: MAX_MANTISSA,
        unit: None,
    })
}

pub(crate) fn eval_seconds_between((from, to): (&Value, &Value)) -> Result<Value, Fault> {
    let (Value::Instant(from), Value::Instant(to)) = (from, to) else {
        return Err(Fault::Shape);
    };
    let nanos = num::bounded(to.checked_sub(*from)).map_err(Fault::Trap)?;
    Dec::new(nanos, SECONDS_BETWEEN_SCALE)
        .map(Value::Dec)
        .ok_or(OVERFLOW)
}

pub(crate) fn add_days((date, days): (&Abs, &Abs), traps: &mut Traps) -> Result<Abs, String> {
    let (Abs::Date { lo, hi }, Abs::Int { lo: dlo, hi: dhi }) = (date, days) else {
        return Err(format!("cannot add {days:?} days to {date:?}"));
    };
    let start = add_days_date(*lo, *dlo);
    let end = add_days_date(*hi, *dhi);
    if start.is_err() || end.is_err() {
        traps.insert(TrapKind::DateOverflow);
    }
    Ok(Abs::Date {
        lo: start.unwrap_or(DATE_MIN),
        hi: end.unwrap_or(DATE_MAX),
    })
}

pub(crate) fn eval_add_days((date, days): (&Value, &Value)) -> Result<Value, Fault> {
    let (Value::Date(date), Value::Int(days)) = (date, days) else {
        return Err(Fault::Shape);
    };
    add_days_date(*date, *days)
        .map(Value::Date)
        .map_err(Fault::Trap)
}

pub(crate) fn add_seconds(
    (instant, seconds): (&Abs, &Abs),
    traps: &mut Traps,
) -> Result<Abs, String> {
    if !matches!((instant, seconds), (Abs::Instant, Abs::Int { .. })) {
        return Err(format!("cannot add {seconds:?} seconds to {instant:?}"));
    }
    traps.insert(TrapKind::DateOverflow);
    Ok(Abs::Instant)
}

pub(crate) fn eval_add_seconds((instant, seconds): (&Value, &Value)) -> Result<Value, Fault> {
    let (Value::Instant(instant), Value::Int(seconds)) = (instant, seconds) else {
        return Err(Fault::Shape);
    };
    let delta = i128::from(*seconds)
        .checked_mul(NANOS_PER_SEC)
        .ok_or(Fault::Trap(TrapKind::DateOverflow))?;
    let shifted = instant
        .checked_add(delta)
        .ok_or(Fault::Trap(TrapKind::DateOverflow))?;
    if !(INSTANT_MIN..=INSTANT_MAX).contains(&shifted) {
        return Err(Fault::Trap(TrapKind::DateOverflow));
    }
    Ok(Value::Instant(shifted))
}

pub(crate) fn is_dst_policy(value: &str) -> bool {
    matches!(value, "reject" | "earlier" | "later")
}

pub(crate) fn is_dst_policy_enum(values: &BTreeSet<String>) -> bool {
    !values.is_empty() && values.iter().all(|value| is_dst_policy(value))
}

pub(crate) fn resolve_local_timestamp(
    (local, zone, policy): (&Abs, &Abs, &Abs),
    (local_const, zone_const, policy_const): (Option<&Literal>, Option<&Literal>, Option<&Literal>),
    traps: &mut Traps,
) -> Result<(Abs, u64), String> {
    if !matches!((local, zone), (Abs::Text { .. }, Abs::Text { .. })) {
        return Err(format!(
            "resolve-local-timestamp requires Text local and zone operands, got ({local:?}, {zone:?})"
        ));
    }
    let valid_policy = match policy {
        Abs::Enum(values) => is_dst_policy_enum(values),
        Abs::Text { .. } => {
            matches!(policy_const, Some(Literal::Text(text)) if is_dst_policy(text))
        }
        Abs::Bool
        | Abs::Int { .. }
        | Abs::Dec { .. }
        | Abs::Currency
        | Abs::Instant
        | Abs::Date { .. }
        | Abs::Duration
        | Abs::Opt { .. }
        | Abs::List { .. }
        | Abs::Record(_)
        | Abs::Json => false,
    };
    if !valid_policy {
        return Err(format!(
            "resolve-local-timestamp requires a DST policy enum or valid policy text literal, got {policy:?}"
        ));
    }
    let static_utc_ok = matches!(
        (local_const, zone_const, policy_const),
        (
            Some(Literal::Text(local_text)),
            Some(Literal::Text(zone_text)),
            Some(Literal::Text(policy_text)),
        ) if zone_text == "UTC"
            && crate::temporal::DstPolicy::parse(policy_text).is_some_and(|parsed_policy| {
                crate::temporal::resolve_local_timestamp(local_text, zone_text, parsed_policy)
                    .is_ok()
            })
    );
    if !static_utc_ok {
        traps.insert(TrapKind::InvalidLocalTimestamp);
        traps.insert(TrapKind::InvalidTimezone);
        traps.insert(TrapKind::NonexistentLocalTime);
        traps.insert(TrapKind::AmbiguousLocalTime);
        traps.insert(TrapKind::DateOverflow);
    }
    let cost = TZ_RESOLVE_COST
        .saturating_add(local.weight())
        .saturating_add(zone.weight())
        .saturating_add(policy.weight());
    Ok((Abs::Instant, cost))
}

pub(crate) enum Narrow {
    Keep,
    Dead,
    To(Abs),
}

pub(crate) const fn negate(fun: BinOp) -> BinOp {
    match fun {
        BinOp::Eq => BinOp::Ne,
        BinOp::Ne => BinOp::Eq,
        BinOp::Lt => BinOp::Ge,
        BinOp::Ge => BinOp::Lt,
        BinOp::Le => BinOp::Gt,
        BinOp::Gt => BinOp::Le,
        BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::Min
        | BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Max
        | BinOp::And
        | BinOp::Or => fun,
    }
}

pub(crate) const fn flip(fun: BinOp) -> BinOp {
    match fun {
        BinOp::Lt => BinOp::Gt,
        BinOp::Gt => BinOp::Lt,
        BinOp::Le => BinOp::Ge,
        BinOp::Ge => BinOp::Le,
        BinOp::Eq
        | BinOp::Ne
        | BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::Min
        | BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Max
        | BinOp::And
        | BinOp::Or => fun,
    }
}

fn narrow_date((xlo, xhi): (Date, Date), fun: BinOp, (clo, chi): (Date, Date)) -> Narrow {
    let (mut lo, mut hi) = (xlo, xhi);
    match fun {
        BinOp::Gt => {
            let Ok(next) = add_days_date(clo, 1) else {
                return Narrow::Dead;
            };
            lo = lo.max(next);
        }
        BinOp::Ge => lo = lo.max(clo),
        BinOp::Lt => {
            let Ok(prev) = add_days_date(chi, -1) else {
                return Narrow::Dead;
            };
            hi = hi.min(prev);
        }
        BinOp::Le => hi = hi.min(chi),
        BinOp::Eq => {
            lo = lo.max(clo);
            hi = hi.min(chi);
        }
        BinOp::Ne if clo == chi => {
            if lo == clo && hi == clo {
                return Narrow::Dead;
            }
            if lo == clo {
                let Ok(next) = add_days_date(clo, 1) else {
                    return Narrow::Dead;
                };
                lo = lo.max(next);
            } else if hi == clo {
                let Ok(prev) = add_days_date(clo, -1) else {
                    return Narrow::Dead;
                };
                hi = hi.min(prev);
            } else {
                return Narrow::Keep;
            }
        }
        BinOp::Ne
        | BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::Min
        | BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Max
        | BinOp::And
        | BinOp::Or => return Narrow::Keep,
    }
    if lo > hi {
        Narrow::Dead
    } else {
        Narrow::To(Abs::Date { lo, hi })
    }
}

pub(crate) fn narrow(x: &Abs, fun: BinOp, c: &Abs) -> Narrow {
    if let (Abs::Date { lo: xlo, hi: xhi }, Abs::Date { lo: clo, hi: chi }) = (x, c) {
        return narrow_date((*xlo, *xhi), fun, (*clo, *chi));
    }
    let (Some((xlo, xhi)), Some((clo, chi))) = (x.interval(), c.interval()) else {
        return Narrow::Keep;
    };
    if clo != chi {
        return Narrow::Keep;
    }
    let bounds = match clo.s.checked_sub(xlo.s) {
        None | Some(0) => num::upscale(clo.m, clo.s, xlo.s).ok().map(|m| (m, m)),
        Some(drop) => num::pow10(drop).and_then(|unit| num::floor_ceil(clo.m, unit)),
    };
    let Some((floor, ceil)) = bounds else {
        return Narrow::Keep;
    };
    let (mut lo, mut hi) = (xlo.m, xhi.m);
    match fun {
        BinOp::Gt => lo = lo.max(floor.saturating_add(1)),
        BinOp::Ge => lo = lo.max(ceil),
        BinOp::Lt => hi = hi.min(ceil.saturating_sub(1)),
        BinOp::Le => hi = hi.min(floor),
        BinOp::Eq => (lo, hi) = (lo.max(ceil), hi.min(floor)),
        BinOp::Ne if floor == ceil && lo == floor => lo = lo.saturating_add(1),
        BinOp::Ne if floor == ceil && hi == floor => hi = hi.saturating_sub(1),
        BinOp::Ne
        | BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::Min
        | BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Max
        | BinOp::And
        | BinOp::Or => return Narrow::Keep,
    }
    if lo > hi {
        return Narrow::Dead;
    }
    if let Abs::Dec { scale, unit, .. } = x {
        return Narrow::To(Abs::Dec {
            scale: *scale,
            lo,
            hi,
            unit: unit.clone(),
        });
    }
    match (i64::try_from(lo), i64::try_from(hi)) {
        (Ok(lo), Ok(hi)) => Narrow::To(Abs::Int { lo, hi }),
        _ => Narrow::Keep,
    }
}
