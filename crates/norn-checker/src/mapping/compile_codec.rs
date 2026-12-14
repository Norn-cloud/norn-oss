//! Runtime value conformance, action-input encoding, and row refusal types.

use norn_expr::{Type, Value};
use norn_ir::{Decimal, RuntimeValue};

use super::err;
use crate::{Diagnostic, Span};

/// MAP-DERIVATION-1: the runtime derivation a mapping bundle was captured under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Derivation {
    /// Before MAP-DECIMAL-TEXT-1: decimal text refuses.
    V1,
    /// Unversioned (`1`) derivation accepting plain decimal text.
    V1DecimalText,
    /// MAP-DECIMAL-TEXT-1: strict wire decimal text decoder.
    V2,
}

impl Derivation {
    /// The derivation new captures use.
    pub const CURRENT: Self = Self::V2;

    /// Whether exact decimal text conforms to a declared decimal.
    #[must_use]
    pub const fn decimal_text(self) -> bool {
        matches!(self, Self::V1DecimalText | Self::V2)
    }
}

/// One map's refusal of one source row (`MAP-EXPLAIN-1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowRefusal {
    /// The stable diagnostic code (`mapping.runtime.*`).
    pub code: &'static str,
    /// The map (mapping rule) that refused the row.
    pub map: String,
    /// The refused document's index in the applied batch.
    pub document: usize,
    /// The nonconforming field, when the refusal is one.
    pub field: Option<FieldRefusal>,
    /// The refusal in words, without the map prefix.
    pub reason: String,
}

/// A source field that does not conform to its declared type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldRefusal {
    /// The source field.
    pub field: String,
    /// The value it held, as canonical JSON text; `None` when absent.
    pub value: Option<String>,
    /// The declared type, in words.
    pub expected: String,
    /// Why the value does not conform.
    pub reason: String,
}

impl RowRefusal {
    /// The diagnostic [`super::CompiledMapping::apply`] reports for this refusal.
    #[must_use]
    pub fn diagnostic(&self) -> Diagnostic {
        err(
            self.code,
            format!("map {:?}: {}", self.map, self.reason),
            Span::from_segments(["documents", &self.document.to_string()]),
        )
    }
}

pub(super) struct Refused {
    pub(super) code: &'static str,
    pub(super) reason: String,
    pub(super) field: Option<Box<FieldRefusal>>,
}

impl From<(&'static str, String)> for Refused {
    fn from((code, reason): (&'static str, String)) -> Self {
        Self {
            code,
            reason,
            field: None,
        }
    }
}

pub(super) fn json_text(v: &norn_canonical::JsonValue) -> String {
    norn_canonical::serialize_json(v)
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_else(|| format!("{v:?}"))
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "foreign non-exhaustive Type"
)]
pub(super) fn type_name(ty: &Type) -> String {
    match ty {
        Type::Optional(i) => format!("optional {}", type_name(i)),
        Type::List(i) => format!("list of {}", type_name(i)),
        Type::Decimal { scale, .. } => {
            format!("decimal (scale {scale}; a JSON number or exact decimal text)")
        }
        Type::Enum { values } => format!("one of {values:?}"),
        Type::Bool => "boolean".into(),
        Type::Text { .. } => "text".into(),
        Type::Integer => "integer".into(),
        Type::Number => "decimal (a JSON number or exact decimal text)".into(),
        Type::Timestamp { .. } => "timestamp (RFC 3339 with an offset)".into(),
        Type::Date => "date (YYYY-MM-DD)".into(),
        Type::Duration => "duration".into(),
        Type::Json => "JSON".into(),
        other => format!("{other:?}"),
    }
}

pub(super) fn conform(
    raw: Option<&norn_canonical::JsonValue>,
    ty: &Type,
    derivation: Derivation,
) -> Result<Value, String> {
    let val = conform_runtime(raw, ty, derivation)?;
    Value::try_from(&val).map_err(|e| e.to_string())
}

pub(super) fn conform_runtime(
    raw: Option<&norn_canonical::JsonValue>,
    ty: &Type,
    derivation: Derivation,
) -> Result<RuntimeValue, String> {
    use norn_canonical::JsonValue as Json;
    match (raw, ty) {
        (None | Some(Json::Null), Type::Optional(_)) => Ok(RuntimeValue::Null),
        (Some(Json::String(s)), Type::Optional(i))
            if s.is_empty() && matches!(**i, Type::Enum { .. } | Type::Date) =>
        {
            Ok(RuntimeValue::Null)
        }
        (raw, Type::Optional(i)) => conform_runtime(raw, i, derivation),
        (None | Some(Json::Null), _) => {
            Err(format!("is required (expected {})", expected_type(ty)))
        }
        (Some(Json::String(t)), Type::Enum { values }) => {
            if values.contains(t) {
                Ok(RuntimeValue::String(t.clone()))
            } else {
                Err(format!("value {t:?} is not one of {values:?}"))
            }
        }
        (Some(Json::String(t)), Type::Text { .. } | Type::Duration) => {
            Ok(RuntimeValue::String(t.clone()))
        }
        (Some(Json::String(t)), Type::Date) => {
            norn_expr::temporal::validate_date(t).map_err(|e| e.to_string())?;
            Ok(RuntimeValue::String(t.clone()))
        }
        (Some(Json::String(t)), Type::Timestamp { .. }) => {
            norn_expr::temporal::canonical_timestamp(t)
                .map(RuntimeValue::String)
                .map_err(|e| e.to_string())
        }
        (Some(Json::Number(n)), Type::Integer) if n.parse::<i64>().is_ok() => num_val(n),
        (Some(Json::Number(n)), Type::Number | Type::Decimal { .. }) => num_val(n),
        (Some(Json::String(t)), Type::Number | Type::Decimal { .. })
            if derivation == Derivation::V2 =>
        {
            Decimal::parse_wire(t)
                .map(RuntimeValue::Number)
                .map_err(|e| e.to_string())
        }
        (Some(Json::String(t)), Type::Number | Type::Decimal { .. })
            if derivation == Derivation::V1DecimalText && Decimal::is_wire_decimal(t) =>
        {
            num_val(t)
        }
        (Some(Json::Bool(b)), Type::Bool) => Ok(RuntimeValue::Bool(*b)),
        (Some(v), Type::Json) | (Some(v @ Json::Array(_)), Type::List(_)) => any_value(v),
        (Some(v), ty) => Err(format!(
            "value {} is not {}",
            shown_json(v),
            expected_type(ty)
        )),
    }
}

fn shown_json(v: &norn_canonical::JsonValue) -> String {
    use norn_canonical::JsonValue as Json;
    let s = match v {
        Json::Null => "null".into(),
        Json::Bool(b) => b.to_string(),
        Json::Number(n) => n.clone(),
        Json::String(s) => serde_json::to_string(s).unwrap_or_default(),
        Json::Array(a) => format!("[{} items]", a.len()),
        Json::Object(o) => format!("{{{} members}}", o.len()),
    };
    if s.chars().count() > 80 {
        format!("{}…", s.chars().take(80).collect::<String>())
    } else {
        s
    }
}

fn expected_type(ty: &Type) -> String {
    match ty {
        Type::Bool => "a boolean (true or false)".into(),
        Type::Text { .. } => "text (a JSON string)".into(),
        Type::Integer => "an integer (a JSON number without a fraction)".into(),
        Type::Decimal { scale, .. } => format!(
            "a decimal with up to {scale} fraction digits (a JSON number, or exact decimal text such as \"12.50\")"
        ),
        Type::DecimalBinding { .. } | Type::Number => "a number (a JSON number)".into(),
        Type::Timestamp { .. } => {
            "a timestamp (RFC 3339 text with an offset, such as \"2026-11-19T10:00:00Z\")".into()
        }
        Type::Date => "a date (text such as \"2026-11-19\")".into(),
        Type::Duration => "a duration (text)".into(),
        Type::Enum { values } => format!("one of {}", values.join(", ")),
        Type::Json => "JSON".into(),
        Type::Record(name) => format!("a {name} record"),
        Type::List(i) => format!("a list of {}", expected_type(i)),
        Type::Optional(i) => format!("{} or null", expected_type(i)),
        other => format!("{other:?}"),
    }
}

fn num_val(n: &str) -> Result<RuntimeValue, String> {
    Decimal::parse_wire(n)
        .map(RuntimeValue::Number)
        .map_err(|r| format!("invalid number `{n}`: {r}"))
}

fn any_value(v: &norn_canonical::JsonValue) -> Result<RuntimeValue, String> {
    use norn_canonical::JsonValue as Json;
    Ok(match v {
        Json::Null => RuntimeValue::Null,
        Json::Bool(b) => RuntimeValue::Bool(*b),
        Json::Number(n) => num_val(n)?,
        Json::String(s) => RuntimeValue::String(s.clone()),
        Json::Array(a) => RuntimeValue::Array(a.iter().map(any_value).collect::<Result<_, _>>()?),
        Json::Object(m) => RuntimeValue::Object(
            m.iter()
                .map(|(k, val)| any_value(val).map(|val| (k.clone(), val)))
                .collect::<Result<_, _>>()?,
        ),
    })
}

pub(super) fn encode(value: &Value, ty: &Type) -> Result<Option<RuntimeValue>, String> {
    match (value, ty) {
        (Value::Null, Type::Optional(_)) => Ok(Some(RuntimeValue::Null)),
        (v, Type::Optional(i)) => encode(v, i),
        (
            Value::String(t),
            Type::Text { .. }
            | Type::Date
            | Type::Timestamp { .. }
            | Type::Duration
            | Type::Enum { .. },
        ) => super::lens::enum_member(t, ty).map(|()| Some(RuntimeValue::String(t.clone()))),
        (Value::Number(n), Type::Integer) => {
            let i = n
                .as_str()
                .parse::<i64>()
                .map_err(|e| format!("{} is not an integer: {e}", n.as_str()))?;
            Ok(Some(RuntimeValue::Number(Decimal::from(i))))
        }
        (Value::Number(n), Type::Decimal { .. } | Type::Number) => n
            .as_str()
            .parse::<Decimal>()
            .map(|d| Some(RuntimeValue::Number(d)))
            .map_err(|e| format!("{} is not an exact decimal: {e}", n.as_str())),
        (Value::Bool(b), Type::Bool) => Ok(Some(RuntimeValue::Bool(*b))),
        (v, Type::Json) => encode_json(v).map(Some),
        (v, ty) => Err(format!("{v:?} is not a {ty:?}")),
    }
}

fn encode_json(value: &Value) -> Result<RuntimeValue, String> {
    Ok(match value {
        Value::Null => RuntimeValue::Null,
        Value::Bool(b) => RuntimeValue::Bool(*b),
        Value::String(s) => RuntimeValue::String(s.clone()),
        Value::Number(n) => {
            RuntimeValue::Number(n.as_str().parse::<Decimal>().map_err(|e| e.to_string())?)
        }
        Value::Array(a) => {
            RuntimeValue::Array(a.iter().map(encode_json).collect::<Result<_, _>>()?)
        }
        Value::Object(m) => RuntimeValue::Object(
            m.iter()
                .map(|(k, v)| Ok((k.clone(), encode_json(v)?)))
                .collect::<Result<_, String>>()?,
        ),
    })
}
