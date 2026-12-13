//! EXACT-RATIONAL-1: normalized, overflow-checked rational arithmetic.
/// A normalized exact rational with bounded representation; never rounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rational {
    pub(crate) numerator: i64,
    pub(crate) denominator: i64,
}

impl Rational {
    /// Construct an exact rational. Zero denominators and representation overflow
    /// return None, including results too large after cancellation.
    #[must_use]
    pub fn new(numerator: i64, denominator: i64) -> Option<Self> {
        Self::normalize(i128::from(numerator), i128::from(denominator))
    }

    /// Exact numerator of this normalized rational.
    #[must_use]
    pub const fn numerator(self) -> i64 {
        self.numerator
    }

    /// Exact positive denominator of this normalized rational.
    #[must_use]
    pub const fn denominator(self) -> i64 {
        self.denominator
    }

    /// Normalize an i128 fraction into the bounded representation.
    /// Returns None for zero denominators or intermediate/representation overflow.
    #[must_use]
    pub fn normalize(mut numerator: i128, mut denominator: i128) -> Option<Self> {
        if denominator == 0 {
            return None;
        }
        if denominator < 0 {
            numerator = numerator.checked_neg()?;
            denominator = denominator.checked_neg()?;
        }
        let mut a = numerator.checked_abs()?;
        let mut b = denominator;
        let divisor = loop {
            if b == 0 {
                break Some(a);
            }
            match a.checked_rem(b) {
                Some(remainder) => {
                    a = b;
                    b = remainder;
                }
                None => break None,
            }
        }?;
        Some(Self {
            numerator: i64::try_from(numerator.checked_div(divisor)?).ok()?,
            denominator: i64::try_from(denominator.checked_div(divisor)?).ok()?,
        })
    }

    pub(crate) fn add(self, rhs: Self) -> Option<Self> {
        let n = i128::from(self.numerator)
            .checked_mul(i128::from(rhs.denominator))?
            .checked_add(i128::from(rhs.numerator).checked_mul(i128::from(self.denominator))?)?;
        Self::normalize(
            n,
            i128::from(self.denominator).checked_mul(i128::from(rhs.denominator))?,
        )
    }

    pub(crate) fn mul(self, rhs: Self) -> Option<Self> {
        Self::normalize(
            i128::from(self.numerator).checked_mul(i128::from(rhs.numerator))?,
            i128::from(self.denominator).checked_mul(i128::from(rhs.denominator))?,
        )
    }
    /// Exact addition, or None on representation overflow.
    #[must_use]
    pub fn checked_add(self, rhs: Self) -> Option<Self> {
        self.add(rhs)
    }

    /// Exact subtraction, or None on representation overflow.
    #[must_use]
    pub fn checked_sub(self, rhs: Self) -> Option<Self> {
        Self::normalize(
            i128::from(self.numerator)
                .checked_mul(i128::from(rhs.denominator))?
                .checked_sub(
                    i128::from(rhs.numerator).checked_mul(i128::from(self.denominator))?,
                )?,
            i128::from(self.denominator).checked_mul(i128::from(rhs.denominator))?,
        )
    }

    /// Exact multiplication, or None on representation overflow.
    #[must_use]
    pub fn checked_mul(self, rhs: Self) -> Option<Self> {
        self.mul(rhs)
    }

    /// Exact division; zero divisors and representation overflow return None.
    #[must_use]
    pub fn checked_div(self, rhs: Self) -> Option<Self> {
        Self::normalize(
            i128::from(self.numerator).checked_mul(i128::from(rhs.denominator))?,
            i128::from(self.denominator).checked_mul(i128::from(rhs.numerator))?,
        )
    }

    /// Exact negation, or None when the positive numerator cannot be represented.
    #[must_use]
    pub fn checked_neg(self) -> Option<Self> {
        Self::normalize(
            i128::from(self.numerator).checked_neg()?,
            i128::from(self.denominator),
        )
    }

    /// Exact ordering by checked cross-products; never compares rounded values.
    #[must_use]
    #[expect(
        clippy::should_implement_trait,
        reason = "the checked comparison API returns Option, unlike Ord::cmp"
    )]
    pub fn cmp(self, rhs: Self) -> Option<std::cmp::Ordering> {
        Some(
            i128::from(self.numerator)
                .checked_mul(i128::from(rhs.denominator))?
                .cmp(&i128::from(rhs.numerator).checked_mul(i128::from(self.denominator))?),
        )
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    reason = "exact rational test fixtures"
)]
mod tests {
    use super::Rational;
    use norn_testkit::hegel::{TestCase, generators as gs, one_of};

    fn component(tc: &TestCase) -> i64 {
        tc.draw(one_of![
            gs::integers::<i64>().min_value(-10_000).max_value(10_000),
            gs::sampled_from(vec![
                i64::MIN,
                i64::MIN + 1,
                i64::MAX,
                i64::MAX - 1,
                -1,
                0,
                1
            ]),
            gs::integers::<i64>(),
        ])
    }

    fn gcd(mut a: u128, mut b: u128) -> u128 {
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a
    }

    #[allow(
        clippy::option_option,
        reason = "outer None is a wide overflow, inner None an unrepresentable result"
    )]
    fn reduce(n: Option<i128>, d: Option<i128>) -> Option<Option<(i64, i64)>> {
        let (n, d) = (n?, d?);
        if d == 0 {
            return Some(None);
        }
        let negative = (n < 0) != (d < 0) && n != 0;
        let g = gcd(n.unsigned_abs(), d.unsigned_abs());
        let (n, d) = (n.unsigned_abs() / g, d.unsigned_abs() / g);
        let n = if negative {
            i64::try_from(-i128::try_from(n).ok()?).ok()
        } else {
            i64::try_from(n).ok()
        };
        Some(n.zip(i64::try_from(d).ok()))
    }

    #[test]
    #[allow(
        clippy::many_single_char_names,
        reason = "rational components use their conventional names"
    )]
    fn exact_rational_matches_the_wide_integer_oracle() {
        crate::hegel(256, |tc| {
            let (n, d, m, e) = (
                component(&tc),
                component(&tc),
                component(&tc),
                component(&tc),
            );
            tc.assume(d != 0 && e != 0);
            let (a, b) = (Rational::new(n, d), Rational::new(m, e));
            assert_eq!(
                a.map(|x| (x.numerator, x.denominator)),
                reduce(Some(n.into()), Some(d.into())).unwrap()
            );
            let (Some(a), Some(b)) = (a, b) else { return };
            let wide = |x: i64| i128::from(x);
            let (an, ad, bn, bd) = (
                wide(a.numerator),
                wide(a.denominator),
                wide(b.numerator),
                wide(b.denominator),
            );
            let parts = |r: Option<Rational>| r.map(|x| (x.numerator, x.denominator));
            let cases = [
                (
                    a.checked_add(b),
                    reduce(
                        an.checked_mul(bd)
                            .zip(bn.checked_mul(ad))
                            .and_then(|(x, y)| x.checked_add(y)),
                        ad.checked_mul(bd),
                    ),
                ),
                (
                    a.checked_sub(b),
                    reduce(
                        an.checked_mul(bd)
                            .zip(bn.checked_mul(ad))
                            .and_then(|(x, y)| x.checked_sub(y)),
                        ad.checked_mul(bd),
                    ),
                ),
                (
                    a.checked_mul(b),
                    reduce(an.checked_mul(bn), ad.checked_mul(bd)),
                ),
                (
                    a.checked_div(b),
                    reduce(an.checked_mul(bd), ad.checked_mul(bn)),
                ),
                (a.checked_neg(), reduce(Some(-an), Some(ad))),
            ];
            for (got, oracle) in cases {
                if let Some(oracle) = oracle {
                    assert_eq!(parts(got), oracle);
                }
            }
            assert_eq!(a.cmp(b), Some((an * bd).cmp(&(bn * ad))));
            if let Some(sum) = a.checked_add(b) {
                assert_eq!(sum.checked_sub(b), Some(a));
            }
            if let Some(quotient) = a.checked_div(b) {
                assert_eq!(quotient.checked_mul(b), Some(a));
            }
            assert_eq!(Rational::normalize(an, 0), None);
        });
    }
}
