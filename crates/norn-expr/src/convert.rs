//! Pure exact decimal rescaling and typed [`Value`] ↔ [`norn_core::Value`]
//! conversions.

use std::borrow::Cow;
use std::collections::BTreeMap;

use norn_core::persisted::{parse_duration_nanos, parse_instant_nanos, rescale};
use norn_core::{Date, Dec, Value as CoreValue};
use norn_ir::calendar::civil_from_days;
use norn_ir::canonical::{JsonValue as CanonicalJson, nfc, serialize};
use norn_ir::v2::ty::CoreType;

use crate::{ExprError, Number, Value};

const NANOS_PER_SEC: i128 = 1_000_000_000;
const SECS_PER_DAY: i128 = 86_400;
const NANOS_PER_DAY: i128 = SECS_PER_DAY * NANOS_PER_SEC;

/// VAL-ROUND: quantize at a declared Decimal site using shared scaled arithmetic.
/// The declaration is the only scale/mode authority. Omission means refuse.
/// This does not admit a program or authorize a business mutation.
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

/// Converts a Norn [`Value`] to a typed [`norn_core::Value`] conforming to `ty`.
///
/// Strings and record keys are NFC-normalized (P6); colliding record keys after
/// NFC fail closed with [`ExprError::KeyCollision`].
///
/// # Errors
/// Returns [`ExprError::KeyCollision`] for colliding record keys,
/// [`ExprError::InvalidNumber`] for out-of-scale or unparseable exact decimals,
/// or [`ExprError::Evaluation`] when `value` does not match `ty`.
pub fn to_core_value(value: &Value, ty: &CoreType) -> Result<CoreValue, ExprError> {
    let mismatch = |expected: &str| ExprError::Evaluation {
        message: format!("expected {expected} for Core value conversion"),
    };
    match (ty, value) {
        (CoreType::Option { .. }, Value::Null) => Ok(CoreValue::None),
        (CoreType::Option { inner }, present) => {
            Ok(CoreValue::Some(Box::new(to_core_value(present, inner)?)))
        }
        (CoreType::Bool, Value::Bool(flag)) => Ok(CoreValue::Bool(*flag)),
        (CoreType::Int(_), Value::Number(number)) => number
            .as_str()
            .parse::<i64>()
            .map(CoreValue::Int)
            .map_err(|error| ExprError::InvalidNumber {
                input: number.as_str().to_owned(),
                reason: error.to_string(),
            }),
        (CoreType::Decimal(decimal), Value::Number(number)) => {
            parse_scaled_dec(number.as_str(), decimal.scale).map(CoreValue::Dec)
        }
        (CoreType::Decimal(decimal), Value::String(text)) => {
            parse_scaled_dec(text, decimal.scale).map(CoreValue::Dec)
        }
        (CoreType::Quantity(quantity), Value::Number(number)) => {
            parse_scaled_dec(number.as_str(), quantity.amount.scale).map(CoreValue::Dec)
        }
        (CoreType::Quantity(quantity), Value::String(text)) => {
            parse_scaled_dec(text, quantity.amount.scale).map(CoreValue::Dec)
        }
        (
            CoreType::Text { .. } | CoreType::Enum { .. } | CoreType::Currency,
            Value::String(text),
        ) => Ok(CoreValue::Text(nfc_cow(text).into_owned())),
        (CoreType::Date, Value::String(text)) => Date::parse(text)
            .map(CoreValue::Date)
            .ok_or_else(|| mismatch("ISO-8601 calendar date")),
        (CoreType::Instant, Value::String(text)) => parse_instant_nanos(text)
            .map(CoreValue::Instant)
            .ok_or_else(|| mismatch("RFC 3339 instant")),
        (CoreType::Duration, Value::String(text)) => parse_duration_nanos(text)
            .map(CoreValue::Duration)
            .ok_or_else(|| mismatch("ISO-8601 duration")),
        (CoreType::Duration, Value::Number(number)) => number
            .as_str()
            .parse::<i128>()
            .map(CoreValue::Duration)
            .map_err(|error| ExprError::InvalidNumber {
                input: number.as_str().to_owned(),
                reason: error.to_string(),
            }),
        (CoreType::List { elem, max_len }, Value::Array(items)) => {
            let cap = usize::try_from(*max_len).map_err(|_error| mismatch("bounded list"))?;
            if items.len() > cap {
                return Err(ExprError::Evaluation {
                    message: format!("list length {} exceeds declared maxLen {cap}", items.len()),
                });
            }
            let converted = items
                .iter()
                .map(|item| to_core_value(item, elem))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(CoreValue::List(converted))
        }
        (CoreType::Record { members }, Value::Object(entries)) => {
            record_to_core_value(members, entries)
        }
        (CoreType::JsonExt, other) => json_ext_to_core_value(other),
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
            | CoreType::Record { .. },
            _,
        ) => Err(mismatch("matching Core value")),
    }
}

fn record_to_core_value(
    members: &BTreeMap<String, CoreType>,
    entries: &BTreeMap<String, Value>,
) -> Result<CoreValue, ExprError> {
    let mut normalized = BTreeMap::new();
    for (key, item) in entries {
        let key = nfc_cow(key).into_owned();
        if normalized.insert(key.clone(), item).is_some() {
            return Err(ExprError::KeyCollision { key });
        }
    }
    if normalized.len() != members.len() {
        return Err(ExprError::Evaluation {
            message: format!(
                "record field count mismatch: expected {}, got {}",
                members.len(),
                normalized.len()
            ),
        });
    }
    let mut out = BTreeMap::new();
    for (name, field_ty) in members {
        let raw = normalized.get(name).ok_or_else(|| ExprError::Evaluation {
            message: format!("missing declared record field `{name}`"),
        })?;
        out.insert(name.clone(), to_core_value(raw, field_ty)?);
    }
    Ok(CoreValue::Record(out))
}

fn json_ext_to_core_value(other: &Value) -> Result<CoreValue, ExprError> {
    let bytes = serialize(&value_to_canonical(other)).map_err(|error| ExprError::Evaluation {
        message: format!("failed to canonicalize JsonExt value: {error}"),
    })?;
    let text = String::from_utf8(bytes).map_err(|error| ExprError::Evaluation {
        message: format!("canonical JSON was not UTF-8: {error}"),
    })?;
    Ok(CoreValue::Json(text))
}

/// Converts a [`norn_core::Value`] back into a Norn [`Value`].
///
/// # Errors
/// Returns [`ExprError::Evaluation`] if an instant falls outside years
/// `0001..=9999` or an opaque `Json` payload is malformed.
pub fn from_core_value(value: &CoreValue) -> Result<Value, ExprError> {
    Ok(match value {
        CoreValue::Bool(flag) => Value::Bool(*flag),
        CoreValue::Int(number) => Value::Number(Number::from(*number)),
        CoreValue::Dec(dec) => {
            let raw = dec.to_string();
            let parsed =
                norn_ir::Decimal::parse_wire(&raw).map_err(|error| ExprError::InvalidNumber {
                    input: raw,
                    reason: error.to_string(),
                })?;
            Value::Number(Number::from_canonical(parsed.canonical()))
        }
        CoreValue::Text(text) => Value::String(text.clone()),
        CoreValue::Date(date) => Value::String(date.to_string()),
        CoreValue::Instant(nanos) => {
            let formatted = format_instant_nanos(*nanos).ok_or_else(|| ExprError::Evaluation {
                message: format!("instant nanoseconds `{nanos}` out of RFC 3339 range"),
            })?;
            Value::String(formatted)
        }
        CoreValue::Duration(nanos) => Value::String(format_duration_nanos(*nanos)),
        CoreValue::None => Value::Null,
        CoreValue::Some(inner) => from_core_value(inner)?,
        CoreValue::List(items) => Value::Array(
            items
                .iter()
                .map(from_core_value)
                .collect::<Result<Vec<_>, _>>()?,
        ),
        CoreValue::Record(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, item)| Ok((key.clone(), from_core_value(item)?)))
                .collect::<Result<BTreeMap<_, _>, ExprError>>()?,
        ),
        CoreValue::Json(text) => {
            let runtime = norn_ir::RuntimeValue::from_json_text(text).map_err(|error| {
                ExprError::Evaluation {
                    message: format!("invalid Core Json value: {error}"),
                }
            })?;
            Value::try_from(&runtime)?
        }
    })
}

fn parse_scaled_dec(text: &str, scale: u8) -> Result<Dec, ExprError> {
    let parsed = Dec::parse(text).ok_or_else(|| ExprError::InvalidNumber {
        input: text.to_owned(),
        reason: "invalid Core decimal literal".to_owned(),
    })?;
    rescale(parsed, scale).ok_or_else(|| ExprError::InvalidNumber {
        input: text.to_owned(),
        reason: format!("decimal does not fit exactly at scale {scale}"),
    })
}

fn nfc_cow(text: &str) -> Cow<'_, str> {
    if text.is_ascii() {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(nfc(text))
    }
}

fn value_to_canonical(value: &Value) -> CanonicalJson {
    match value {
        Value::Null => CanonicalJson::Null,
        Value::Bool(flag) => CanonicalJson::Bool(*flag),
        Value::Number(number) => CanonicalJson::Number(number.as_str().to_owned()),
        Value::String(text) => CanonicalJson::String(text.clone()),
        Value::Array(items) => CanonicalJson::Array(items.iter().map(value_to_canonical).collect()),
        Value::Object(entries) => CanonicalJson::Object(
            entries
                .iter()
                .map(|(key, item)| (key.clone(), value_to_canonical(item)))
                .collect(),
        ),
    }
}

/// Format signed Unix-epoch nanoseconds as canonical RFC 3339 UTC.
fn format_instant_nanos(nanos: i128) -> Option<String> {
    let days = i64::try_from(nanos.checked_div_euclid(NANOS_PER_DAY)?).ok()?;
    let rem_day = nanos.checked_rem_euclid(NANOS_PER_DAY)?;
    let secs = rem_day.checked_div_euclid(NANOS_PER_SEC)?;
    let sub_nanos = rem_day.checked_rem_euclid(NANOS_PER_SEC)?;
    let (year, month, day) = civil_from_days(days)?;
    if !(1..=9999).contains(&year) {
        return None;
    }
    let hour = secs.checked_div_euclid(3600)?;
    let minute = secs.checked_rem_euclid(3600)?.checked_div_euclid(60)?;
    let second = secs.checked_rem_euclid(60)?;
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

fn format_duration_nanos(nanos: i128) -> String {
    let neg = nanos < 0;
    let abs = nanos.unsigned_abs();
    let secs = abs.checked_div_euclid(1_000_000_000).unwrap_or(0);
    let sub = abs.checked_rem_euclid(1_000_000_000).unwrap_or(0);
    let prefix = if neg { "-PT" } else { "PT" };
    if sub == 0 {
        format!("{prefix}{secs}S")
    } else {
        let frac = format!("{sub:09}");
        let trimmed = frac.trim_end_matches('0');
        format!("{prefix}{secs}.{trimmed}S")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use norn_ir::v2::ty::{CoreType, IntRange};

    use super::{from_core_value, to_core_value};
    use crate::{ExprError, Value};

    #[test]
    fn keys_colliding_after_nfc_are_refused() {
        let int_ty = CoreType::Int(IntRange { lo: 0, hi: 100 });
        crate::check_property(["", "a", "b", "é"], |suffix| {
            let a = format!("\u{e9}{suffix}");
            let b = format!("e\u{301}{suffix}");
            let record_ty = CoreType::Record {
                members: BTreeMap::from([
                    (a.clone(), int_ty.clone()),
                    ("x".to_owned(), int_ty.clone()),
                ]),
            };
            let composed = Value::object([(a.as_str(), Value::from(1)), ("x", Value::from(2))]);
            let converted = to_core_value(&composed, &record_ty);
            assert!(converted.is_ok());
            if let Ok(core_val) = converted {
                assert_eq!(from_core_value(&core_val), Ok(composed));
            }

            let colliding =
                Value::object([(a.as_str(), Value::from(1)), (b.as_str(), Value::from(2))]);
            assert_eq!(
                to_core_value(&colliding, &record_ty).err(),
                Some(ExprError::KeyCollision { key: a })
            );
        });
    }
}
