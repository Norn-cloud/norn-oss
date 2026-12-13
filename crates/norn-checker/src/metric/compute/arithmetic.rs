//! COMPUTE-DETERMINISTIC-1: exact coefficients, with rounding only at ratio output.

use norn_ir::{ExactSum, exact_sum::U160};

/// Supported decimal places for query inputs, sums and dimensionless ratios.
pub const SCALE: u32 = 6;
/// One unit in the coefficient representation.
pub const FACTOR: i128 = 1_000_000;
/// Per-object coefficient bound; the evaluator refuses larger values.
pub const MAX_VALUE: i64 = 9_000_000_000_000_000_000;
/// Per-operand sum of magnitudes, equivalent to 1,000 maximum-size contributions.
pub const MAX_SUM: i128 = 9_000_000_000_000_000_000_000;

/// Query arithmetic exceeds the bounded profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundExceeded;

/// Accumulate an input after checking its per-object bound.
///
/// # Errors
/// Refuses an out-of-profile value or term count.
pub fn add(sum: ExactSum, value: i64) -> Result<ExactSum, BoundExceeded> {
    if !(-MAX_VALUE..=MAX_VALUE).contains(&value) {
        return Err(BoundExceeded);
    }
    sum.add(i128::from(value)).ok_or(BoundExceeded)
}

/// Publish a completed bucket.
///
/// # Errors
/// Refuses a magnitude outside the bounded profile.
pub fn decide(sum: ExactSum) -> Result<i128, BoundExceeded> {
    if sum.magnitude() > U160::from_u128(MAX_SUM.unsigned_abs()) {
        return Err(BoundExceeded);
    }
    sum.total().ok_or(BoundExceeded)
}

/// Divide same-unit sums, rounding once to scale six, midpoint away from zero.
/// Zero divisors and coefficients outside the bounded query profile refuse.
#[must_use]
pub fn ratio(numerator: i128, denominator: i128) -> Option<i128> {
    if !(-MAX_SUM..=MAX_SUM).contains(&numerator) || !(-MAX_SUM..=MAX_SUM).contains(&denominator) {
        return None;
    }
    let scaled = numerator.checked_mul(FACTOR)?;
    let quotient = scaled.checked_div(denominator)?;
    let remainder = scaled.checked_rem(denominator)?.unsigned_abs();
    if remainder >= denominator.unsigned_abs().checked_sub(remainder)? {
        let direction = if (numerator < 0) == (denominator < 0) {
            1
        } else {
            -1
        };
        quotient.checked_add(direction)
    } else {
        Some(quotient)
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::expect_used,
        missing_docs,
        reason = "arithmetic conformance assertions"
    )]
    use super::*;
    use norn_testkit::hegel::generators as gs;

    #[test]
    fn exact_sum_is_commutative() {
        crate::hegel(256, |tc| {
            let bounded = || {
                gs::integers()
                    .min_value(MAX_VALUE.saturating_neg())
                    .max_value(MAX_VALUE)
            };
            let (a, b) = (tc.draw(bounded()), tc.draw(bounded()));
            assert_eq!(
                add(add(ExactSum::ZERO, a).expect("bounded"), b),
                add(add(ExactSum::ZERO, b).expect("bounded"), a)
            );
        });
    }

    #[test]
    fn ratio_is_within_half_a_quantum() {
        crate::hegel(256, |tc| {
            let n = tc.draw(gs::integers::<i64>());
            let d = tc.draw(gs::integers::<i64>());
            let actual = ratio(i128::from(n), i128::from(d));
            if d == 0 {
                assert!(actual.is_none());
                return;
            }
            let q = actual.expect("i64 operands fit the wider ratio intermediates");
            let error = q
                .checked_mul(i128::from(d))
                .expect("product")
                .checked_sub(i128::from(n).checked_mul(FACTOR).expect("scaled numerator"))
                .expect("difference");
            assert!(
                error.unsigned_abs().checked_mul(2).expect("double error")
                    <= i128::from(d).unsigned_abs()
            );
            assert_eq!(
                ratio(
                    i128::from(n).checked_neg().expect("negated i64"),
                    i128::from(d)
                ),
                q.checked_neg()
            );
        });
    }
}
