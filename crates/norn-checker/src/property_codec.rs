use norn_ir::{PropertyKind, RuntimeValue, RuntimeValueError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodedValue {
    Null,
    Integer(i64),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropertyCodecError {
    ValueType(&'static str),
    Corrupt,
    Runtime(RuntimeValueError),
}

pub const INEXACT: &str = "core.values.inexact";

#[must_use]
pub const fn runtime_error_code(error: &RuntimeValueError) -> Option<&'static str> {
    match error {
        RuntimeValueError::Inexact { .. } | RuntimeValueError::NonFinite => Some(INEXACT),
        RuntimeValueError::InvalidJson { .. } => None,
    }
}

pub(crate) fn stored_value(
    kind: PropertyKind,
    value: &RuntimeValue,
) -> Result<RuntimeValue, PropertyCodecError> {
    decode(kind, &encode(kind, value)?)
}

pub fn encode(
    kind: PropertyKind,
    value: &RuntimeValue,
) -> Result<EncodedValue, PropertyCodecError> {
    if value.is_null() {
        return Ok(EncodedValue::Null);
    }
    match kind {
        PropertyKind::Text
        | PropertyKind::Enum
        | PropertyKind::Date
        | PropertyKind::Timestamp
        | PropertyKind::Duration => value
            .as_str()
            .map(|text| EncodedValue::Text(text.to_owned()))
            .ok_or(PropertyCodecError::ValueType("a string")),
        PropertyKind::Decimal => {
            let decimal = match value {
                RuntimeValue::Number(number) => Some(*number),
                RuntimeValue::String(text) if is_decimal(text) => {
                    Some(text.parse().map_err(PropertyCodecError::Runtime)?)
                }
                RuntimeValue::Null
                | RuntimeValue::Bool(_)
                | RuntimeValue::String(_)
                | RuntimeValue::Array(_)
                | RuntimeValue::Object(_) => None,
            };
            decimal
                .map(|decimal| EncodedValue::Text(decimal.canonical()))
                .ok_or(PropertyCodecError::ValueType("an exact decimal"))
        }
        PropertyKind::Integer => integer(value)
            .map(EncodedValue::Integer)
            .ok_or(PropertyCodecError::ValueType("a signed 64-bit integer")),
        PropertyKind::Boolean => value
            .as_bool()
            .map(|flag| EncodedValue::Integer(i64::from(flag)))
            .ok_or(PropertyCodecError::ValueType("a boolean")),
        PropertyKind::Record if !matches!(value, RuntimeValue::Object(_)) => {
            Err(PropertyCodecError::ValueType("a record object"))
        }
        PropertyKind::Record | PropertyKind::JsonExt => {
            let bytes = value
                .canonical_json()
                .map_err(PropertyCodecError::Runtime)?;
            Ok(EncodedValue::Text(
                String::from_utf8_lossy(&bytes).into_owned(),
            ))
        }
        PropertyKind::Ref | PropertyKind::DecimalBinding => {
            Err(PropertyCodecError::ValueType("a resolved property kind"))
        }
    }
}

pub fn decode(
    kind: PropertyKind,
    value: &EncodedValue,
) -> Result<RuntimeValue, PropertyCodecError> {
    match (kind, value) {
        (_, EncodedValue::Null) => Ok(RuntimeValue::Null),
        (
            PropertyKind::Text
            | PropertyKind::Enum
            | PropertyKind::Date
            | PropertyKind::Timestamp
            | PropertyKind::Duration,
            EncodedValue::Text(text),
        ) => Ok(RuntimeValue::String(text.clone())),
        (PropertyKind::Decimal, EncodedValue::Text(text)) => text
            .parse::<norn_ir::Decimal>()
            .ok()
            .map(RuntimeValue::Number)
            .ok_or(PropertyCodecError::Corrupt),
        (PropertyKind::Integer, EncodedValue::Integer(number)) => Ok(RuntimeValue::from(*number)),
        (PropertyKind::Integer, EncodedValue::Text(text)) => text
            .parse::<i64>()
            .ok()
            .map(RuntimeValue::from)
            .ok_or(PropertyCodecError::Corrupt),
        (PropertyKind::Boolean, EncodedValue::Integer(0)) => Ok(RuntimeValue::Bool(false)),
        (PropertyKind::Boolean, EncodedValue::Integer(1)) => Ok(RuntimeValue::Bool(true)),
        (PropertyKind::Record, EncodedValue::Text(text)) => {
            let value = RuntimeValue::from_json_text(text).map_err(PropertyCodecError::Runtime)?;
            if matches!(value, RuntimeValue::Object(_)) {
                Ok(value)
            } else {
                Err(PropertyCodecError::Corrupt)
            }
        }
        (PropertyKind::JsonExt, EncodedValue::Text(text)) => {
            RuntimeValue::from_json_text(text).map_err(PropertyCodecError::Runtime)
        }
        _ => Err(PropertyCodecError::Corrupt),
    }
}

fn integer(value: &RuntimeValue) -> Option<i64> {
    match value {
        RuntimeValue::Number(number) => number.to_i64(),
        RuntimeValue::String(text) => text.parse().ok(),
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => None,
    }
}

fn is_decimal(text: &str) -> bool {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = match unsigned.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (unsigned, None),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    digits(whole) && (whole == "0" || !whole.starts_with('0')) && fraction.is_none_or(digits)
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "codec round-trip fixtures")]
mod tests {
    use super::encode;
    use norn_ir::{PropertyKind, RuntimeValue};
    use norn_testkit::hegel::generators as gs;

    #[test]
    fn val_exact_decimal_codec_is_idempotent() {
        crate::hegel(256, |tc| {
            let whole = tc.draw(gs::integers::<i64>());
            let fraction = tc.draw(gs::integers::<u32>().max_value(999_999));
            let text = format!("{whole}.{fraction:06}");
            let value = RuntimeValue::from_json_text(&text).expect("decimal text");
            let stored = encode(PropertyKind::Decimal, &value).expect("encodes");
            let back = super::decode(PropertyKind::Decimal, &stored).expect("decodes");
            assert_eq!(&back, &value);
            let from_text =
                encode(PropertyKind::Decimal, &RuntimeValue::from(text)).expect("text encodes");
            assert_eq!(from_text, stored);
            let wire = serde_json::to_string(&back).expect("wire");
            assert_eq!(
                RuntimeValue::from_json_text(wire).expect("wire decodes"),
                value
            );
        });
    }
}
