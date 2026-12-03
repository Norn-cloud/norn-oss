//! Exact aggregate folds over the members of a predicate read.
//!
//! The kernel pins the matched set with a predicate read expectation; this
//! fold only computes over the values it was given, so it is pure and the
//! commit's read-set recheck keeps the result valid at commit.

use norn_ir::runtime::{Decimal, DecimalSum};
use norn_ir::{AggregateFunction, RuntimeObject, RuntimeValue};

/// Why an aggregate could not be computed exactly.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AggregateError {
    /// A member has no value, or a non-numeric one, for the summed property.
    #[error("member {index} has no numeric {property:?}")]
    NotNumeric {
        /// The member's position in the read.
        index: usize,
        /// The summed property.
        property: String,
    },
    /// The sum cannot be held exactly.
    #[error("the sum of {property:?} cannot be held without rounding")]
    Overflow {
        /// The summed property.
        property: String,
    },
}

/// Fold `function` over `members`. A sum is exact, independent of member
/// order, and zero when empty. A count is the number of members.
///
/// # Errors
///
/// [`AggregateError`] when a member's summed value is missing or not a
/// number, or the exact sum overflows.
pub fn fold_aggregate<'a, I>(
    function: &AggregateFunction,
    members: I,
) -> Result<RuntimeValue, AggregateError>
where
    I: IntoIterator<Item = &'a RuntimeObject>,
{
    match function {
        AggregateFunction::Count {} => {
            let count = u64::try_from(members.into_iter().count()).unwrap_or(u64::MAX);
            Ok(RuntimeValue::Number(Decimal::from(count)))
        }
        AggregateFunction::Sum { property } => {
            let property = property.as_str();
            let mut sum = DecimalSum::default();
            for (index, member) in members.into_iter().enumerate() {
                let Some(RuntimeValue::Number(value)) = member.get(property) else {
                    return Err(AggregateError::NotNumeric {
                        index,
                        property: property.to_owned(),
                    });
                };
                sum.push(*value).ok_or_else(|| AggregateError::Overflow {
                    property: property.to_owned(),
                })?;
            }
            let total = sum.total().ok_or_else(|| AggregateError::Overflow {
                property: property.to_owned(),
            })?;
            Ok(RuntimeValue::Number(total))
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, reason = "fold assertions")]
    use super::*;

    #[test]
    fn fold_aggregate_preserves_exactness_and_checks_the_final_range() {
        let property = norn_ir::PropertyId("amount".into());
        let function = AggregateFunction::Sum { property };
        let sum = |members: &[RuntimeObject]| fold_aggregate(&function, members);
        let number = |text| RuntimeValue::Number(Decimal::parse(text).expect("decimal"));
        let member = |value| RuntimeObject::from([("amount".into(), value)]);
        let amount = |text| member(number(text));

        let max = "79228162514264337593543950335";
        let mut terms = [max, "1", "-1"];
        for _ in 0..terms.len() {
            let [a, b, c] = terms;
            for order in [terms, [a, c, b]] {
                assert_eq!(sum(&order.map(amount)), Ok(number(max)), "{order:?}");
            }
            terms.rotate_left(1);
        }
        let overflow = sum(&[max, "1"].map(amount));
        assert!(matches!(overflow, Err(AggregateError::Overflow { .. })));

        let members = ["0.1", "0.2", "10.25"].map(amount);
        assert_eq!(sum(&members), Ok(number("10.55")));
        assert_eq!(sum(&[]), Ok(RuntimeValue::Number(Decimal::ZERO)));
        let count = fold_aggregate(&AggregateFunction::Count {}, &members).expect("count");
        assert_eq!(count, number("3"));

        let text = member(RuntimeValue::String("1".into()));
        let error = Err(AggregateError::NotNumeric {
            index: 0,
            property: "amount".into(),
        });
        for bad in [RuntimeObject::new(), text] {
            assert_eq!(sum(&[bad]), error);
        }
    }
}
