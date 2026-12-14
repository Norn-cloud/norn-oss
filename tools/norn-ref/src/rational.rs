//! Exact reduced fractions for independent conservation and rounding checks.

use crate::decimal::signed;
use crate::{Fault, Result, ensure};

const OV: Fault = Fault::Code("overflow");

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn common(n: i128, d: i128) -> Result<i128> {
    signed(gcd(n.unsigned_abs(), d.unsigned_abs()), false)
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
        ensure(d != 0, "div-by-zero")?;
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
        let (a, b) = (self.denominator / g, rhs.denominator / g);
        let (l, r) = (
            self.numerator.checked_mul(b).ok_or(OV)?,
            rhs.numerator.checked_mul(a).ok_or(OV)?,
        );
        let sum = if subtract {
            l.checked_sub(r)
        } else {
            l.checked_add(r)
        }
        .ok_or(OV)?;
        let red = common(sum, g)?;
        let den = a.checked_mul(rhs.denominator / red).ok_or(OV)?;
        Self::new(sum / red, den)
    }

    /// # Errors
    /// Reports overflow in the cross-cancelled product.
    pub fn checked_mul(self, rhs: Self) -> Result<Self> {
        let (g, h) = (
            common(self.numerator, rhs.denominator)?,
            common(rhs.numerator, self.denominator)?,
        );
        let n = (self.numerator / g)
            .checked_mul(rhs.numerator / h)
            .ok_or(OV)?;
        let d = (self.denominator / h)
            .checked_mul(rhs.denominator / g)
            .ok_or(OV)?;
        Self::new(n, d)
    }

    /// # Errors
    /// Reports division by zero or overflow in the reduced quotient.
    pub fn checked_div(self, rhs: Self) -> Result<Self> {
        ensure(rhs.numerator != 0, "div-by-zero")?;
        if self.numerator == 0 {
            return Self::new(0, 1);
        }
        let g = gcd(self.numerator.unsigned_abs(), rhs.numerator.unsigned_abs());
        let h = common(self.denominator, rhs.denominator)?;
        let n = (self.numerator.unsigned_abs() / g)
            .checked_mul((rhs.denominator / h).unsigned_abs())
            .ok_or(OV)?;
        let d = (rhs.numerator.unsigned_abs() / g)
            .checked_mul((self.denominator / h).unsigned_abs())
            .ok_or(OV)?;
        Self::new(
            signed(n, (self.numerator < 0) != (rhs.numerator < 0))?,
            signed(d, false)?,
        )
    }
}
