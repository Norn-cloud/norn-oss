//! Exact fixed-point decimals: a decimal literal as signed `i128` units of
//! `10^-scale`.

use norn_ir::entity_v2::property::DecimalLiteral;

/// Which way a literal with more fraction digits than the scale goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Round {
    /// The greatest unit at or below the literal.
    Floor,
    /// The least unit at or above the literal.
    Ceil,
}

/// `literal` (an optional `-`, digits, and an optional `.` fraction) as units
/// of `10^-scale`, rounded by `round` when it has more fraction digits than
/// `scale`.
///
/// `None` when the literal is malformed or its units do not fit an `i128`.
#[must_use]
pub fn to_units(literal: &str, scale: u8, round: Round) -> Option<i128> {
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
        return mantissa.checked_mul(10_i128.checked_pow(widen)?);
    }
    let divisor = 10_i128.checked_pow(digits.checked_sub(scale)?)?;
    let floor = mantissa.checked_div_euclid(divisor)?;
    let exact = mantissa.checked_rem_euclid(divisor)? == 0;
    if round == Round::Ceil && !exact {
        floor.checked_add(1)
    } else {
        Some(floor)
    }
}

/// `literal` as units of `10^-scale` when it is exactly representable there.
#[must_use]
pub fn to_units_exact(literal: &str, scale: u8) -> Option<i128> {
    let floor = to_units(literal, scale, Round::Floor)?;
    (to_units(literal, scale, Round::Ceil)? == floor).then_some(floor)
}

/// `units` of `10^-scale` as a literal with exactly `scale` fraction digits.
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

/// A point inside `[lo, hi]`: the midpoint, rounded toward `lo`.
#[must_use]
pub(crate) fn midpoint(lo: i128, hi: i128) -> i128 {
    hi.checked_sub(lo)
        .and_then(|span| span.checked_div(2))
        .and_then(|half| lo.checked_add(half))
        .unwrap_or(lo)
}
