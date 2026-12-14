use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::Deserialize;

use crate::ir::{MAX_SCALED_SCALE, ScaledOp};
use crate::{Fault, Result, ensure};

/// Maximum 96-bit decimal mantissa magnitude (`2^96 - 1`).
pub(crate) const MAX_SCALED_MANTISSA: i128 = (1_i128 << 96) - 1;
/// Maximum decimal scale accepted by Core's 96-bit decimal representation.
pub(crate) const MAX_DEC_SCALE: u8 = 28;
const OV: Fault = Fault::Code("overflow");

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
        let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
        ensure(
            !whole.is_empty()
                && !text.ends_with('.')
                && whole
                    .bytes()
                    .chain(frac.bytes())
                    .all(|c| c.is_ascii_digit()),
            "decimal",
        )?;
        let mut mag = 0_u128;
        for b in whole.bytes().chain(frac.bytes()) {
            mag = mag
                .checked_mul(10)
                .and_then(|v| v.checked_add(u128::from(b - b'0')))
                .ok_or(OV)?;
        }
        let mantissa = signed(mag, text.starts_with('-'))?;
        let scale = u8::try_from(frac.len()).map_err(Fault::number("overflow"))?;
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

fn u128_digits(mut n: u128, buf: &mut [u8; 39]) -> &[u8] {
    let mut i = 39;
    while n > 0 {
        i -= 1;
        buf[i] = (n % 10) as u8;
        n /= 10;
    }
    &buf[i..]
}

impl Ord for Dec {
    fn cmp(&self, other: &Self) -> Ordering {
        let sign = self.mantissa.signum().cmp(&other.mantissa.signum());
        if !sign.is_eq() || self.mantissa == 0 {
            return sign;
        }
        let (mut ab, mut bb) = ([0_u8; 39], [0_u8; 39]);
        let a = u128_digits(self.mantissa.unsigned_abs(), &mut ab);
        let b = u128_digits(other.mantissa.unsigned_abs(), &mut bb);
        let ord = (a.len() + usize::from(other.scale))
            .cmp(&(b.len() + usize::from(self.scale)))
            .then_with(|| {
                (0..a.len().max(b.len()))
                    .map(|i| {
                        a.get(i)
                            .copied()
                            .unwrap_or(0)
                            .cmp(&b.get(i).copied().unwrap_or(0))
                    })
                    .find(|o| !o.is_eq())
                    .unwrap_or(Ordering::Equal)
            });
        if self.mantissa < 0 {
            ord.reverse()
        } else {
            ord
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

fn div_shift(num: u128, den: u128, places: i16, max: u128) -> Option<(u128, u128)> {
    let (mut q, mut rem) = (num / den, num % den);
    for _ in 0..places {
        let (mut val, mut d) = (0, 0);
        for _ in 0..10 {
            if val >= den - rem {
                val -= den - rem;
                d += 1;
            } else {
                val += rem;
            }
        }
        q = q.checked_mul(10)?.checked_add(d).filter(|&v| v <= max)?;
        rem = val;
    }
    Some((q, rem))
}

pub(crate) fn signed(n: u128, negative: bool) -> Result<i128> {
    if negative && n == i128::MIN.unsigned_abs() {
        return Ok(i128::MIN);
    }
    let n = i128::try_from(n).map_err(Fault::number("overflow"))?;
    Ok(if negative { -n } else { n })
}

fn round_up(mode: Rounding, negative: bool, half: Ordering, q_abs: u128) -> Result<bool> {
    Ok(match mode {
        Rounding::Refuse => return Err(Fault::Code("rounding-required")),
        Rounding::TowardZero => false,
        Rounding::Floor => negative,
        Rounding::HalfEven => half.is_gt() || (half.is_eq() && q_abs % 2 == 1),
        Rounding::HalfAwayFromZero => !half.is_lt(),
    })
}

fn scaled_coefficient(scale: u8, value: Dec) -> Result<i128> {
    let (mut m, mut ns) = (
        value.mantissa,
        if value.mantissa == 0 { 0 } else { value.scale },
    );
    while ns > 0 && m % 10 == 0 {
        m /= 10;
        ns -= 1;
    }
    ensure(scale <= MAX_SCALED_SCALE, "type")?;
    let places = scale
        .checked_sub(ns)
        .ok_or(Fault::Code("rounding-required"))?;
    let factor = 10_i128.checked_pow(u32::from(places)).ok_or(OV)?;
    m.checked_mul(factor).ok_or(OV)
}

pub(crate) fn rounded_quotient(rounding: Rounding, num: i128, den: i128) -> Result<i128> {
    ensure(den != 0, "div-by-zero")?;
    let (q, rem) = (
        num.checked_div(den).ok_or(OV)?,
        num.checked_rem(den).ok_or(OV)?,
    );
    if rem == 0 {
        return Ok(q);
    }
    let same = (num < 0) == (den < 0);
    let mag = rem.unsigned_abs();
    let half = mag.cmp(&(den.unsigned_abs() - mag));
    if round_up(rounding, !same, half, q.unsigned_abs())? {
        q.checked_add(if same { 1 } else { -1 }).ok_or(OV)
    } else {
        Ok(q)
    }
}

impl Dec {
    /// Divide and quantize once at the requested scale.
    ///
    /// # Errors
    /// Returns division by zero, required rounding or overflow.
    pub fn div(self, rhs: Self, scale: u8, mode: Rounding) -> Result<Self> {
        let (num, den) = (self.mantissa.unsigned_abs(), rhs.mantissa.unsigned_abs());
        ensure(den != 0, "div-by-zero")?;
        let negative = (self.mantissa < 0) != (rhs.mantissa < 0);
        let shift = i16::from(scale) + i16::from(rhs.scale) - i16::from(self.scale);
        let (mut q, rem) = div_shift(num, den, shift, u128::MAX).ok_or(OV)?;
        let (mut tail, mut half) = (rem != 0, rem.cmp(&(den - rem)));
        for _ in shift..0 {
            let d = q % 10;
            half = (d, tail).cmp(&(5, false));
            tail |= d != 0;
            q /= 10;
        }
        let up = tail && round_up(mode, negative, half, q)?;
        let mag = q.checked_add(u128::from(up)).ok_or(OV)?;
        Ok(Self {
            mantissa: signed(mag, negative)?,
            scale,
        })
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
        let up = |d: Self| {
            (d.scale..scale).try_fold(d.mantissa.unsigned_abs(), |n, _| {
                n.checked_mul(10).ok_or(OV)
            })
        };
        let (a, b) = (up(self)?, up(rhs)?);
        let (ln, rn) = (self.mantissa < 0, (rhs.mantissa < 0) != subtract);
        let mantissa = if ln == rn {
            signed(a.checked_add(b).ok_or(OV)?, ln)?
        } else if a >= b {
            signed(a - b, ln)?
        } else {
            signed(b - a, rn)?
        };
        Ok(Self { mantissa, scale })
    }

    /// # Errors
    /// Reports an unrepresentable scale or product mantissa.
    pub fn checked_mul(self, rhs: Self) -> Result<Self> {
        Ok(Self {
            mantissa: self.mantissa.checked_mul(rhs.mantissa).ok_or(OV)?,
            scale: self.scale.checked_add(rhs.scale).ok_or(OV)?,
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

    /// Exact decimal product over 96-bit operands, returning `None` on 96-bit overflow.
    pub(crate) fn try_mul(self, rhs: Self) -> Result<Option<Self>> {
        self.validate_scaled()?;
        rhs.validate_scaled()?;
        let scale = self
            .scale
            .checked_add(rhs.scale)
            .filter(|&s| s <= MAX_DEC_SCALE)
            .ok_or(Fault::Code("type"))?;
        Ok(self
            .mantissa
            .checked_mul(rhs.mantissa)
            .filter(|&m| m.unsigned_abs() <= MAX_SCALED_MANTISSA.unsigned_abs())
            .map(|mantissa| Self { mantissa, scale }))
    }

    /// All representable nearest quotients at the common operand scale, in ascending order.
    pub(crate) fn nearest_quotients(self, rhs: Self) -> Result<Vec<Self>> {
        self.validate_scaled()?;
        rhs.validate_scaled()?;
        ensure(self.scale == rhs.scale, "type")?;
        let den = rhs.mantissa.unsigned_abs();
        let max = MAX_SCALED_MANTISSA.unsigned_abs();
        let Some((q, rem)) = (den != 0)
            .then(|| {
                div_shift(
                    self.mantissa.unsigned_abs(),
                    den,
                    i16::from(self.scale),
                    max,
                )
            })
            .flatten()
        else {
            return Ok(Vec::new());
        };
        let negative = (self.mantissa < 0) != (rhs.mantissa < 0);
        let make = |mag| {
            Ok(Self {
                mantissa: signed(mag, negative)?,
                scale: self.scale,
            })
        };
        let cmp_half = rem.cmp(&(den - rem));
        let mut out = Vec::with_capacity(2);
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

    /// Verify 96-bit mantissa and `0..=28` scale bound before stripping trailing zeros.
    pub(crate) fn validate_scaled(self) -> Result<()> {
        ensure(
            (-MAX_SCALED_MANTISSA..=MAX_SCALED_MANTISSA).contains(&self.mantissa)
                && self.scale <= MAX_DEC_SCALE,
            "overflow",
        )
    }

    /// Checked fixed-scale binary operation over 96-bit decimal operands (`scale <= 18`).
    pub(crate) fn scaled_binary(
        self,
        rhs: Self,
        op: ScaledOp,
        scale: u8,
        rounding: Rounding,
    ) -> Result<Self> {
        ensure(scale <= MAX_SCALED_SCALE, "type")?;
        self.validate_scaled()?;
        rhs.validate_scaled()?;
        let (l, r) = (
            scaled_coefficient(scale, self)?,
            scaled_coefficient(scale, rhs)?,
        );
        let factor = 10_i128.checked_pow(u32::from(scale)).ok_or(OV)?;
        let mantissa = match op {
            ScaledOp::Add => l.checked_add(r).ok_or(OV)?,
            ScaledOp::Subtract => l.checked_sub(r).ok_or(OV)?,
            ScaledOp::Multiply => rounded_quotient(rounding, l.checked_mul(r).ok_or(OV)?, factor)?,
            ScaledOp::Divide => rounded_quotient(rounding, l.checked_mul(factor).ok_or(OV)?, r)?,
        };
        let out = Self { mantissa, scale };
        out.validate_scaled()?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::{Dec, Rounding};

    fn check_oracle<T, E>(
        domain: impl IntoIterator<Item = T>,
        law: impl FnMut(T) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut cases = domain.into_iter().peekable();
        assert!(cases.peek().is_some(), "empty oracle domain");
        cases.try_for_each(law)
    }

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
            assert_eq!(
                smallest
                    .div(Dec::from(0), 0, Rounding::Floor)
                    .unwrap_err()
                    .code(),
                "div-by-zero"
            );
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
        })
    }

    #[test]
    fn payroll_rounding_matches_integer_quotient_and_remainder() -> crate::Result<()> {
        check_oracle(1..=240_i64, |minutes| -> crate::Result<()> {
            for rate in [1250, 1305, 1473, 1860] {
                let num = minutes * rate;
                let (whole, rem) = (num / 60, num % 60);
                let expected = whole + i64::from(rem > 30 || rem == 30 && whole % 2 == 1);
                assert_eq!(
                    Dec::from(num).div(Dec::from(60), 0, Rounding::HalfEven)?,
                    Dec::from(expected)
                );
            }
            Ok(())
        })
    }

    #[test]
    fn nearest_quotients_and_try_mul_match_rational_oracles() -> crate::Result<()> {
        check_oracle(0_u8..=2, |scale| -> crate::Result<()> {
            let ten = 10_i128.pow(u32::from(scale));
            for a in -12_i128..=12 {
                for b in -12_i128..=12 {
                    let (left, right) = (Dec { mantissa: a, scale }, Dec { mantissa: b, scale });
                    let got: Vec<_> = left
                        .nearest_quotients(right)?
                        .into_iter()
                        .map(|d| (d.mantissa, d.scale))
                        .collect();
                    if b == 0 {
                        assert!(got.is_empty());
                    } else {
                        let (den, snum) = (b.abs(), if b < 0 { -(a * ten) } else { a * ten });
                        let (floor, rem) = (snum.div_euclid(den), snum.rem_euclid(den));
                        let want = match (rem * 2).cmp(&den) {
                            Ordering::Less => vec![(floor, scale)],
                            Ordering::Equal => vec![(floor, scale), (floor + 1, scale)],
                            Ordering::Greater => vec![(floor + 1, scale)],
                        };
                        assert_eq!(got, want);
                    }
                    assert_eq!(
                        left.try_mul(right)?.map(|d| (d.mantissa, d.scale)),
                        Some((a * b, scale * 2))
                    );
                }
            }
            Ok(())
        })
    }
}
