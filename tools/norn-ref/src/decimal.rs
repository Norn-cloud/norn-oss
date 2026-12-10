use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::Deserialize;

use crate::{Fault, Result};

#[derive(Clone, Copy, Debug, Default, Deserialize)]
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
            .map_err(|_| Fault::Code("overflow"))?;
        let scale = u8::try_from(fraction.len()).map_err(|_| Fault::Code("overflow"))?;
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
    let n = i128::try_from(n).map_err(|_| Fault::Code("overflow"))?;
    Ok(if negative { -n } else { n })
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
}

#[cfg(test)]
mod tests {
    use super::{Dec, Rounding};

    #[test]
    fn scaling_handles_full_width_and_deep_fractional_places() -> crate::Result<()> {
        let smallest = Dec {
            mantissa: 1,
            scale: u8::MAX,
        };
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
    }

    #[test]
    fn payroll_rounding_matches_integer_quotient_and_remainder() -> crate::Result<()> {
        for minutes in 1..=240_i64 {
            for cents_per_hour in [1250, 1305, 1473, 1860] {
                let numerator = minutes * cents_per_hour;
                let (whole, remainder) = (numerator / 60, numerator % 60);
                let round_up = remainder > 30 || remainder == 30 && whole % 2 == 1;
                let expected = whole + i64::from(round_up);
                let paid = Dec::from(numerator).div(Dec::from(60), 0, Rounding::HalfEven)?;
                assert_eq!(paid, Dec::from(expected));
            }
        }
        Ok(())
    }
}
