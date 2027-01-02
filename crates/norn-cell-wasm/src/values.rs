use norn_core::persisted::parse_instant_nanos;
use norn_core::{Date, Dec, Value};
use norn_ir::calendar::civil_from_days;
use norn_ir::v2::ty::CoreType;
use norn_ir::{Decimal, RuntimeValue};

const NANOS_PER_SEC: i128 = 1_000_000_000;
const SECS_PER_DAY: i128 = 86_400;
const NANOS_PER_DAY: i128 = SECS_PER_DAY * NANOS_PER_SEC;

pub(crate) fn to_core(ty: &CoreType, value: &RuntimeValue) -> Option<Value> {
    match (ty, value) {
        (CoreType::Option { .. }, RuntimeValue::Null) => Some(Value::None),
        (CoreType::Option { inner }, present) => {
            to_core(inner, present).map(|v| Value::Some(Box::new(v)))
        }
        (CoreType::Bool, RuntimeValue::Bool(flag)) => Some(Value::Bool(*flag)),
        (CoreType::Int(_), RuntimeValue::Number(number)) => number.to_i64().map(Value::Int),
        (CoreType::Decimal(decimal), value) => scaled_value(value, decimal.scale),
        (CoreType::Quantity(quantity), value) => scaled_value(value, quantity.amount.scale),
        (
            CoreType::Text { .. } | CoreType::Enum { .. } | CoreType::Currency,
            RuntimeValue::String(text),
        ) => Some(Value::Text(text.clone())),
        (CoreType::Date, RuntimeValue::String(text)) => Date::parse(text).map(Value::Date),
        (CoreType::Instant, RuntimeValue::String(text)) => parse_instant_nanos(text)
            .filter(|nanos| format_instant_nanos(*nanos).is_some())
            .map(Value::Instant),
        (
            CoreType::Bool
            | CoreType::Int(_)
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

fn scaled_value(value: &RuntimeValue, scale: u8) -> Option<Value> {
    match value {
        RuntimeValue::Number(number) => at_scale(&number.canonical(), scale),
        RuntimeValue::String(text) => at_scale(text, scale),
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => None,
    }
}

fn at_scale(text: &str, scale: u8) -> Option<Value> {
    let dec = Dec::parse(text)?;
    let mut mantissa = dec.mantissa();
    for _ in dec.scale()..scale {
        mantissa = mantissa.checked_mul(10)?;
    }
    for _ in scale..dec.scale() {
        if mantissa.checked_rem(10)? != 0 {
            return None;
        }
        mantissa = mantissa.checked_div(10)?;
    }
    Dec::new(mantissa, scale).map(Value::Dec)
}

pub(crate) fn to_runtime(value: &Value) -> Option<RuntimeValue> {
    lower(value, Decimals::Exact)
}

pub(crate) fn to_wire(value: &Value) -> Option<RuntimeValue> {
    lower(value, Decimals::Text)
}

#[derive(Clone, Copy)]
enum Decimals {
    Exact,
    Text,
}

fn lower(value: &Value, decimals: Decimals) -> Option<RuntimeValue> {
    match value {
        Value::Bool(flag) => Some(RuntimeValue::Bool(*flag)),
        Value::Int(number) => Some(RuntimeValue::Number(Decimal::from(*number))),
        Value::Dec(number) => match decimals {
            Decimals::Exact => Decimal::parse(&number.to_string())
                .ok()
                .map(RuntimeValue::Number),
            Decimals::Text => Some(RuntimeValue::String(number.to_string())),
        },
        Value::Text(text) => Some(RuntimeValue::String(text.clone())),
        Value::Date(date) => Some(RuntimeValue::String(date.to_string())),
        Value::None => Some(RuntimeValue::Null),
        Value::Some(inner) => lower(inner, decimals),
        Value::List(items) => items
            .iter()
            .map(|item| lower(item, decimals))
            .collect::<Option<_>>()
            .map(RuntimeValue::Array),
        Value::Record(members) => members
            .iter()
            .map(|(name, member)| lower(member, decimals).map(|v| (name.clone(), v)))
            .collect::<Option<_>>()
            .map(RuntimeValue::Object),
        Value::Json(text) => RuntimeValue::from_json_text(text).ok(),
        Value::Instant(nanos) => format_instant_nanos(*nanos).map(RuntimeValue::String),
        Value::Duration(_) => None,
    }
}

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

fn wire_decimal(scale: u8, stored: &RuntimeValue) -> RuntimeValue {
    match stored {
        RuntimeValue::Number(number) => {
            let text = number.canonical();
            if let Some(Value::Dec(scaled)) = at_scale(&text, scale) {
                RuntimeValue::String(scaled.to_string())
            } else {
                RuntimeValue::String(text)
            }
        }
        RuntimeValue::String(text) => {
            if let Some(Value::Dec(scaled)) = at_scale(text, scale) {
                RuntimeValue::String(scaled.to_string())
            } else {
                stored.clone()
            }
        }
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => stored.clone(),
    }
}

pub(crate) fn wire_typed(ty: &CoreType, stored: &RuntimeValue) -> RuntimeValue {
    match ty {
        CoreType::Option { inner } => {
            if matches!(stored, RuntimeValue::Null) {
                RuntimeValue::Null
            } else {
                wire_typed(inner, stored)
            }
        }
        CoreType::Decimal(decimal) => wire_decimal(decimal.scale, stored),
        CoreType::Quantity(quantity) => wire_decimal(quantity.amount.scale, stored),
        CoreType::List { elem, .. } => match stored {
            RuntimeValue::Array(items) => {
                RuntimeValue::Array(items.iter().map(|item| wire_typed(elem, item)).collect())
            }
            RuntimeValue::Null
            | RuntimeValue::Bool(_)
            | RuntimeValue::Number(_)
            | RuntimeValue::String(_)
            | RuntimeValue::Object(_) => stored.clone(),
        },
        CoreType::Record { members } => match stored {
            RuntimeValue::Object(map) => RuntimeValue::Object(
                map.iter()
                    .map(|(k, v)| {
                        let shown = members
                            .get(k)
                            .map_or_else(|| v.clone(), |t| wire_typed(t, v));
                        (k.clone(), shown)
                    })
                    .collect(),
            ),
            RuntimeValue::Null
            | RuntimeValue::Bool(_)
            | RuntimeValue::Number(_)
            | RuntimeValue::String(_)
            | RuntimeValue::Array(_) => stored.clone(),
        },
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::JsonExt => stored.clone(),
    }
}

pub(crate) fn wire_like(shape: &Value, stored: RuntimeValue) -> RuntimeValue {
    match shape {
        Value::Some(inner) => wire_like(inner, stored),
        Value::Dec(dec) => wire_decimal(dec.scale(), &stored),
        Value::List(items) => match (items.first(), stored) {
            (Some(first), RuntimeValue::Array(arr)) => {
                RuntimeValue::Array(arr.into_iter().map(|item| wire_like(first, item)).collect())
            }
            (_, other) => other,
        },
        Value::Record(fields) => match stored {
            RuntimeValue::Object(map) => RuntimeValue::Object(
                map.into_iter()
                    .map(|(k, v)| {
                        let shown = match fields.get(&k) {
                            Some(s) => wire_like(s, v),
                            None => v,
                        };
                        (k, shown)
                    })
                    .collect(),
            ),
            other @ (RuntimeValue::Null
            | RuntimeValue::Bool(_)
            | RuntimeValue::Number(_)
            | RuntimeValue::String(_)
            | RuntimeValue::Array(_)) => other,
        },
        Value::Bool(_)
        | Value::Int(_)
        | Value::Text(_)
        | Value::Date(_)
        | Value::Instant(_)
        | Value::Duration(_)
        | Value::None
        | Value::Json(_) => stored,
    }
}
