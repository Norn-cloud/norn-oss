//! The only place Norn values meet zen `Variable`s.
//!
//! The engine's decimal type is never named: it is reached through
//! `Variable::Number` inference, so `norn-expr` stays within its boundary registry entry
//! dependency list (`zen-expression`, `norn-ir`).

use zen_expression::Variable;
use zen_expression::temporal::Temporal;
use zen_expression::variable::VariableMap;

use norn_ir::canonical::nfc;

use crate::{ExprError, Number, Value};

/// VAL-ROUND: quantize at a declared Decimal site using shared scaled arithmetic.
/// The declaration is the only scale/mode authority. Omission means refuse.
/// This does not admit an expression or authorize a business mutation.
///
/// # Errors
/// Returns a typed evaluation error for a non-Decimal site, or an invalid-number
/// error for unsupported scale (above 18), inexact refusal or checked overflow.
pub fn rescale_decimal(site: &norn_ir::PropertyType, value: &Number) -> Result<Number, ExprError> {
    let norn_ir::PropertyType::Decimal {
        scale, rounding, ..
    } = site
    else {
        return Err(ExprError::Evaluation {
            message: "exact site must be a declared Decimal".to_owned(),
        });
    };
    let invalid = |reason: String| ExprError::InvalidNumber {
        input: value.as_str().to_owned(),
        reason,
    };
    let parsed =
        norn_ir::Decimal::parse_wire(value.as_str()).map_err(|error| invalid(error.to_string()))?;
    let result = parsed
        .quantize(scale.0, norn_ir::Rounding::effective(*rounding))
        .map_err(invalid)?;
    Ok(Number::from_canonical(result.canonical()))
}

pub(crate) fn scaled_site(
    scale: u64,
    rounding: norn_ir::Rounding,
) -> Result<zen_expression::scaled::ScaledArithmetic, ExprError> {
    use zen_expression::scaled::{Rounding, ScaledArithmetic};
    let invalid = |reason: String| ExprError::Evaluation { message: reason };
    let scale = u32::try_from(scale)
        .map_err(|error| invalid(format!("unsupported exact-site scale: {error}")))?;
    let rounding = match rounding {
        norn_ir::Rounding::Refuse => Rounding::Refuse,
        norn_ir::Rounding::TowardZero => Rounding::TowardZero,
        norn_ir::Rounding::HalfEven => Rounding::HalfEven,
        norn_ir::Rounding::HalfAwayFromZero => Rounding::HalfAwayFromZero,
        norn_ir::Rounding::Floor => Rounding::Floor,
    };
    Ok(ScaledArithmetic { scale, rounding })
}

/// Converts a Norn value to the engine's form. Strings and keys are
/// NFC-normalized, the form Norn1 canonicalizes them to, so every string the
/// evaluator sees is at most as long as its canonical bytes (the static cost
/// estimate's slice premise).
pub(crate) fn to_variable(value: &Value) -> Result<Variable, ExprError> {
    Ok(match value {
        Value::Null => Variable::Null,
        Value::Bool(b) => Variable::Bool(*b),
        Value::Number(n) => {
            Variable::Number(n.as_str().parse().map_err(|err| ExprError::InvalidNumber {
                input: n.as_str().to_owned(),
                reason: format!("{err}"),
            })?)
        }
        Value::String(s) => Variable::String(Variable::key(&nfc_cow(s))),
        Value::Array(items) => Variable::from_array(
            items
                .iter()
                .map(to_variable)
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Value::Object(entries) => {
            let mut map = VariableMap::with_capacity(entries.len());
            for (key, item) in entries {
                let key = nfc_cow(key);
                if map
                    .insert(Variable::key(&key), to_variable(item)?)
                    .is_some()
                {
                    return Err(ExprError::KeyCollision {
                        key: key.into_owned(),
                    });
                }
            }
            Variable::from_object(map)
        }
    })
}

fn nfc_cow(text: &str) -> std::borrow::Cow<'_, str> {
    if text.is_ascii() {
        std::borrow::Cow::Borrowed(text)
    } else {
        std::borrow::Cow::Owned(nfc(text))
    }
}

pub(crate) fn from_variable(variable: &Variable) -> Result<Value, ExprError> {
    Ok(match variable {
        Variable::Null => Value::Null,
        Variable::Bool(b) => Value::Bool(*b),
        Variable::Number(decimal) => {
            Value::Number(Number::from_canonical(decimal.normalize().to_string()))
        }
        Variable::String(s) => Value::String(s.to_string()),
        Variable::Array(items) => Value::Array(
            items
                .borrow()
                .iter()
                .map(from_variable)
                .collect::<Result<_, _>>()?,
        ),
        Variable::Object(entries) => Value::Object(
            entries
                .borrow()
                .iter()
                .map(|(key, item)| Ok((key.to_string(), from_variable(item)?)))
                .collect::<Result<_, ExprError>>()?,
        ),
        Variable::Dynamic(dynamic) => match dynamic.as_any().downcast_ref::<Temporal>() {
            Some(temporal) => Value::String(temporal.to_string()),
            None => {
                return Err(ExprError::UnsupportedResult {
                    type_name: variable.type_name().to_owned(),
                });
            }
        },
    })
}

#[cfg(test)]
mod tests {
    use super::to_variable;
    use crate::{ExprError, Value};

    #[test]
    fn keys_colliding_after_nfc_are_refused() {
        crate::check_property(["", "a", "b", "é"], |suffix| {
            let a = format!("é{suffix}");
            let b = format!("e\u{301}{suffix}");
            let composed = Value::object([(a.as_str(), Value::from(1)), ("x", Value::from(2))]);
            assert!(to_variable(&composed).is_ok());
            let colliding =
                Value::object([(a.as_str(), Value::from(1)), (b.as_str(), Value::from(2))]);
            assert_eq!(
                to_variable(&colliding).err(),
                Some(ExprError::KeyCollision {
                    key: a.as_str().to_owned()
                })
            );
        });
    }
}
