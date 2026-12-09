use norn_core::{Date, Dec, Value};
use norn_ir::RuntimeValue;
use norn_ir::v2::ty::CoreType;

pub(crate) fn to_core(ty: &CoreType, value: &RuntimeValue) -> Option<Value> {
    match (ty, value) {
        (CoreType::Option { .. }, RuntimeValue::Null) => Some(Value::None),
        (CoreType::Option { inner }, present) => {
            to_core(inner, present).map(|v| Value::Some(Box::new(v)))
        }
        (CoreType::Bool, RuntimeValue::Bool(flag)) => Some(Value::Bool(*flag)),
        (CoreType::Int(_), RuntimeValue::Number(number)) => {
            number.to_string().parse().ok().map(Value::Int)
        }
        (CoreType::Decimal(decimal), RuntimeValue::Number(number)) => {
            at_scale(&number.to_string(), decimal.scale)
        }
        (CoreType::Quantity(quantity), RuntimeValue::Number(number)) => {
            at_scale(&number.to_string(), quantity.amount.scale)
        }
        (CoreType::Decimal(decimal), RuntimeValue::String(text)) => at_scale(text, decimal.scale),
        (CoreType::Quantity(quantity), RuntimeValue::String(text)) => {
            at_scale(text, quantity.amount.scale)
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
        Value::Int(number) => RuntimeValue::from_json_text(number.to_string()).ok(),
        Value::Dec(number) => match decimals {
            Decimals::Exact => RuntimeValue::from_json_text(number.to_string()).ok(),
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
        Value::Instant(_) | Value::Duration(_) => None,
    }
}

pub(crate) fn wire_like(shape: &Value, stored: RuntimeValue) -> RuntimeValue {
    if let Value::Some(inner) = shape {
        return wire_like(inner, stored);
    }
    if let (Value::Dec(dec), RuntimeValue::Number(number)) = (shape, &stored) {
        let text = number.to_string();
        if let Some(Value::Dec(scaled)) = at_scale(&text, dec.scale()) {
            return RuntimeValue::String(scaled.to_string());
        }
        return RuntimeValue::String(text);
    }
    stored
}
