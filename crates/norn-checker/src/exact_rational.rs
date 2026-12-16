#![doc = " EXACT-RATIONAL-1: normalized, overflow-checked rational arithmetic."]
#[doc = " A normalized exact rational with bounded representation; never rounded."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rational {
    pub(crate) numerator: i64,
    pub(crate) denominator: i64,
}

impl Rational {
    #[doc = " Construct an exact rational. Zero denominators and representation overflow"]
    #[doc = " return None, including results too large after cancellation."]
    #[must_use]
    pub fn new(numerator: i64, denominator: i64) -> Option<Self> {
        Self::normalize(i128::from(numerator), i128::from(denominator))
    }

    #[doc = " Exact numerator of this normalized rational."]
    #[must_use]
    pub const fn numerator(self) -> i64 {
        self.numerator
    }

    #[doc = " Exact positive denominator of this normalized rational."]
    #[must_use]
    pub const fn denominator(self) -> i64 {
        self.denominator
    }

    #[doc = " Normalize an i128 fraction into the bounded representation."]
    #[doc = " Returns None for zero denominators or intermediate/representation overflow."]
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
    #[doc = " Exact addition, or None on representation overflow."]
    #[must_use]
    pub fn checked_add(self, rhs: Self) -> Option<Self> {
        self.add(rhs)
    }

    #[doc = " Exact subtraction, or None on representation overflow."]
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

    #[doc = " Exact multiplication, or None on representation overflow."]
    #[must_use]
    pub fn checked_mul(self, rhs: Self) -> Option<Self> {
        self.mul(rhs)
    }

    #[doc = " Exact division; zero divisors and representation overflow return None."]
    #[must_use]
    pub fn checked_div(self, rhs: Self) -> Option<Self> {
        Self::normalize(
            i128::from(self.numerator).checked_mul(i128::from(rhs.denominator))?,
            i128::from(self.denominator).checked_mul(i128::from(rhs.numerator))?,
        )
    }

    #[doc = " Exact negation, or None when the positive numerator cannot be represented."]
    #[must_use]
    pub fn checked_neg(self) -> Option<Self> {
        Self::normalize(
            i128::from(self.numerator).checked_neg()?,
            i128::from(self.denominator),
        )
    }

    #[doc = " Exact ordering by checked cross-products; never compares rounded values."]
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
    reason = "test oracle"
)]
#[allow(clippy::many_single_char_names, reason = "conventional rational names")]
mod tests {
    use super::Rational;
    use norn_testkit::hegel::{TestCase, generators as gs, one_of};

    fn component(tc: &TestCase) -> i64 {
        let edges = vec![i64::MIN, i64::MIN + 1, i64::MAX, i64::MAX - 1, -1, 0, 1];
        tc.draw(one_of![
            crate::ints(-10_000, 10_000),
            gs::sampled_from(edges),
            gs::integers()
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
        reason = "outer None: wide overflow; inner: unrepresentable"
    )]
    fn reduce(n: Option<i128>, d: Option<i128>) -> Option<Option<(i64, i64)>> {
        let (n, d) = (n?, d?);
        if d == 0 {
            return Some(None);
        }
        let negative = (n < 0) != (d < 0) && n != 0;
        let g = gcd(n.unsigned_abs(), d.unsigned_abs());
        let (n, d) = (n.unsigned_abs() / g, d.unsigned_abs() / g);
        let n = i128::try_from(n)
            .ok()
            .map(|n| if negative { -n } else { n });
        Some(
            n.and_then(|n| i64::try_from(n).ok())
                .zip(i64::try_from(d).ok()),
        )
    }

    #[test]
    fn exact_rational_matches_the_wide_integer_oracle() {
        crate::hegel(256, |tc| {
            let [n, d, m, e] = [(); 4].map(|()| component(&tc));
            tc.assume(d != 0 && e != 0);
            let (a, b) = (Rational::new(n, d), Rational::new(m, e));
            let parts = |r: Option<Rational>| r.map(|x| (x.numerator, x.denominator));
            assert_eq!(parts(a), reduce(Some(n.into()), Some(d.into())).unwrap());
            let (Some(a), Some(b)) = (a, b) else { return };
            let [an, ad, bn, bd] =
                [a.numerator, a.denominator, b.numerator, b.denominator].map(i128::from);
            let cross = an.checked_mul(bd).zip(bn.checked_mul(ad));
            let cases = [
                (
                    a.checked_add(b),
                    reduce(
                        cross.and_then(|(x, y)| x.checked_add(y)),
                        ad.checked_mul(bd),
                    ),
                ),
                (
                    a.checked_sub(b),
                    reduce(
                        cross.and_then(|(x, y)| x.checked_sub(y)),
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
