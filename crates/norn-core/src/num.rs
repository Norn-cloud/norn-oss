//! Exact fixed-scale arithmetic on `i128` mantissas, shared by the analyzer
//! (on interval endpoints) and the evaluator (on values), so both agree on
//! every overflow, zero divisor and rounding site.

use std::cmp::Ordering;

use norn_ir::Rounding;
use norn_ir::v2::core::TrapKind;

/// The largest fraction-digit count a decimal may carry.
pub const MAX_SCALE: u8 = 28;

/// The largest decimal mantissa magnitude: `2^96 - 1`.
pub const MAX_MANTISSA: i128 = 79_228_162_514_264_337_593_543_950_335;

/// A mantissa at a scale: the number `m / 10^s`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Num {
    pub(crate) m: i128,
    pub(crate) s: u8,
}

/// A checked arithmetic operator over aligned operands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arith {
    Add,
    Sub,
    Mul,
    Min,
    Max,
}

pub(crate) fn pow10(exp: u8) -> Option<i128> {
    10_i128.checked_pow(u32::from(exp))
}

pub(crate) fn bounded(m: Option<i128>) -> Result<i128, TrapKind> {
    match m {
        Some(value) if (-MAX_MANTISSA..=MAX_MANTISSA).contains(&value) => Ok(value),
        Some(_) | None => Err(TrapKind::Overflow),
    }
}

/// `m` at scale `from`, re-expressed exactly at the larger scale `to`.
pub(crate) fn upscale(m: i128, from: u8, to: u8) -> Result<i128, TrapKind> {
    let diff = to.checked_sub(from).ok_or(TrapKind::RoundingRequired)?;
    bounded(pow10(diff).and_then(|factor| m.checked_mul(factor)))
}

/// `a op b` at the common scale (`Mul`: the scale sum).
pub(crate) fn arith(op: Arith, lhs: Num, rhs: Num) -> Result<Num, TrapKind> {
    if op == Arith::Mul {
        let scale = lhs.s.checked_add(rhs.s).ok_or(TrapKind::Overflow)?;
        if scale > MAX_SCALE {
            return Err(TrapKind::Overflow);
        }
        return Ok(Num {
            m: bounded(lhs.m.checked_mul(rhs.m))?,
            s: scale,
        });
    }
    let scale = lhs.s.max(rhs.s);
    let left = upscale(lhs.m, lhs.s, scale)?;
    let right = upscale(rhs.m, rhs.s, scale)?;
    let out = match op {
        Arith::Add => bounded(left.checked_add(right))?,
        Arith::Sub => bounded(left.checked_sub(right))?,
        Arith::Min => left.min(right),
        Arith::Max | Arith::Mul => left.max(right),
    };
    Ok(Num { m: out, s: scale })
}

/// The exact order of two numbers at any scales.
pub(crate) fn compare(a: Num, b: Num) -> Option<Ordering> {
    Some(key(a)?.cmp(&key(b)?))
}

fn key(n: Num) -> Option<(i128, i128)> {
    let unit = pow10(n.s)?;
    let whole = n.m.checked_div_euclid(unit)?;
    let frac = n.m.checked_rem_euclid(unit)?;
    let spread = pow10(MAX_SCALE.checked_sub(n.s)?)?;
    Some((whole, frac.checked_mul(spread)?))
}

/// `floor(n / d)` and `ceil(n / d)` for a non-zero `d`.
pub(crate) fn floor_ceil(n: i128, d: i128) -> Option<(i128, i128)> {
    let q = n.checked_div(d)?;
    if n.checked_rem(d)? == 0 {
        return Some((q, q));
    }
    if (n < 0) == (d < 0) {
        Some((q, q.checked_add(1)?))
    } else {
        Some((q.checked_sub(1)?, q))
    }
}

/// `n / d` rounded to an integer by `mode`.
pub(crate) fn round_div(n: i128, d: i128, mode: Rounding) -> Result<i128, TrapKind> {
    if d == 0 {
        return Err(TrapKind::DivByZero);
    }
    let (floor, ceil) = floor_ceil(n, d).ok_or(TrapKind::Overflow)?;
    if floor == ceil {
        return Ok(floor);
    }
    let toward_zero = if (n < 0) == (d < 0) { floor } else { ceil };
    let away = if toward_zero == floor { ceil } else { floor };
    match mode {
        Rounding::Refuse => Err(TrapKind::RoundingRequired),
        Rounding::TowardZero => Ok(toward_zero),
        Rounding::Floor => Ok(floor),
        Rounding::HalfEven | Rounding::HalfAwayFromZero => {
            let rem = n.checked_rem(d).and_then(i128::checked_abs);
            let den = d.checked_abs();
            let (rem, den) = rem.zip(den).ok_or(TrapKind::Overflow)?;
            let rest = den.checked_sub(rem).ok_or(TrapKind::Overflow)?;
            Ok(match rem.cmp(&rest) {
                Ordering::Equal
                    if mode == Rounding::HalfEven && toward_zero.checked_rem(2) == Some(0) =>
                {
                    toward_zero
                }
                Ordering::Less => toward_zero,
                Ordering::Greater | Ordering::Equal => away,
            })
        }
    }
}

/// The scaled numerator and denominator of `num / den` quantized to `scale`.
pub(crate) fn div_operands(num: Num, den: Num, scale: u8) -> Result<(i128, i128), TrapKind> {
    let target = scale.checked_add(den.s).ok_or(TrapKind::Overflow)?;
    let raise = |m: i128, by: u8| {
        pow10(by)
            .and_then(|factor| m.checked_mul(factor))
            .ok_or(TrapKind::Overflow)
    };
    match target.checked_sub(num.s) {
        Some(up) => Ok((raise(num.m, up)?, den.m)),
        None => Ok((num.m, raise(den.m, num.s.saturating_sub(target))?)),
    }
}

/// `num / den` quantized to `scale` digits by `mode`.
pub(crate) fn div(num: Num, den: Num, scale: u8, mode: Rounding) -> Result<i128, TrapKind> {
    if den.m == 0 {
        return Err(TrapKind::DivByZero);
    }
    let (n, d) = div_operands(num, den, scale)?;
    bounded(Some(round_div(n, d, mode)?))
}

/// `m` at scale `from` re-expressed at scale `to`, rounding by `mode` when
/// `to` is smaller.
pub(crate) fn rescale(m: i128, from: u8, to: u8, mode: Rounding) -> Result<i128, TrapKind> {
    match from.checked_sub(to) {
        None | Some(0) => upscale(m, from, to),
        Some(drop) => {
            let unit = pow10(drop).ok_or(TrapKind::Overflow)?;
            round_div(m, unit, mode)
        }
    }
}

/// Parse a canonical decimal literal at exactly `scale` digits; `None` when it
/// is malformed, has more fraction digits than `scale`, or exceeds the bound.
pub(crate) fn parse_at(text: &str, scale: u8) -> Option<i128> {
    if scale > MAX_SCALE {
        return None;
    }
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    if digits.ends_with('.') {
        return None;
    }
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let frac_len = u8::try_from(frac.len()).ok()?;
    let pad = scale.checked_sub(frac_len)?;
    let mut m: i128 = 0;
    for byte in whole.bytes().chain(frac.bytes()) {
        let digit = i128::from(byte.checked_sub(b'0')?);
        m = m.checked_mul(10)?.checked_add(digit)?;
    }
    let m = bounded(pow10(pad).and_then(|f| m.checked_mul(f))).ok()?;
    if negative { m.checked_neg() } else { Some(m) }
}

/// The canonical decimal text of `m` at scale `s`.
pub(crate) fn format_dec(m: i128, s: u8) -> String {
    let digits = m.unsigned_abs().to_string();
    let sign = if m < 0 { "-" } else { "" };
    let width = usize::from(s);
    if width == 0 {
        return format!("{sign}{digits}");
    }
    let padded = format!("{digits:0>len$}", len = width.saturating_add(1));
    let split = padded.len().saturating_sub(width);
    let (whole, frac) = padded.split_at(split);
    format!("{sign}{whole}.{frac}")
}
