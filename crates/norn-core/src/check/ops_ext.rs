#![doc = " Static type, bound, fuel and trap analysis for `Op::ListConcat` and"]
#![doc = " `Op::ScaledBinary`."]

use norn_ir::v2::core::{ScaledOp, TrapKind};
use norn_ir::v2::idx::{TableId, ValueId};
use norn_ir::v2::matching::{Exhaustiveness, MatchReport};
use norn_ir::v2::ty::CoreType;
use norn_ir::{Rounding, UnitRef, ValueLimits};

use crate::abs::{Abs, abs_list_worst_canonical_bytes, clamp_dec, fit};
use crate::check::{CheckError, ErrorCode};
use crate::num::{self, MAX_MANTISSA, Num};
use crate::ops::Traps;
use crate::scaled::{self, MAX_SCALED_SCALE, QuotientRefusal};

#[doc = " Analyze `lhs ++ rhs`: require two list operands with compatible element"]
#[doc = " types and a declared `CoreType::List` binding type, enforce declared and"]
#[doc = " hard length and canonical-byte bounds with an explicit"]
#[doc = " [`TrapKind::ListTooLong`] trap, and precharge both operands' worst-case copy"]
#[doc = " weights in addition to the declared output weight added by"]
#[doc = " `Analyzer::binding` so narrow outputs cannot make wide copies cheap."]
pub(super) fn list_concat(
    left: &Abs,
    right: &Abs,
    ty: &CoreType,
    traps: &mut Traps,
) -> Result<(Abs, u64), String> {
    let CoreType::List {
        elem: target_elem,
        max_len: target_max_len,
    } = ty
    else {
        return Err("list-concat requires a list type".into());
    };
    let (
        Abs::List {
            max_len: left_len,
            elem: left_elem,
        },
        Abs::List {
            max_len: right_len,
            elem: right_elem,
        },
    ) = (left, right)
    else {
        return Err(format!(
            "list-concat requires two List operands, got ({left:?}, {right:?})"
        ));
    };
    if left_elem.join(right_elem).is_none() {
        return Err(format!(
            "list-concat requires matching list element types, got ({left_elem:?}, {right_elem:?})"
        ));
    }

    let mut left_traps = Traps::new();
    let fitted_left = fit(left_elem, target_elem, &mut left_traps)?;
    let mut right_traps = Traps::new();
    let fitted_right = fit(right_elem, target_elem, &mut right_traps)?;
    if *left_len > 0 {
        traps.extend(left_traps);
    }
    if *right_len > 0 {
        traps.extend(right_traps);
    }

    let elem = match (*left_len > 0, *right_len > 0) {
        (true, true) => fitted_left.join(&fitted_right).ok_or_else(|| {
            format!("list-concat fitted element types differ: ({fitted_left:?}, {fitted_right:?})")
        })?,
        (true, false) => fitted_left,
        (false, true) => fitted_right,
        (false, false) => Abs::of(target_elem)?,
    };

    let limits = ValueLimits::DEFAULT;
    let cap = limits.effective_collection_max_items(Some(*target_max_len));
    let combined_len = u64::from(*left_len).saturating_add(u64::from(*right_len));
    if combined_len > u64::from(cap) {
        traps.insert(TrapKind::ListTooLong);
    }
    let inferred_len = u32::try_from(combined_len).unwrap_or(u32::MAX);
    let bounded_len = inferred_len.min(cap);
    if abs_list_worst_canonical_bytes(bounded_len, &elem)
        > limits.hard_collection_max_canonical_bytes
    {
        traps.insert(TrapKind::ListTooLong);
    }

    let copy_cost = left.weight().saturating_add(right.weight());
    Ok((
        Abs::List {
            max_len: inferred_len,
            elem: Box::new(elem),
        },
        copy_cost,
    ))
}

enum Aligned {
    Range(i128, i128),
    AlwaysTraps,
}

#[doc = " Analyze fixed-scale (`0..=18`) checked `i128` arithmetic with a 96-bit"]
#[doc = " signed decimal result at `scale`, matching `scaled::binary`:"]
#[doc = " - `OutsideDeclaredScale` and `Quotient(Inexact)` map to"]
#[doc = "   [`TrapKind::RoundingRequired`]."]
#[doc = " - `Quotient(ZeroDivisor)` maps to [`TrapKind::DivByZero`]."]
#[doc = " - `Quotient(Overflow)`, intermediate `i128` overflow, and final 96-bit"]
#[doc = "   `DecimalRange` overflow map to [`TrapKind::Overflow`]."]
pub(super) fn scaled_binary(
    fun: ScaledOp,
    (lhs, rhs): (&Abs, &Abs),
    (scale, rounding): (u8, Rounding),
    traps: &mut Traps,
) -> Result<Abs, String> {
    if scale > MAX_SCALED_SCALE {
        return Err(format!(
            "scaled-binary scale {scale} exceeds static limit {MAX_SCALED_SCALE}"
        ));
    }
    let bad = || format!("scaled-binary {fun:?} does not apply to {lhs:?} and {rhs:?}");
    let left_interval = lhs.interval().ok_or_else(bad)?;
    let right_interval = rhs.interval().ok_or_else(bad)?;
    let unit = scaled_unit(fun, lhs, rhs)?;
    let factor = scaled::pow10(scale)
        .ok_or_else(|| format!("scaled-binary scale {scale} exceeds static limit"))?;

    let Aligned::Range(left_lo, left_hi) = align_operand(left_interval, scale, traps)? else {
        return Ok(Abs::Dec {
            scale,
            lo: 0,
            hi: 0,
            unit,
        });
    };
    let Aligned::Range(right_lo, right_hi) = align_operand(right_interval, scale, traps)? else {
        return Ok(Abs::Dec {
            scale,
            lo: 0,
            hi: 0,
            unit,
        });
    };

    let range = match fun {
        ScaledOp::Add => scaled_add((left_lo, left_hi), (right_lo, right_hi), traps),
        ScaledOp::Subtract => scaled_sub((left_lo, left_hi), (right_lo, right_hi), traps),
        ScaledOp::Multiply => scaled_mul(
            (left_lo, left_hi),
            (right_lo, right_hi),
            factor,
            rounding,
            traps,
        )?,
        ScaledOp::Divide => scaled_div(
            (left_lo, left_hi),
            (right_lo, right_hi),
            factor,
            rounding,
            traps,
        ),
    };
    Ok(clamp_dec(range, scale, unit, traps))
}

fn scaled_unit(fun: ScaledOp, lhs: &Abs, rhs: &Abs) -> Result<Option<UnitRef>, String> {
    match fun {
        ScaledOp::Add | ScaledOp::Subtract => {
            if lhs.unit() == rhs.unit() {
                Ok(lhs.unit().cloned())
            } else {
                Err(format!(
                    "{fun:?} unit mismatch: {:?} vs {:?}",
                    lhs.unit(),
                    rhs.unit()
                ))
            }
        }
        ScaledOp::Multiply => match (lhs.unit(), rhs.unit()) {
            (Some(_), Some(_)) => Err(format!(
                "scaled-binary multiply cannot combine units {:?} and {:?}",
                lhs.unit(),
                rhs.unit()
            )),
            (unit, None) | (None, unit) => Ok(unit.cloned()),
        },
        ScaledOp::Divide => match (lhs.unit(), rhs.unit()) {
            (unit, None) => Ok(unit.cloned()),
            (Some(left_unit), Some(right_unit)) if left_unit == right_unit => Ok(None),
            (left_unit, right_unit) => Err(format!(
                "unit {left_unit:?} cannot be divided by {right_unit:?}"
            )),
        },
    }
}

fn align_operand((lo, hi): (Num, Num), scale: u8, traps: &mut Traps) -> Result<Aligned, String> {
    if let Some(up) = scale.checked_sub(lo.s) {
        let factor = num::pow10(up).ok_or_else(|| format!("invalid scale delta {up}"))?;
        let lo_mul = lo.m.checked_mul(factor);
        let hi_mul = hi.m.checked_mul(factor);
        if lo_mul.is_none() || hi_mul.is_none() {
            traps.insert(TrapKind::Overflow);
        }
        if (lo.m > 0 && lo_mul.is_none()) || (hi.m < 0 && hi_mul.is_none()) {
            return Ok(Aligned::AlwaysTraps);
        }
        return Ok(Aligned::Range(
            lo_mul.unwrap_or(i128::MIN),
            hi_mul.unwrap_or(i128::MAX),
        ));
    }

    let drop =
        lo.s.checked_sub(scale)
            .ok_or_else(|| format!("scale mismatch {} vs {scale}", lo.s))?;
    let unit = num::pow10(drop).ok_or_else(|| format!("operand scale {} exceeds limit", lo.s))?;
    let (_, lo_ceil) = num::floor_ceil(lo.m, unit)
        .ok_or_else(|| format!("alignment overflow for scale {drop}"))?;
    let (hi_floor, _) = num::floor_ceil(hi.m, unit)
        .ok_or_else(|| format!("alignment overflow for scale {drop}"))?;
    let exact = lo.m == hi.m && lo.m.checked_rem(unit) == Some(0);
    if !exact {
        traps.insert(TrapKind::RoundingRequired);
    }
    if lo_ceil <= hi_floor {
        Ok(Aligned::Range(lo_ceil, hi_floor))
    } else {
        Ok(Aligned::AlwaysTraps)
    }
}

fn scaled_add(
    (left_lo, left_hi): (i128, i128),
    (right_lo, right_hi): (i128, i128),
    traps: &mut Traps,
) -> (i128, i128) {
    let lo = left_lo.checked_add(right_lo);
    let hi = left_hi.checked_add(right_hi);
    if lo.is_none() || hi.is_none() {
        traps.insert(TrapKind::Overflow);
    }
    (
        left_lo.saturating_add(right_lo),
        left_hi.saturating_add(right_hi),
    )
}

fn scaled_sub(
    (left_lo, left_hi): (i128, i128),
    (right_lo, right_hi): (i128, i128),
    traps: &mut Traps,
) -> (i128, i128) {
    let lo = left_lo.checked_sub(right_hi);
    let hi = left_hi.checked_sub(right_lo);
    if lo.is_none() || hi.is_none() {
        traps.insert(TrapKind::Overflow);
    }
    (
        left_lo.saturating_sub(right_hi),
        left_hi.saturating_sub(right_lo),
    )
}

fn scaled_mul(
    (left_lo, left_hi): (i128, i128),
    (right_lo, right_hi): (i128, i128),
    factor: i128,
    rounding: Rounding,
    traps: &mut Traps,
) -> Result<(i128, i128), String> {
    let mut prod_lo = i128::MAX;
    let mut prod_hi = i128::MIN;
    let mut overflow = false;
    for left_val in [left_lo, left_hi] {
        for right_val in [right_lo, right_hi] {
            if left_val.checked_mul(right_val).is_none() {
                overflow = true;
            }
            let sat = left_val.saturating_mul(right_val);
            prod_lo = prod_lo.min(sat);
            prod_hi = prod_hi.max(sat);
        }
    }
    if overflow {
        traps.insert(TrapKind::Overflow);
    }

    if rounding == Rounding::Refuse {
        let always_exact = factor == 1
            || (left_lo == left_hi && left_lo.checked_rem(factor) == Some(0))
            || (right_lo == right_hi && right_lo.checked_rem(factor) == Some(0))
            || (!overflow && prod_lo == prod_hi && prod_lo.checked_rem(factor) == Some(0));
        if !always_exact {
            traps.insert(TrapKind::RoundingRequired);
        }
        let (_, lo_ceil) = num::floor_ceil(prod_lo, factor)
            .ok_or_else(|| "scaled multiply quotient overflow".to_owned())?;
        let (hi_floor, _) = num::floor_ceil(prod_hi, factor)
            .ok_or_else(|| "scaled multiply quotient overflow".to_owned())?;
        return Ok(if lo_ceil <= hi_floor {
            (lo_ceil, hi_floor)
        } else {
            (0, 0)
        });
    }

    let res_lo = match rounded_quotient(rounding, prod_lo, factor) {
        Ok(value) => value,
        Err(kind) => {
            traps.insert(kind);
            0_i128.saturating_sub(MAX_MANTISSA)
        }
    };
    let res_hi = match rounded_quotient(rounding, prod_hi, factor) {
        Ok(value) => value,
        Err(kind) => {
            traps.insert(kind);
            MAX_MANTISSA
        }
    };
    Ok((res_lo, res_hi))
}

fn halves(lo: i128, hi: i128) -> Vec<(i128, i128)> {
    if lo > 0 || hi < 0 {
        return vec![(lo, hi)];
    }
    let mut out = Vec::new();
    if lo < 0 {
        out.push((lo, -1));
    }
    if hi > 0 {
        out.push((1, hi));
    }
    out
}

fn scaled_div(
    (left_lo, left_hi): (i128, i128),
    (right_lo, right_hi): (i128, i128),
    factor: i128,
    rounding: Rounding,
    traps: &mut Traps,
) -> (i128, i128) {
    let div_lo_checked = left_lo.checked_mul(factor);
    let div_hi_checked = left_hi.checked_mul(factor);
    if div_lo_checked.is_none() || div_hi_checked.is_none() {
        traps.insert(TrapKind::Overflow);
    }
    if (left_lo > 0 && div_lo_checked.is_none()) || (left_hi < 0 && div_hi_checked.is_none()) {
        return (0, 0);
    }
    let div_lo = left_lo.saturating_mul(factor);
    let div_hi = left_hi.saturating_mul(factor);

    if right_lo <= 0 && right_hi >= 0 {
        traps.insert(TrapKind::DivByZero);
    }

    let div_no_overflow = div_lo_checked.is_some() && div_hi_checked.is_some();
    let mut range: Option<(i128, i128)> = None;
    let mut overflow = false;
    let mut exact = true;

    for (den_lo, den_hi) in halves(right_lo, right_hi) {
        if rounding == Rounding::Refuse {
            let half_exact = (div_lo == 0 && div_hi == 0)
                || (den_lo == den_hi && factor.checked_rem(den_lo) == Some(0))
                || (div_no_overflow
                    && div_lo == div_hi
                    && den_lo == den_hi
                    && div_lo.checked_rem(den_lo) == Some(0));
            exact &= half_exact;
        }
        for num_val in [div_lo, div_hi] {
            for den_val in [den_lo, den_hi] {
                if rounding == Rounding::Refuse {
                    match num::floor_ceil(num_val, den_val) {
                        Some((floor, ceil)) => {
                            range =
                                Some(range.map_or((floor, ceil), |(lo, hi)| {
                                    (lo.min(floor), hi.max(ceil))
                                }));
                        }
                        None => overflow = true,
                    }
                } else {
                    match rounded_quotient(rounding, num_val, den_val) {
                        Ok(quotient) => {
                            range = Some(range.map_or((quotient, quotient), |(lo, hi)| {
                                (lo.min(quotient), hi.max(quotient))
                            }));
                        }
                        Err(kind) => {
                            if kind == TrapKind::Overflow {
                                overflow = true;
                            } else {
                                traps.insert(kind);
                            }
                        }
                    }
                }
            }
        }
    }

    if overflow {
        traps.insert(TrapKind::Overflow);
        range = Some((0_i128.saturating_sub(MAX_MANTISSA), MAX_MANTISSA));
    }
    if rounding == Rounding::Refuse && !exact {
        traps.insert(TrapKind::RoundingRequired);
    }
    range.unwrap_or((0, 0))
}

const fn quotient_trap(refusal: QuotientRefusal) -> TrapKind {
    match refusal {
        QuotientRefusal::ZeroDivisor => TrapKind::DivByZero,
        QuotientRefusal::Overflow => TrapKind::Overflow,
        QuotientRefusal::Inexact => TrapKind::RoundingRequired,
    }
}

const fn rounded_quotient(
    rounding: Rounding,
    numerator: i128,
    denominator: i128,
) -> Result<i128, TrapKind> {
    match scaled::rounded_quotient(rounding, numerator, denominator) {
        Ok(value) => Ok(value),
        Err(refusal) => Err(quotient_trap(refusal)),
    }
}

pub(super) fn join(acc: Option<Abs>, next: &Abs, at: Option<ValueId>) -> Result<Abs, CheckError> {
    match acc {
        None => Ok(next.clone()),
        Some(prev) => prev.join(next).ok_or_else(|| CheckError {
            at,
            code: ErrorCode::Type,
            detail: format!("{prev:?} and {next:?} differ"),
        }),
    }
}

#[doc = " A `unique` table must be proven disjoint over its reachable scrutinees;"]
#[doc = " a report the match budget cut short proves nothing and refuses."]
pub(super) fn unique(
    table_id: TableId,
    report: &MatchReport,
    at: Option<ValueId>,
) -> Result<(), CheckError> {
    if let Exhaustiveness::TooLarge { bound } = report.exhaustiveness {
        return Err(CheckError {
            at,
            code: ErrorCode::Overlap,
            detail: format!("{table_id:?}: disjointness exceeds the match budget of {bound}"),
        });
    }
    match report.overlaps.first() {
        Some([first, second]) => Err(CheckError {
            at,
            code: ErrorCode::Overlap,
            detail: format!("{table_id:?}: arms {first:?} and {second:?} overlap"),
        }),
        None => Ok(()),
    }
}
