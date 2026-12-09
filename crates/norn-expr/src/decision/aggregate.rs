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
