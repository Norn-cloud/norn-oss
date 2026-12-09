//! Exact reduced fractions for independent conservation and rounding checks.

use crate::decimal::signed;
use crate::{Fault, Result};

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// A reduced fraction with positive denominator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rat {
    numerator: i128,
    denominator: i128,
}

impl Rat {
    /// Constructs a reduced fraction.
    ///
    /// # Errors
    /// Reports division by zero or a reduced component outside the signed range.
    pub fn new(n: i128, d: i128) -> Result<Self> {
        if d == 0 {
            return Err(Fault::Code("div-by-zero"));
        }
        let g = gcd(n.unsigned_abs(), d.unsigned_abs());
        Ok(Self {
            numerator: signed(n.unsigned_abs() / g, (n < 0) != (d < 0))?,
            denominator: signed(d.unsigned_abs() / g, false)?,
        })
    }

    /// # Errors
    /// Reports overflow in the checked common-denominator sum.
    pub fn checked_add(self, rhs: Self) -> Result<Self> {
        self.combine(rhs, false)
    }

    /// # Errors
    /// Reports overflow in the checked common-denominator difference.
    pub fn checked_sub(self, rhs: Self) -> Result<Self> {
        self.combine(rhs, true)
    }

    fn combine(self, rhs: Self, subtract: bool) -> Result<Self> {
        let g = common(self.denominator, rhs.denominator)?;
        let a = self.denominator / g;
        let b = rhs.denominator / g;
        let left = self
            .numerator
            .checked_mul(b)
            .ok_or(Fault::Code("overflow"))?;
        let right = rhs
            .numerator
            .checked_mul(a)
            .ok_or(Fault::Code("overflow"))?;
        let sum = if subtract {
            left.checked_sub(right)
        } else {
            left.checked_add(right)
        }
        .ok_or(Fault::Code("overflow"))?;
        let reduce = common(sum, g)?;
        let den = a
            .checked_mul(rhs.denominator / reduce)
            .ok_or(Fault::Code("overflow"))?;
        Self::new(sum / reduce, den)
    }

    /// # Errors
    /// Reports overflow in the cross-cancelled product.
    pub fn checked_mul(self, rhs: Self) -> Result<Self> {
        let g = common(self.numerator, rhs.denominator)?;
        let h = common(rhs.numerator, self.denominator)?;
        let n = (self.numerator / g)
            .checked_mul(rhs.numerator / h)
            .ok_or(Fault::Code("overflow"))?;
        let d = (self.denominator / h)
            .checked_mul(rhs.denominator / g)
            .ok_or(Fault::Code("overflow"))?;
        Self::new(n, d)
    }

    /// # Errors
    /// Reports division by zero or overflow in the reduced quotient.
    pub fn checked_div(self, rhs: Self) -> Result<Self> {
        if rhs.numerator == 0 {
            return Err(Fault::Code("div-by-zero"));
        }
        if self.numerator == 0 {
            return Self::new(0, 1);
        }
        let g = gcd(self.numerator.unsigned_abs(), rhs.numerator.unsigned_abs());
        let h = common(self.denominator, rhs.denominator)?;
        let left = self.numerator.unsigned_abs() / g;
        let right = rhs.numerator.unsigned_abs() / g;
        let n = left
            .checked_mul((rhs.denominator / h).unsigned_abs())
            .ok_or(Fault::Code("overflow"))?;
        let d = right
            .checked_mul((self.denominator / h).unsigned_abs())
            .ok_or(Fault::Code("overflow"))?;
        Self::new(
            signed(n, (self.numerator < 0) != (rhs.numerator < 0))?,
            signed(d, false)?,
        )
    }
}

fn common(n: i128, d: i128) -> Result<i128> {
    signed(gcd(n.unsigned_abs(), d.unsigned_abs()), false)
}
