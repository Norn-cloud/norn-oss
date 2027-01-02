use std::cmp::Ordering;

use norn_ir::entity_v2::property::DecimalLiteral;

const POW10: [i128; 39] = [
    1,
    10,
    100,
    1_000,
    10_000,
    100_000,
    1_000_000,
    10_000_000,
    100_000_000,
    1_000_000_000,
    10_000_000_000,
    100_000_000_000,
    1_000_000_000_000,
    10_000_000_000_000,
    100_000_000_000_000,
    1_000_000_000_000_000,
    10_000_000_000_000_000,
    100_000_000_000_000_000,
    1_000_000_000_000_000_000,
    10_000_000_000_000_000_000,
    100_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000,
    100_000_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000_000,
    100_000_000_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000_000_000,
    100_000_000_000_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000_000_000_000,
    100_000_000_000_000_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000_000_000_000_000,
    100_000_000_000_000_000_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000_000_000_000_000_000,
    100_000_000_000_000_000_000_000_000_000_000_000_000,
];

const U64_SAFE_MUL10: u64 = 1_844_674_407_370_955_160;

#[inline]
#[must_use]
pub(crate) fn pow10(exp: u32) -> Option<i128> {
    usize::try_from(exp)
        .ok()
        .and_then(|idx| POW10.get(idx).copied())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Round {
    Floor,
    Ceil,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParseRound {
    Floor,
    Ceil,
    Exact,
}

fn parse_units(literal: &str, scale: u8, mode: ParseRound) -> Option<i128> {
    let bytes = literal.as_bytes();
    let (negative, body) = match bytes.split_first() {
        Some((b'-', rest)) => (true, rest),
        Some(_) => (false, bytes),
        None => return None,
    };
    let mut small: u64 = 0;
    let mut wide_acc: i128 = 0;
    let mut wide = false;
    let mut saw_dot = false;
    let mut whole_digits: usize = 0;
    let mut frac_digits: usize = 0;
    for &byte in body {
        if byte == b'.' {
            if saw_dot {
                return None;
            }
            saw_dot = true;
            continue;
        }
        let digit = byte.checked_sub(b'0')?;
        if digit > 9 {
            return None;
        }
        if saw_dot {
            frac_digits = frac_digits.saturating_add(1);
        } else {
            whole_digits = whole_digits.saturating_add(1);
        }
        if !wide && small <= U64_SAFE_MUL10 {
            small = small.wrapping_mul(10).wrapping_add(u64::from(digit));
        } else {
            if !wide {
                wide_acc = i128::from(small);
                wide = true;
            }
            wide_acc = wide_acc.checked_mul(10)?.checked_add(i128::from(digit))?;
        }
    }
    if whole_digits == 0 || (saw_dot && frac_digits == 0) {
        return None;
    }
    let mut mantissa = if wide { wide_acc } else { i128::from(small) };
    if negative {
        mantissa = mantissa.checked_neg()?;
    }
    let digits = u32::try_from(frac_digits).ok()?;
    let scale = u32::from(scale);
    if let Some(widen) = scale.checked_sub(digits) {
        if widen == 0 {
            return Some(mantissa);
        }
        return mantissa.checked_mul(pow10(widen)?);
    }
    let divisor = pow10(digits.checked_sub(scale)?)?;
    let (floor, exact) =
        if let (Ok(m64), Ok(d64)) = (i64::try_from(mantissa), i64::try_from(divisor)) {
            let q = m64.checked_div(d64)?;
            let r = m64.checked_rem(d64)?;
            match r.cmp(&0) {
                Ordering::Equal => (i128::from(q), true),
                Ordering::Less => (i128::from(q).checked_sub(1)?, false),
                Ordering::Greater => (i128::from(q), false),
            }
        } else {
            let floor = mantissa.checked_div_euclid(divisor)?;
            let exact = mantissa.checked_rem_euclid(divisor)? == 0;
            (floor, exact)
        };
    match mode {
        ParseRound::Floor => Some(floor),
        ParseRound::Ceil => {
            if exact {
                Some(floor)
            } else {
                floor.checked_add(1)
            }
        }
        ParseRound::Exact => exact.then_some(floor),
    }
}

#[must_use]
pub fn to_units(literal: &str, scale: u8, round: Round) -> Option<i128> {
    let mode = match round {
        Round::Floor => ParseRound::Floor,
        Round::Ceil => ParseRound::Ceil,
    };
    parse_units(literal, scale, mode)
}

#[must_use]
pub fn to_units_exact(literal: &str, scale: u8) -> Option<i128> {
    parse_units(literal, scale, ParseRound::Exact)
}

#[inline]
#[must_use]
pub fn rescale_exact(mantissa: i128, from_scale: u8, to_scale: u8) -> Option<i128> {
    if from_scale == to_scale {
        return Some(mantissa);
    }
    if mantissa == 0 {
        return Some(0);
    }
    if let Some(widen) = to_scale.checked_sub(from_scale) {
        return mantissa.checked_mul(pow10(u32::from(widen))?);
    }
    let narrow = from_scale.checked_sub(to_scale)?;
    let divisor = pow10(u32::from(narrow))?;
    if let (Ok(m64), Ok(d64)) = (i64::try_from(mantissa), i64::try_from(divisor)) {
        let q = m64.checked_div(d64)?;
        if m64.checked_rem(d64)? != 0 {
            return None;
        }
        return Some(i128::from(q));
    }
    let q = mantissa.checked_div(divisor)?;
    if q.checked_mul(divisor)? != mantissa {
        return None;
    }
    Some(q)
}

#[must_use]
pub fn format_units(units: i128, scale: u8) -> DecimalLiteral {
    let digits = units.unsigned_abs().to_string();
    let width = usize::from(scale).saturating_add(1);
    let padded = format!("{digits:0>width$}");
    let split = padded.len().saturating_sub(usize::from(scale));
    let (whole, fraction) = padded
        .split_at_checked(split)
        .unwrap_or((padded.as_str(), ""));
    let sign = if units < 0 { "-" } else { "" };
    if fraction.is_empty() {
        DecimalLiteral(format!("{sign}{whole}"))
    } else {
        DecimalLiteral(format!("{sign}{whole}.{fraction}"))
    }
}

#[must_use]
pub(crate) fn midpoint(lo: i128, hi: i128) -> i128 {
    hi.checked_sub(lo)
        .and_then(|span| span.checked_div(2))
        .and_then(|half| lo.checked_add(half))
        .unwrap_or(lo)
}
