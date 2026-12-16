#![doc = " Conversion between Ring-0 [`norn_core::Value`]s and persisted"]
#![doc = " [`norn_ir::RuntimeValue`]s for v2 actions and laws, plus IR JSON decoding."]

use std::collections::BTreeMap;

use norn_core::{Value, persisted::rescale};
use norn_ir::calendar::civil_from_days;
use norn_ir::v2::ty::CoreType;
use norn_ir::{JsonValue, RuntimeValue};
use serde::de::{DeserializeOwned, IntoDeserializer};

use super::{Refused, unwired};

const NANOS_PER_SEC: i128 = 1_000_000_000;
const SECS_PER_DAY: i128 = 86_400;
const NANOS_PER_DAY: i128 = SECS_PER_DAY * NANOS_PER_SEC;

#[doc = " Convert an evaluated [`Value`] into its persisted [`RuntimeValue`] form."]
pub(super) fn runtime<X>(value: &Value, ty: &CoreType) -> Result<RuntimeValue, Refused<X>> {
    let fail = || unwired("a v2 value has no stored form");
    match (value, ty) {
        (Value::Dec(number), CoreType::Decimal(decimal)) => {
            let scaled = rescale(*number, decimal.scale).ok_or_else(fail)?;
            Ok(RuntimeValue::String(scaled.to_string()))
        }
        (Value::Dec(number), CoreType::Quantity(quantity)) => {
            let scaled = rescale(*number, quantity.amount.scale).ok_or_else(fail)?;
            Ok(RuntimeValue::String(scaled.to_string()))
        }
        (Value::Dec(number), _) => Ok(RuntimeValue::String(number.to_string())),
        (Value::Bool(flag), _) => Ok(RuntimeValue::Bool(*flag)),
        (Value::Int(number), _) => {
            RuntimeValue::from_json_text(number.to_string()).map_err(|_e| fail())
        }
        (Value::Text(text), _) => Ok(RuntimeValue::String(text.clone())),
        (Value::Date(date), _) => Ok(RuntimeValue::String(date.to_string())),
        (Value::Instant(nanos), _) => format_instant_nanos(*nanos)
            .map(RuntimeValue::String)
            .ok_or_else(fail),
        (Value::Duration(nanos), _) => Ok(RuntimeValue::String(format_duration_nanos(*nanos))),
        (Value::None, _) => Ok(RuntimeValue::Null),
        (Value::Some(inner), _) => runtime(inner, present(ty)),
        (Value::List(items), CoreType::List { elem, .. }) => {
            let out = items
                .iter()
                .map(|item| runtime(item, elem))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(RuntimeValue::Array(out))
        }
        (Value::List(items), _) => {
            let out = items
                .iter()
                .map(|item| runtime(item, ty))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(RuntimeValue::Array(out))
        }
        (Value::Record(fields), CoreType::Record { members }) => {
            let mut out = BTreeMap::new();
            for (name, val) in fields {
                let field_ty = members.get(name).unwrap_or(ty);
                out.insert(name.clone(), runtime(val, field_ty)?);
            }
            Ok(RuntimeValue::Object(out))
        }
        (Value::Record(fields), _) => {
            let mut out = BTreeMap::new();
            for (name, val) in fields {
                out.insert(name.clone(), runtime(val, ty)?);
            }
            Ok(RuntimeValue::Object(out))
        }
        (Value::Json(text), _) => RuntimeValue::from_json_text(text).map_err(|_e| fail()),
    }
}

#[doc = " The type of a present value of `ty`."]
pub(crate) fn present(ty: &CoreType) -> &CoreType {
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

#[doc = " Format signed Unix-epoch nanoseconds as canonical RFC 3339 UTC."]
fn format_instant_nanos(nanos: i128) -> Option<String> {
    let days = i64::try_from(nanos.div_euclid(NANOS_PER_DAY)).ok()?;
    let rem_day = nanos.rem_euclid(NANOS_PER_DAY);
    let secs = rem_day.div_euclid(NANOS_PER_SEC);
    let sub_nanos = rem_day.rem_euclid(NANOS_PER_SEC);
    let (year, month, day) = civil_from_days(days)?;
    if !(1..=9999).contains(&year) {
        return None;
    }
    let hour = secs.div_euclid(3600);
    let minute = secs.rem_euclid(3600).div_euclid(60);
    let second = secs.rem_euclid(60);
    if sub_nanos == 0 {
        Some(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
        ))
    } else {
        let frac = format!("{sub_nanos:09}");
        let trimmed = frac.trim_end_matches('0');
        Some(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{trimmed}Z"
        ))
    }
}

pub(in crate::action_commit) fn format_duration_nanos(nanos: i128) -> String {
    let neg = nanos < 0;
    let abs = nanos.unsigned_abs();
    let secs = abs.div_euclid(1_000_000_000);
    let sub = abs.rem_euclid(1_000_000_000);
    let prefix = if neg { "-PT" } else { "PT" };
    if sub == 0 {
        format!("{prefix}{secs}S")
    } else {
        let frac = format!("{sub:09}");
        let trimmed = frac.trim_end_matches('0');
        format!("{prefix}{secs}.{trimmed}S")
    }
}

#[doc = " Decode typed data from IR JSON, keeping every exact integer an integer."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " The value does not have the shape of `T`."]
pub(super) fn decode<T: DeserializeOwned>(value: JsonValue) -> Result<T, String> {
    T::deserialize(value.into_deserializer()).map_err(|e: serde::de::value::Error| e.to_string())
}
