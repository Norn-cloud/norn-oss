//! Conversions between stored runtime values and v2 core values, and the
//! decoding of v2 declarations from IR JSON.

use norn_core::{Date, Dec, Value};
use norn_ir::v2::ty::CoreType;
use norn_ir::{JsonValue, RuntimeValue};
use serde::de::{DeserializeOwned, IntoDeserializer};

use super::{Refused, unwired};

/// The core value of a stored `value` of type `ty`, when it has one.
pub(super) fn core(ty: &CoreType, value: &RuntimeValue) -> Option<Value> {
    match (ty, value) {
        (CoreType::Option { .. }, RuntimeValue::Null) => Some(Value::None),
        (CoreType::Option { inner }, present) => {
            core(inner, present).map(|v| Value::Some(Box::new(v)))
        }
        (CoreType::Bool, RuntimeValue::Bool(flag)) => Some(Value::Bool(*flag)),
        (CoreType::Int(_), RuntimeValue::Number(number)) => {
            number.to_string().parse().ok().map(Value::Int)
        }
        (CoreType::Decimal(decimal), RuntimeValue::Number(number)) => {
            rescale(Dec::parse(&number.to_string())?, decimal.scale).map(Value::Dec)
        }
        (CoreType::Decimal(decimal), RuntimeValue::String(text)) => {
            rescale(Dec::parse(text)?, decimal.scale).map(Value::Dec)
        }
        (CoreType::Quantity(quantity), RuntimeValue::Number(number)) => {
            rescale(Dec::parse(&number.to_string())?, quantity.amount.scale).map(Value::Dec)
        }
        (CoreType::Quantity(quantity), RuntimeValue::String(text)) => {
            rescale(Dec::parse(text)?, quantity.amount.scale).map(Value::Dec)
        }
        (
            CoreType::Text { .. } | CoreType::Enum { .. } | CoreType::Currency,
            RuntimeValue::String(text),
        ) => Some(Value::Text(text.clone())),
        (CoreType::Date, RuntimeValue::String(text)) => Date::parse(text).map(Value::Date),
        (
            CoreType::Bool
            | CoreType::Int(_)
            | CoreType::Decimal(_)
            | CoreType::Quantity(_)
            | CoreType::Currency
            | CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Instant
            | CoreType::Date
            | CoreType::Duration
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt,
            _,
        ) => None,
    }
}

/// The stored form of a core value of type `ty`.
///
/// # Errors
/// A value with no stored form.
pub(super) fn runtime<X>(value: &Value, ty: &CoreType) -> Result<RuntimeValue, Refused<X>> {
    let fail = || unwired("a v2 value has no stored form");
    match (value, ty) {
        (Value::Dec(number), CoreType::Decimal(decimal)) => {
            let scaled = rescale(*number, decimal.scale).ok_or_else(fail)?;
            Ok(RuntimeValue::String(scaled.to_string()))
        }
        (Value::Dec(number), _) => Ok(RuntimeValue::String(number.to_string())),
        (Value::Bool(flag), _) => Ok(RuntimeValue::Bool(*flag)),
        (Value::Int(number), _) => {
            RuntimeValue::from_json_text(number.to_string()).map_err(|_e| fail())
        }
        (Value::Text(text), _) => Ok(RuntimeValue::String(text.clone())),
        (Value::Date(date), _) => Ok(RuntimeValue::String(date.to_string())),
        (Value::None, _) => Ok(RuntimeValue::Null),
        (Value::Some(inner), _) => runtime(inner, present(ty)),
        (Value::Json(text), _) => RuntimeValue::from_json_text(text).map_err(|_e| fail()),
        (Value::List(_) | Value::Record(_) | Value::Instant(_) | Value::Duration(_), _) => {
            Err(fail())
        }
    }
}

/// `number` at `scale` decimal places, exactly; `None` when it has more.
fn rescale(number: Dec, scale: u8) -> Option<Dec> {
    let grow = scale.checked_sub(number.scale())?;
    let factor = 10_i128.checked_pow(u32::from(grow))?;
    Dec::new(number.mantissa().checked_mul(factor)?, scale)
}

/// The type of a present value of `ty`.
pub(super) fn present(ty: &CoreType) -> &CoreType {
    match ty {
        CoreType::Option { inner } => inner,
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => ty,
    }
}

/// Decode typed data from IR JSON, keeping every exact integer an integer.
///
/// # Errors
/// The value does not have the shape of `T`.
pub(super) fn decode<T: DeserializeOwned>(value: JsonValue) -> Result<T, String> {
    T::deserialize(value.into_deserializer()).map_err(|e: serde::de::value::Error| e.to_string())
}
