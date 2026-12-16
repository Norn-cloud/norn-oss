#![doc = " Exact fixed-point decimals: a decimal literal as signed `i128` units of"]
#![doc = " `10^-scale`."]

use norn_ir::entity_v2::property::DecimalLiteral;

#[doc = " Precomputed powers of 10 from `10^0` through `10^38` (all powers fitting in `i128`)."]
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

#[doc = " Return `10^exp` when it fits in `i128`."]
#[inline]
#[must_use]
pub(crate) fn pow10(exp: u32) -> Option<i128> {
    usize::try_from(exp)
        .ok()
        .and_then(|idx| POW10.get(idx).copied())
}

#[doc = " Which way a literal with more fraction digits than the scale goes."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Round {
    #[doc = " The greatest unit at or below the literal."]
    Floor,
    #[doc = " The least unit at or above the literal."]
    Ceil,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParseRound {
    Floor,
    Ceil,
    Exact,
}

fn parse_units(literal: &str, scale: u8, mode: ParseRound) -> Option<i128> {
    let (negative, body) = literal
        .strip_prefix('-')
        .map_or((false, literal), |rest| (true, rest));
    let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
    let digits_only = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    let fraction_ok = !body.contains('.') || !fraction.is_empty();
    if whole.is_empty() || !digits_only(whole) || !digits_only(fraction) || !fraction_ok {
        return None;
    }
    let mut mantissa: i128 = 0;
    for byte in whole.bytes().chain(fraction.bytes()) {
        let digit = i128::from(byte.checked_sub(b'0')?);
        mantissa = mantissa.checked_mul(10)?.checked_add(digit)?;
    }
    if negative {
        mantissa = mantissa.checked_neg()?;
    }
    let digits = u32::try_from(fraction.len()).ok()?;
    let scale = u32::from(scale);
    if let Some(widen) = scale.checked_sub(digits) {
        return mantissa.checked_mul(pow10(widen)?);
    }
    let divisor = pow10(digits.checked_sub(scale)?)?;
    let floor = mantissa.checked_div_euclid(divisor)?;
    let exact = mantissa.checked_rem_euclid(divisor)? == 0;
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

#[doc = " `literal` (an optional `-`, digits, and an optional `.` fraction) as units"]
#[doc = " of `10^-scale`, rounded by `round` when it has more fraction digits than"]
#[doc = " `scale`."]
#[doc = ""]
#[doc = " `None` when the literal is malformed or its units do not fit an `i128`."]
#[must_use]
pub fn to_units(literal: &str, scale: u8, round: Round) -> Option<i128> {
    let mode = match round {
        Round::Floor => ParseRound::Floor,
        Round::Ceil => ParseRound::Ceil,
    };
    parse_units(literal, scale, mode)
}

#[doc = " `literal` as units of `10^-scale` when it is exactly representable there."]
#[doc = " Parses in a single pass without double-parsing."]
#[must_use]
pub fn to_units_exact(literal: &str, scale: u8) -> Option<i128> {
    parse_units(literal, scale, ParseRound::Exact)
}

#[doc = " Rescale an exact `(mantissa, from_scale)` decimal into units of `10^-to_scale`"]
#[doc = " without any string formatting or parsing. Returns `None` if rescaling would"]
#[doc = " lose fractional precision or overflow `i128`."]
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
    if mantissa.checked_rem(divisor)? != 0 {
        return None;
    }
    mantissa.checked_div(divisor)
}

#[doc = " `units` of `10^-scale` as a literal with exactly `scale` fraction digits."]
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

#[doc = " A point inside `[lo, hi]`: the midpoint, rounded toward `lo`."]
#[must_use]
pub(crate) fn midpoint(lo: i128, hi: i128) -> i128 {
    hi.checked_sub(lo)
        .and_then(|span| span.checked_div(2))
        .and_then(|half| lo.checked_add(half))
        .unwrap_or(lo)
}
