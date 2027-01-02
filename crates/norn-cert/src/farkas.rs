use crate::cert_core;
use crate::{CertError, LinearInequality};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Multiplier {
    numerator: i128,
    denominator: i128,
}

const MAX_COMPONENT: i128 = 0x7fff_ffff_ffff_ffff;

pub(crate) fn parse_multiplier(text: &str) -> Option<Multiplier> {
    if text == "0" {
        return Some(Multiplier {
            numerator: 0,
            denominator: 1,
        });
    }
    if text == "1" {
        return Some(Multiplier {
            numerator: 1,
            denominator: 1,
        });
    }
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (numerator_text, denominator_text) = match unsigned.split_once('/') {
        Some((numerator, denominator)) => (numerator, Some(denominator)),
        None => (unsigned, None),
    };
    let magnitude = parse_natural(numerator_text)?;
    let denominator = match denominator_text {
        Some(digits) => parse_natural(digits)?,
        None => 1,
    };
    let reduced = gcd(magnitude, denominator)? == 1;
    let canonical_zero = magnitude != 0 || (!negative && denominator_text.is_none());
    let explicit_one = denominator_text.is_some() && denominator == 1;
    if denominator == 0 || !reduced || !canonical_zero || explicit_one {
        return None;
    }
    let numerator = if negative {
        magnitude.checked_neg()?
    } else {
        magnitude
    };
    Some(Multiplier {
        numerator,
        denominator,
    })
}

fn parse_natural(digits: &str) -> Option<i128> {
    let mut bytes = digits.bytes();
    let first = bytes.next()?;
    if first == b'0' {
        return bytes.next().is_none().then_some(0);
    }
    let mut value = 0_i128;
    for byte in std::iter::once(first).chain(bytes) {
        if !byte.is_ascii_digit() {
            return None;
        }
        let digit = byte.checked_sub(b'0')?;
        value = value.checked_mul(10)?.checked_add(i128::from(digit))?;
        if value > MAX_COMPONENT {
            return None;
        }
    }
    Some(value)
}

fn gcd(mut a: i128, mut b: i128) -> Option<i128> {
    while b != 0 {
        let remainder = a.checked_rem(b)?;
        a = b;
        b = remainder;
    }
    Some(a)
}

fn lcm(a: i128, b: i128) -> Result<i128, CertError> {
    let divisor = gcd(a, b).ok_or(CertError::ArithmeticOverflow)?;
    a.checked_div(divisor)
        .and_then(|quotient| quotient.checked_mul(b))
        .ok_or(CertError::ArithmeticOverflow)
}

pub(crate) fn scale_multipliers(multipliers: &[String]) -> Result<(i128, Vec<i128>), CertError> {
    let parsed = multipliers
        .iter()
        .enumerate()
        .map(|(index, text)| parse_multiplier(text).ok_or(CertError::MalformedRational { index }))
        .collect::<Result<Vec<_>, _>>()?;
    let common = parsed.iter().try_fold(1_i128, |acc, multiplier| {
        if multiplier.denominator == 1 {
            Ok(acc)
        } else {
            lcm(acc, multiplier.denominator)
        }
    })?;
    let mut scaled = Vec::with_capacity(parsed.len());
    for multiplier in &parsed {
        let value = if multiplier.numerator == 0 {
            0_i128
        } else if multiplier.denominator == 1 {
            common
                .checked_mul(multiplier.numerator)
                .ok_or(CertError::ArithmeticOverflow)?
        } else {
            common
                .checked_div(multiplier.denominator)
                .and_then(|factor| factor.checked_mul(multiplier.numerator))
                .ok_or(CertError::ArithmeticOverflow)?
        };
        scaled.push(value);
    }
    Ok((common, scaled))
}

pub(crate) fn check(
    multipliers: &[String],
    inequalities: &[LinearInequality],
    variables: usize,
) -> Result<(), CertError> {
    let (_common, scaled) = scale_multipliers(multipliers)?;
    let rows: Vec<Vec<i128>> = inequalities
        .iter()
        .map(|inequality| {
            inequality
                .coefficients
                .iter()
                .copied()
                .map(i128::from)
                .collect()
        })
        .collect();
    let rhs: Vec<i128> = inequalities
        .iter()
        .map(|inequality| i128::from(inequality.constant))
        .collect();
    if rows.iter().any(|row| row.len() != variables) {
        return Err(CertError::MalformedShape);
    }
    if cert_core::verify_farkas_matrix(&rows, &rhs, &scaled) {
        return Ok(());
    }
    if rows.is_empty() {
        return Err(CertError::NonNegativeConstant);
    }
    if rows.len() != scaled.len() {
        return Err(CertError::MalformedShape);
    }
    let mut uncancelled = None;
    for variable in 0..variables {
        let Some(sum) = cert_core::farkas_column_sum(&rows, &scaled, variable) else {
            return Err(CertError::ArithmeticOverflow);
        };
        if sum != 0 && uncancelled.is_none() {
            uncancelled = Some(variable);
        }
    }
    if cert_core::farkas_weighted_sum(&rhs, &scaled).is_none() {
        return Err(CertError::ArithmeticOverflow);
    }
    let first_negative = scaled.iter().position(|multiplier| *multiplier < 0);
    Err(match (first_negative, uncancelled) {
        (Some(index), _) => CertError::NegativeMultiplier { index },
        (None, Some(variable)) => CertError::VariableNotCancelled { variable },
        (None, None) => CertError::NonNegativeConstant,
    })
}
