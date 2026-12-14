//! Source schema conversion shared by mapping and typed permission reads.
use super::Derivation;
use norn_expr::Type;
use norn_ir::{Decimal, RuntimeValue};

/// Decode source fields once under their declared schema. Entitlement
/// programs consume these values directly through the Core snapshot decoder.
pub(super) fn conform_runtime(
    raw: Option<&norn_canonical::JsonValue>,
    ty: &Type,
    derivation: Derivation,
) -> Result<RuntimeValue, String> {
    use norn_canonical::JsonValue as Json;
    match (raw, ty) {
        (None | Some(Json::Null), Type::Optional(_)) => Ok(RuntimeValue::Null),
        (Some(Json::String(empty)), Type::Optional(inner))
            if empty.is_empty() && matches!(**inner, Type::Enum { .. } | Type::Date) =>
        {
            Ok(RuntimeValue::Null)
        }
        (raw, Type::Optional(inner)) => conform_runtime(raw, inner, derivation),
        (None | Some(Json::Null), _) => Err(format!("is required (expected {})", expected(ty))),
        (Some(Json::String(text)), Type::Enum { values }) => {
            if values.contains(text) {
                Ok(RuntimeValue::String(text.clone()))
            } else {
                Err(format!("value {text:?} is not one of {values:?}"))
            }
        }
        (Some(Json::String(text)), Type::Text { .. } | Type::Duration) => {
            Ok(RuntimeValue::String(text.clone()))
        }
        (Some(Json::String(text)), Type::Date) => {
            norn_expr::temporal::validate_date(text).map_err(|failure| failure.to_string())?;
            Ok(RuntimeValue::String(text.clone()))
        }
        (Some(Json::String(text)), Type::Timestamp { .. }) => {
            norn_expr::temporal::canonical_timestamp(text)
                .map(RuntimeValue::String)
                .map_err(|failure| failure.to_string())
        }
        (Some(Json::Number(number)), Type::Integer) if number.parse::<i64>().is_ok() => {
            number_value(number)
        }
        (Some(Json::Number(number)), Type::Number | Type::Decimal { .. }) => number_value(number),
        (Some(Json::String(text)), Type::Number | Type::Decimal { .. })
            if derivation == Derivation::V2 =>
        {
            Decimal::parse_wire(text)
                .map(RuntimeValue::Number)
                .map_err(|failure| failure.to_string())
        }
        (Some(Json::String(text)), Type::Number | Type::Decimal { .. })
            if derivation == Derivation::V1DecimalText
                && norn_ir::Decimal::is_wire_decimal(text) =>
        {
            number_value(text)
        }
        (Some(Json::Bool(flag)), Type::Bool) => Ok(RuntimeValue::Bool(*flag)),
        (Some(value), Type::Json) | (Some(value @ Json::Array(_)), Type::List(_)) => {
            any_value(value)
        }
        (Some(value), ty) => Err(format!("value {} is not {}", shown(value), expected(ty))),
    }
}

/// A source value as its JSON text, cut at 80 characters.
fn shown(value: &norn_canonical::JsonValue) -> String {
    use norn_canonical::JsonValue as Json;
    let text = match value {
        Json::Null => "null".to_owned(),
        Json::Bool(flag) => flag.to_string(),
        Json::Number(number) => number.clone(),
        Json::String(text) => serde_json::to_string(text).unwrap_or_default(),
        Json::Array(items) => format!("[{} items]", items.len()),
        Json::Object(members) => format!("{{{} members}}", members.len()),
    };
    if text.chars().count() > 80 {
        format!("{}…", text.chars().take(80).collect::<String>())
    } else {
        text
    }
}

/// The type a source field must have, in words.
fn expected(ty: &Type) -> String {
    match ty {
        Type::Bool => "a boolean (true or false)".to_owned(),
        Type::Text { .. } => "text (a JSON string)".to_owned(),
        Type::Integer => "an integer (a JSON number without a fraction)".to_owned(),
        Type::Decimal { scale, .. } => format!(
            "a decimal with up to {scale} fraction digits (a JSON number, or exact decimal text such as \"12.50\")"
        ),
        Type::DecimalBinding { .. } | Type::Number => "a number (a JSON number)".to_owned(),
        Type::Timestamp { .. } => {
            "a timestamp (RFC 3339 text with an offset, such as \"2026-11-19T10:00:00Z\")"
                .to_owned()
        }
        Type::Date => "a date (text such as \"2026-11-19\")".to_owned(),
        Type::Duration => "a duration (text)".to_owned(),
        Type::Enum { values } => format!("one of {}", values.join(", ")),
        Type::Json => "JSON".to_owned(),
        Type::Record(name) => format!("a {name} record"),
        Type::List(item) => format!("a list of {}", expected(item)),
        Type::Optional(inner) => format!("{} or null", expected(inner)),
        other => format!("{other:?}"),
    }
}

fn number_value(number: &str) -> Result<RuntimeValue, String> {
    Decimal::parse_wire(number)
        .map(RuntimeValue::Number)
        .map_err(|reason| format!("invalid number `{number}`: {reason}"))
}

fn any_value(value: &norn_canonical::JsonValue) -> Result<RuntimeValue, String> {
    use norn_canonical::JsonValue as Json;
    Ok(match value {
        Json::Null => RuntimeValue::Null,
        Json::Bool(flag) => RuntimeValue::Bool(*flag),
        Json::Number(number) => number_value(number)?,
        Json::String(text) => RuntimeValue::String(text.clone()),
        Json::Array(items) => {
            RuntimeValue::Array(items.iter().map(any_value).collect::<Result<_, _>>()?)
        }
        Json::Object(members) => RuntimeValue::Object(
            members
                .iter()
                .map(|(key, member)| any_value(member).map(|member| (key.clone(), member)))
                .collect::<Result<_, _>>()?,
        ),
    })
}
