use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::Deserialize;

use crate::ir::{MAX_SCALED_SCALE, ScaledOp};
use crate::{Fault, Result};

/// Maximum 96-bit decimal mantissa magnitude (`2^96 - 1`), matching Core's
/// fixed-precision decimal bound without linking production crates.
pub(crate) const MAX_SCALED_MANTISSA: i128 = (1_i128 << 96) - 1;

/// Maximum decimal scale accepted by Core's 96-bit decimal representation.
pub(crate) const MAX_DEC_SCALE: u8 = 28;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rounding {
    #[default]
    Refuse,
    TowardZero,
    HalfEven,
    HalfAwayFromZero,
    Floor,
}

#[derive(Clone, Copy, Debug)]
pub struct Dec {
    pub mantissa: i128,
    pub scale: u8,
}

impl FromStr for Dec {
    type Err = Fault;

    fn from_str(text: &str) -> Result<Self> {
        let digits = text.strip_prefix('-').unwrap_or(text);
        let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        if whole.is_empty()
            || text.ends_with('.')
            || !whole.bytes().all(|c| c.is_ascii_digit())
            || !fraction.bytes().all(|c| c.is_ascii_digit())
        {
            return Err(Fault::Code("decimal"));
        }
        let mantissa = text
            .replace('.', "")
            .parse()
            .map_err(Fault::number("overflow"))?;
        let scale = u8::try_from(fraction.len()).map_err(Fault::number("overflow"))?;
        Ok(Self { mantissa, scale })
    }
}

impl fmt::Display for Dec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scale = usize::from(self.scale);
        let digits = format!(
            "{:0width$}",
            self.mantissa.unsigned_abs(),
            width = scale + 1
        );
        let (whole, frac) = digits.split_at(digits.len() - scale);
        if self.mantissa < 0 {
            f.write_str("-")?;
        }
        f.write_str(whole)?;
        if scale > 0 {
            write!(f, ".{frac}")?;
        }
        Ok(())
    }
}

impl Ord for Dec {
    fn cmp(&self, other: &Self) -> Ordering {
        let sign = self.mantissa.signum().cmp(&other.mantissa.signum());
        if !sign.is_eq() || self.mantissa == 0 {
            return sign;
        }
        let a = self.mantissa.unsigned_abs().to_string();
        let b = other.mantissa.unsigned_abs().to_string();
        let order = (a.len() + usize::from(other.scale))
            .cmp(&(b.len() + usize::from(self.scale)))
            .then_with(|| {
                let width = a.len().max(b.len());
                format!("{a:0<width$}").cmp(&format!("{b:0<width$}"))
            });
        if self.mantissa < 0 {
            order.reverse()
        } else {
            order
        }
    }
}

impl PartialOrd for Dec {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Dec {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Dec {}

impl From<i64> for Dec {
    fn from(n: i64) -> Self {
        Self {
            mantissa: i128::from(n),
            scale: 0,
        }
    }
}

// One digit of long division. The remainder always stays below the denominator,
// including when multiplying the numerator by ten would overflow.
fn digit(rem: u128, den: u128) -> (u128, u128) {
    let (mut value, mut carry) = (0, 0);
    for _ in 0..10 {
        if value >= den - rem {
            value -= den - rem;
            carry += 1;
        } else {
            value += rem;
        }
    }
    (carry, value)
}

pub(crate) fn signed(n: u128, negative: bool) -> Result<i128> {
    if negative && n == i128::MIN.unsigned_abs() {
        return Ok(i128::MIN);
    }
    let n = i128::try_from(n).map_err(Fault::number("overflow"))?;
    Ok(if negative { -n } else { n })
}

fn pow10(exp: u8) -> Option<i128> {
    10_i128.checked_pow(u32::from(exp))
}

fn normalize_parts(mut mantissa: i128, mut scale: u8) -> (i128, u8) {
    if mantissa == 0 {
        return (0, 0);
    }
    while scale > 0 {
        let Some(rem) = mantissa.checked_rem(10) else {
            break;
        };
        if rem != 0 {
            break;
        }
        let Some(next) = mantissa.checked_div(10) else {
            break;
        };
        mantissa = next;
        scale -= 1;
    }
    (mantissa, scale)
}

fn scaled_coefficient(scale: u8, value: Dec) -> Result<i128> {
    let (mantissa, norm_scale) = normalize_parts(value.mantissa, value.scale);
    if scale > MAX_SCALED_SCALE {
        return Err(Fault::Code("type"));
    }
    let places = scale
        .checked_sub(norm_scale)
        .ok_or(Fault::Code("rounding-required"))?;
    let factor = pow10(places).ok_or(Fault::Code("overflow"))?;
    mantissa.checked_mul(factor).ok_or(Fault::Code("overflow"))
}

pub(crate) fn rounded_quotient(
    rounding: Rounding,
    numerator: i128,
    denominator: i128,
) -> Result<i128> {
    if denominator == 0 {
        return Err(Fault::Code("div-by-zero"));
    }
    let quotient = numerator
        .checked_div(denominator)
        .ok_or(Fault::Code("overflow"))?;
    let remainder = numerator
        .checked_rem(denominator)
        .ok_or(Fault::Code("overflow"))?;
    if remainder == 0 {
        return Ok(quotient);
    }
    let same_sign = (numerator < 0) == (denominator < 0);
    let round_away = match rounding {
        Rounding::Refuse => return Err(Fault::Code("rounding-required")),
        Rounding::TowardZero => false,
        Rounding::Floor => !same_sign,
        Rounding::HalfEven | Rounding::HalfAwayFromZero => {
            let magnitude = remainder.unsigned_abs();
            let complement = denominator
                .unsigned_abs()
                .checked_sub(magnitude)
                .ok_or(Fault::Code("overflow"))?;
            let tie_rounds = match rounding {
                Rounding::HalfAwayFromZero => true,
                Rounding::HalfEven => quotient.checked_rem(2) != Some(0),
                Rounding::Refuse | Rounding::TowardZero | Rounding::Floor => false,
            };
            magnitude > complement || (magnitude == complement && tie_rounds)
        }
    };
    if round_away {
        let direction = if same_sign { 1_i128 } else { -1_i128 };
        quotient
            .checked_add(direction)
            .ok_or(Fault::Code("overflow"))
    } else {
        Ok(quotient)
    }
}

impl Dec {
    /// Divide and quantize once at the requested scale.
    ///
    /// # Errors
    /// Returns division by zero, required rounding or overflow.
    pub fn div(self, rhs: Self, scale: u8, mode: Rounding) -> Result<Self> {
        let (num, den) = (self.mantissa.unsigned_abs(), rhs.mantissa.unsigned_abs());
        if den == 0 {
            return Err(Fault::Code("div-by-zero"));
        }
        let negative = (self.mantissa < 0) != (rhs.mantissa < 0);
        let shift = i16::from(scale) + i16::from(rhs.scale) - i16::from(self.scale);
        let (mut q, mut rem) = (num / den, num % den);
        for _ in 0..shift {
            let (d, next) = digit(rem, den);
            q = q
                .checked_mul(10)
                .and_then(|v| v.checked_add(d))
                .ok_or(Fault::Code("overflow"))?;
            rem = next;
        }
        let mut tail = rem != 0;
        let mut half = rem.cmp(&(den - rem));
        for _ in shift..0 {
            let d = q % 10;
            half = (d, tail).cmp(&(5, false));
            tail |= d != 0;
            q /= 10;
        }
        let up = match mode {
            Rounding::Refuse if tail => return Err(Fault::Code("rounding-required")),
            Rounding::Refuse | Rounding::TowardZero => false,
            Rounding::Floor => negative && tail,
            Rounding::HalfEven => half.is_gt() || (half.is_eq() && q % 2 == 1),
            Rounding::HalfAwayFromZero => !half.is_lt(),
        };
        let magnitude = q
            .checked_add(u128::from(up))
            .ok_or(Fault::Code("overflow"))?;
        let mantissa = signed(magnitude, negative)?;
        Ok(Self { mantissa, scale })
    }

    /// # Errors
    /// Returns overflow or required rounding when changing the fixed scale.
    pub fn rescale(self, scale: u8, mode: Rounding) -> Result<Self> {
        if self.scale == scale {
            Ok(self)
        } else {
            self.div(Self::from(1), scale, mode)
        }
    }

    /// # Errors
    /// Reports overflow when the sum does not fit the finer operand scale.
    pub fn checked_add(self, rhs: Self) -> Result<Self> {
        self.combine(rhs, false)
    }

    /// # Errors
    /// Reports overflow when the difference does not fit the finer operand scale.
    pub fn checked_sub(self, rhs: Self) -> Result<Self> {
        self.combine(rhs, true)
    }

    fn combine(self, rhs: Self, subtract: bool) -> Result<Self> {
        let scale = self.scale.max(rhs.scale);
        let magnitude = |d: Self| {
            (d.scale..scale).try_fold(d.mantissa.unsigned_abs(), |n, _| {
                n.checked_mul(10).ok_or(Fault::Code("overflow"))
            })
        };
        let (a, b) = (magnitude(self)?, magnitude(rhs)?);
        let (left_neg, right_neg) = (self.mantissa < 0, (rhs.mantissa < 0) != subtract);
        // Only one operand is upscaled. If that magnitude exceeds u128,
        // even subtracting the largest signed magnitude cannot bring it back into range.
        let mantissa = if left_neg == right_neg {
            signed(a.checked_add(b).ok_or(Fault::Code("overflow"))?, left_neg)?
        } else if a >= b {
            signed(a - b, left_neg)?
        } else {
            signed(b - a, right_neg)?
        };
        Ok(Self { mantissa, scale })
    }

    /// # Errors
    /// Reports an unrepresentable scale or product mantissa.
    pub fn checked_mul(self, rhs: Self) -> Result<Self> {
        Ok(Self {
            mantissa: self
                .mantissa
                .checked_mul(rhs.mantissa)
                .ok_or(Fault::Code("overflow"))?,
            scale: self
                .scale
                .checked_add(rhs.scale)
                .ok_or(Fault::Code("overflow"))?,
        })
    }

    pub(crate) fn arithmetic(self, rhs: Self, op: &str) -> Result<Self> {
        match op {
            "add" => self.checked_add(rhs),
            "sub" => self.checked_sub(rhs),
            "mul" => self.checked_mul(rhs),
            _ => Err(Fault::Code("operator")),
        }
    }

    /// Exact decimal product over 96-bit operands, returning `None` when the
    /// product mantissa exceeds 96 bits.
    ///
    /// # Errors
    /// Returns `overflow` when an operand exceeds Core's 96-bit/`0..=28` bound
    /// or `type` when the summed scale exceeds `28`.
    pub(crate) fn try_mul(self, rhs: Self) -> Result<Option<Self>> {
        self.validate_scaled()?;
        rhs.validate_scaled()?;
        let scale = self.scale.checked_add(rhs.scale);
        let Some(scale) = scale.filter(|&s| s <= MAX_DEC_SCALE) else {
            return Err(Fault::Code("type"));
        };
        let Some(mantissa) = self.mantissa.checked_mul(rhs.mantissa) else {
            return Ok(None);
        };
        if !(-MAX_SCALED_MANTISSA..=MAX_SCALED_MANTISSA).contains(&mantissa) {
            return Ok(None);
        }
        Ok(Some(Self { mantissa, scale }))
    }

    /// All representable nearest quotients at the common operand scale, in
    /// ascending order. Zero divisors and out-of-range quotients return `[]`.
    ///
    /// # Errors
    /// Returns `overflow` when an operand exceeds Core's 96-bit/`0..=28` bound
    /// or `type` when operand scales differ.
    pub(crate) fn nearest_quotients(self, rhs: Self) -> Result<Vec<Self>> {
        self.validate_scaled()?;
        rhs.validate_scaled()?;
        if self.scale != rhs.scale {
            return Err(Fault::Code("type"));
        }
        let den = rhs.mantissa.unsigned_abs();
        if den == 0 {
            return Ok(Vec::new());
        }
        let max = MAX_SCALED_MANTISSA.unsigned_abs();
        let num = self.mantissa.unsigned_abs();
        let (mut q, mut rem) = (num / den, num % den);
        for _ in 0..self.scale {
            let (d, next) = digit(rem, den);
            let Some(shifted) = q.checked_mul(10).and_then(|v| v.checked_add(d)) else {
                return Ok(Vec::new());
            };
            if shifted > max {
                return Ok(Vec::new());
            }
            q = shifted;
            rem = next;
        }
        let negative = (self.mantissa < 0) != (rhs.mantissa < 0);
        let make = |mag: u128| -> Result<Self> {
            Ok(Self {
                mantissa: signed(mag, negative)?,
                scale: self.scale,
            })
        };
        let mut out = Vec::with_capacity(2);
        let cmp_half = rem.cmp(&(den - rem));
        if !cmp_half.is_gt() {
            out.push(make(q)?);
        }
        if !cmp_half.is_lt() && q < max {
            out.push(make(q + 1)?);
        }
        if negative {
            out.reverse();
        }
        Ok(out)
    }

    /// Verify that this decimal fits Core's 96-bit mantissa and `0..=28` scale
    /// bound at its declared scale, before stripping trailing fractional zeros.
    pub(crate) fn validate_scaled(self) -> Result<()> {
        if !(-MAX_SCALED_MANTISSA..=MAX_SCALED_MANTISSA).contains(&self.mantissa)
            || self.scale > MAX_DEC_SCALE
        {
            return Err(Fault::Code("overflow"));
        }
        Ok(())
    }

    /// Checked fixed-scale binary operation over 96-bit decimal operands with
    /// exact `i128` intermediates and a 96-bit final decimal bound (`scale <= 18`).
    ///
    /// # Errors
    /// Returns `type` for `scale > 18`, `rounding-required` when an operand is
    /// finer than `scale` or `Rounding::Refuse` sees a non-zero remainder,
    /// `div-by-zero` for a zero divisor after checked dividend scaling, or
    /// `overflow` when an operand exceeds Core's 96-bit/`0..=28` bound at its
    /// declared scale, an intermediate exceeds `i128`, or the final mantissa
    /// exceeds 96 bits.
    pub(crate) fn scaled_binary(
        self,
        rhs: Self,
        op: ScaledOp,
        scale: u8,
        rounding: Rounding,
    ) -> Result<Self> {
        if scale > MAX_SCALED_SCALE {
            return Err(Fault::Code("type"));
        }
        self.validate_scaled()?;
        rhs.validate_scaled()?;
        let left = scaled_coefficient(scale, self)?;
        let right = scaled_coefficient(scale, rhs)?;
        let factor = pow10(scale).ok_or(Fault::Code("overflow"))?;
        let checked = match op {
            ScaledOp::Add => left.checked_add(right).ok_or(Fault::Code("overflow"))?,
            ScaledOp::Subtract => left.checked_sub(right).ok_or(Fault::Code("overflow"))?,
            ScaledOp::Multiply => {
                let product = left.checked_mul(right).ok_or(Fault::Code("overflow"))?;
                rounded_quotient(rounding, product, factor)?
            }
            ScaledOp::Divide => {
                let dividend = left.checked_mul(factor).ok_or(Fault::Code("overflow"))?;
                rounded_quotient(rounding, dividend, right)?
            }
        };
        let out = Self {
            mantissa: checked,
            scale,
        };
        out.validate_scaled()?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {

    fn check_oracle<T, E>(
        domain: impl IntoIterator<Item = T>,
        law: impl FnMut(T) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut cases = domain.into_iter().peekable();
        assert!(cases.peek().is_some(), "empty oracle domain");
        cases.try_for_each(law)
    }
    use std::cmp::Ordering;

    use super::{Dec, Rounding};

    #[test]
    fn scaling_handles_full_width_and_deep_fractional_places() -> crate::Result<()> {
        check_oracle(40..=u8::MAX, |scale| -> crate::Result<()> {
            let smallest = Dec { mantissa: 1, scale };
            assert_eq!(smallest.to_string().parse::<Dec>()?, smallest);
            let extreme = Dec {
                mantissa: i128::MIN,
                scale: 0,
            };
            assert_eq!(
                extreme.div(extreme, 2, Rounding::Refuse)?.to_string(),
                "1.00"
            );
            assert_eq!(extreme.div(Dec::from(1), 0, Rounding::Refuse)?, extreme);
            assert!(smallest < Dec::from(1));
            assert_eq!(smallest.rescale(0, Rounding::HalfEven)?, Dec::from(0));
            assert_eq!(
                smallest.rescale(0, Rounding::Refuse).unwrap_err().code(),
                "rounding-required"
            );
            assert_eq!(
                extreme
                    .div(Dec::from(-1), 0, Rounding::Refuse)
                    .unwrap_err()
                    .code(),
                "overflow"
            );
            let zero = smallest.div(Dec::from(0), 0, Rounding::Floor);
            assert_eq!(zero.unwrap_err().code(), "div-by-zero");
            let coarse = Dec {
                mantissa: i128::MAX / 10 + 1,
                scale: 0,
            };
            let correction = Dec {
                mantissa: 3,
                scale: 1,
            };
            assert_eq!(coarse.checked_sub(correction)?.mantissa, i128::MAX);
            Ok(())
        })?;
        Ok(())
    }

    #[test]
    fn payroll_rounding_matches_integer_quotient_and_remainder() -> crate::Result<()> {
        check_oracle(1..=240_i64, |minutes| -> crate::Result<()> {
            for cents_per_hour in [1250, 1305, 1473, 1860] {
                let numerator = minutes * cents_per_hour;
                let (whole, remainder) = (numerator / 60, numerator % 60);
                let round_up = remainder > 30 || remainder == 30 && whole % 2 == 1;
                let expected = whole + i64::from(round_up);
                let paid = Dec::from(numerator).div(Dec::from(60), 0, Rounding::HalfEven)?;
                assert_eq!(paid, Dec::from(expected));
            }
            Ok(())
        })?;
        Ok(())
    }

    #[test]
    fn nearest_quotients_and_try_mul_match_rational_oracles() -> crate::Result<()> {
        check_oracle(0_u8..=2, |scale| -> crate::Result<()> {
            let ten = 10_i128.pow(u32::from(scale));
            for a in -12_i128..=12 {
                for b in -12_i128..=12 {
                    let left = Dec { mantissa: a, scale };
                    let right = Dec { mantissa: b, scale };
                    let got: Vec<(i128, u8)> = left
                        .nearest_quotients(right)?
                        .into_iter()
                        .map(|d| (d.mantissa, d.scale))
                        .collect();
                    if b == 0 {
                        assert!(got.is_empty());
                    } else {
                        let num = a * ten;
                        let den = b.abs();
                        let signed_num = if b < 0 { -num } else { num };
                        let floor = signed_num.div_euclid(den);
                        let rem = signed_num.rem_euclid(den);
                        let want: Vec<(i128, u8)> = match (rem * 2).cmp(&den) {
                            Ordering::Less => vec![(floor, scale)],
                            Ordering::Equal => vec![(floor, scale), (floor + 1, scale)],
                            Ordering::Greater => vec![(floor + 1, scale)],
                        };
                        assert_eq!(got, want);
                    }
                    let prod = left.try_mul(right)?.map(|d| (d.mantissa, d.scale));
                    assert_eq!(prod, Some((a * b, scale * 2)));
                }
            }
            Ok(())
        })?;
        Ok(())
    }
}
