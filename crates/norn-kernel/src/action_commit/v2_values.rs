//! Conversion between Ring-0 [`norn_core::Value`]s and persisted
//! [`norn_ir::RuntimeValue`]s for v2 actions and laws, plus IR JSON decoding.

use std::collections::BTreeMap;

use norn_core::{Date, Dec, Value};
use norn_ir::calendar::{civil_from_days, days_from_civil};
use norn_ir::v2::ty::CoreType;
use norn_ir::{JsonValue, RuntimeValue};
use serde::de::{DeserializeOwned, IntoDeserializer};

use super::{Refused, unwired};

const NANOS_PER_SEC: i128 = 1_000_000_000;
const SECS_PER_DAY: i128 = 86_400;
const NANOS_PER_DAY: i128 = SECS_PER_DAY * NANOS_PER_SEC;

/// Convert a persisted [`RuntimeValue`] into a [`Value`] of `ty`, returning
/// `None` when the shape, range, or lexical form does not match.
pub(crate) fn core(ty: &CoreType, value: &RuntimeValue) -> Option<Value> {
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
        (CoreType::Instant, RuntimeValue::String(text)) => {
            parse_instant_nanos(text).map(Value::Instant)
        }
        (CoreType::Duration, RuntimeValue::String(text)) => {
            parse_duration_nanos(text).map(Value::Duration)
        }
        (CoreType::Duration, RuntimeValue::Number(number)) => {
            number.to_string().parse::<i128>().ok().map(Value::Duration)
        }
        (CoreType::List { elem, max_len }, RuntimeValue::Array(items)) => {
            if items.len() > usize::try_from(*max_len).ok()? {
                return None;
            }
            let out = items
                .iter()
                .map(|item| core(elem, item))
                .collect::<Option<Vec<_>>>()?;
            Some(Value::List(out))
        }
        (CoreType::Record { members }, RuntimeValue::Object(map)) => {
            if map.len() != members.len() {
                return None;
            }
            let mut out = BTreeMap::new();
            for (name, field_ty) in members {
                let raw = map.get(name)?;
                out.insert(name.clone(), core(field_ty, raw)?);
            }
            Some(Value::Record(out))
        }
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

/// Convert an evaluated [`Value`] into its persisted [`RuntimeValue`] form.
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

/// The type of a present value of `ty`.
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

/// `number` at `scale` decimal places, exactly; `None` when it has more.
pub(crate) fn rescale(number: Dec, scale: u8) -> Option<Dec> {
    if number.scale() == scale {
        return Some(number);
    }
    if number.scale() < scale {
        let factor = 10_i128.checked_pow(u32::from(scale.checked_sub(number.scale())?))?;
        return Dec::new(number.mantissa().checked_mul(factor)?, scale);
    }
    let factor = 10_i128.checked_pow(u32::from(number.scale().checked_sub(scale)?))?;
    if number.mantissa().checked_rem(factor)? != 0 {
        return None;
    }
    Dec::new(number.mantissa().checked_div(factor)?, scale)
}

/// Parse an RFC 3339 instant (`YYYY-MM-DDTHH:MM:SS(.frac)?(Z|±HH:MM)`) into
/// signed nanoseconds since the Unix epoch.
pub(crate) fn parse_instant_nanos(text: &str) -> Option<i128> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || !matches!(bytes.get(10), Some(b'T' | b't')) {
        return None;
    }
    let date = Date::parse(text.get(..10)?)?;
    let days = days_from_civil(
        i64::from(date.year()),
        u32::from(date.month()),
        u32::from(date.day()),
    )?;
    if bytes.get(13) != Some(&b':') || bytes.get(16) != Some(&b':') {
        return None;
    }
    let hour = digits(text.get(11..13)?)?;
    let minute = digits(text.get(14..16)?)?;
    let second = digits(text.get(17..19)?)?;
    if !(0..24).contains(&hour) || !(0..60).contains(&minute) || !(0..60).contains(&second) {
        return None;
    }
    let rest = text.get(19..)?;
    let (frac_nanos, tz) = if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if digits_len == 0 || digits_len > 9 {
            return None;
        }
        let frac: i128 = after_dot.get(..digits_len)?.parse().ok()?;
        let scale = 10_i128.checked_pow(u32::try_from(9_usize.checked_sub(digits_len)?).ok()?)?;
        (frac.checked_mul(scale)?, after_dot.get(digits_len..)?)
    } else {
        (0_i128, rest)
    };
    let offset_secs: i128 = if tz == "Z" || tz == "z" {
        0
    } else if tz.len() == 6 && tz.as_bytes().get(3) == Some(&b':') {
        let sign: i128 = if tz.starts_with('+') {
            1
        } else if tz.starts_with('-') {
            -1
        } else {
            return None;
        };
        let oh = digits(tz.get(1..3)?)?;
        let om = digits(tz.get(4..6)?)?;
        if !(0..24).contains(&oh) || !(0..60).contains(&om) {
            return None;
        }
        sign.checked_mul(oh.checked_mul(3600)?.checked_add(om.checked_mul(60)?)?)?
    } else {
        return None;
    };
    let utc_secs = i128::from(days)
        .checked_mul(SECS_PER_DAY)?
        .checked_add(hour.checked_mul(3600)?)?
        .checked_add(minute.checked_mul(60)?)?
        .checked_add(second)?
        .checked_sub(offset_secs)?;
    utc_secs.checked_mul(NANOS_PER_SEC)?.checked_add(frac_nanos)
}

/// Format signed Unix-epoch nanoseconds as canonical RFC 3339 UTC.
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

/// Parse an ISO-8601 time duration (`[-+]?PT([0-9]+H)?([0-9]+M)?([0-9]+(\.[0-9]{1,9})?S)?`)
/// or signed nanosecond integer string.
pub(crate) fn parse_duration_nanos(text: &str) -> Option<i128> {
    if let Ok(raw) = text.parse::<i128>() {
        return Some(raw);
    }
    let (sign, body) = if let Some(rest) = text.strip_prefix('-') {
        (-1_i128, rest)
    } else if let Some(rest) = text.strip_prefix('+') {
        (1_i128, rest)
    } else {
        (1_i128, text)
    };
    let mut rest = body.strip_prefix("PT")?;
    if rest.is_empty() {
        return None;
    }
    let mut total: i128 = 0;
    if let Some((hours, after)) = rest.split_once('H') {
        let h = digits(hours)?;
        total = total.checked_add(h.checked_mul(3600)?.checked_mul(NANOS_PER_SEC)?)?;
        rest = after;
    }
    if let Some((mins, after)) = rest.split_once('M') {
        let m = digits(mins)?;
        total = total.checked_add(m.checked_mul(60)?.checked_mul(NANOS_PER_SEC)?)?;
        rest = after;
    }
    if !rest.is_empty() {
        let secs = rest.strip_suffix('S')?;
        let (whole, frac_nanos) = if let Some((w, f)) = secs.split_once('.') {
            if f.is_empty() || f.len() > 9 || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let frac: i128 = f.parse().ok()?;
            let scale = 10_i128.checked_pow(u32::try_from(9_usize.checked_sub(f.len())?).ok()?)?;
            (digits(w)?, frac.checked_mul(scale)?)
        } else {
            (digits(secs)?, 0)
        };
        total = total
            .checked_add(whole.checked_mul(NANOS_PER_SEC)?)?
            .checked_add(frac_nanos)?;
    }
    sign.checked_mul(total)
}

/// An unsigned run of ASCII digits; `None` for an empty, signed or other text.
fn digits(text: &str) -> Option<i128> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn format_duration_nanos(nanos: i128) -> String {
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

/// Decode typed data from IR JSON, keeping every exact integer an integer.
///
/// # Errors
/// The value does not have the shape of `T`.
pub(super) fn decode<T: DeserializeOwned>(value: JsonValue) -> Result<T, String> {
    T::deserialize(value.into_deserializer()).map_err(|e: serde::de::value::Error| e.to_string())
}
