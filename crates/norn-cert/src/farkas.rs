#![doc = " Exact Farkas certificate evidence: canonical multiplier parsing and the"]
#![doc = " integer combination the verified core decides on."]

use crate::cert_core::{self, Evidence};
use crate::{CertError, LinearInequality, count};

#[doc = " A canonical multiplier `numerator / denominator`, both within 63 bits."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Multiplier {
    numerator: i128,
    denominator: i128,
}

const MAX_COMPONENT: i128 = 0x7fff_ffff_ffff_ffff;

#[doc = " Parse a canonical reduced rational: `-?(0|[1-9][0-9]*)(/[1-9][0-9]*)?`,"]
#[doc = " with no `/1`, no `-0`, coprime components and each component within 63"]
#[doc = " bits. Anything else is `None`."]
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

#[doc = " Check parsed multipliers against `inequalities` (each `coefficients · x +"]
#[doc = " constant >= 0` over `variables` columns) by exact integer combination over"]
#[doc = " the common denominator. The caller has already checked the shape."]
pub(crate) fn check(
    multipliers: &[String],
    inequalities: &[LinearInequality],
    variables: usize,
) -> Result<(), CertError> {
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
    let mut columns = vec![0_i128; variables];
    let mut constant = 0_i128;
    for (multiplier, inequality) in parsed.iter().zip(inequalities) {
        if multiplier.numerator == 0 {
            continue;
        }
        let scaled = if multiplier.denominator == 1 {
            common
                .checked_mul(multiplier.numerator)
                .ok_or(CertError::ArithmeticOverflow)?
        } else {
            common
                .checked_div(multiplier.denominator)
                .and_then(|factor| factor.checked_mul(multiplier.numerator))
                .ok_or(CertError::ArithmeticOverflow)?
        };
        for (column, &coefficient) in columns.iter_mut().zip(&inequality.coefficients) {
            if coefficient != 0 {
                *column = multiply_add(*column, scaled, coefficient)?;
            }
        }
        if inequality.constant != 0 {
            constant = multiply_add(constant, scaled, inequality.constant)?;
        }
    }
    let negatives = parsed.iter().filter(|multiplier| multiplier.numerator < 0);
    let nonzero = columns.iter().filter(|column| **column != 0);
    let evidence =
        cert_core::farkas_evidence(count(negatives.count()), count(nonzero.count()), constant);
    if evidence == Evidence::Checked {
        return Ok(());
    }
    let first_negative = parsed
        .iter()
        .position(|multiplier| multiplier.numerator < 0);
    let uncancelled = columns.iter().position(|column| *column != 0);
    Err(match (first_negative, uncancelled) {
        (Some(index), _) => CertError::NegativeMultiplier { index },
        (None, Some(variable)) => CertError::VariableNotCancelled { variable },
        (None, None) => CertError::NonNegativeConstant,
    })
}

fn multiply_add(acc: i128, multiplier: i128, value: i64) -> Result<i128, CertError> {
    multiplier
        .checked_mul(i128::from(value))
        .and_then(|product| acc.checked_add(product))
        .ok_or(CertError::ArithmeticOverflow)
}
