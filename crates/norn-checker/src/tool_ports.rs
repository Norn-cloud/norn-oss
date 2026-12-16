#![doc = " Compact JSON-Schema port lowering for `norn-checker-wasm`."]

use std::fmt;

use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortType {
    String,
    Integer,
    Number,
    Boolean,
    List(Box<PortType>),
    Nullable(Box<PortType>),
}

impl PortType {
    #[must_use]
    pub fn to_json(&self) -> Value {
        match self {
            Self::String => json!({"kind": "string"}),
            Self::Integer => json!({"kind": "integer"}),
            Self::Number => json!({"kind": "number"}),
            Self::Boolean => json!({"kind": "boolean"}),
            Self::List(inner) => json!({"kind": "list", "item": inner.to_json()}),
            Self::Nullable(inner) => json!({"kind": "nullable", "inner": inner.to_json()}),
        }
    }

    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::List(_) => "list",
            Self::Nullable(_) => "nullable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    Untyped,
    Unsupported(String),
}

impl Reason {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Untyped => "port.untyped",
            Self::Unsupported(_) => "port.unsupported",
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Untyped => f.write_str("schema has no type"),
            Self::Unsupported(msg) => f.write_str(msg),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported {
    pub path: String,
    pub reason: Reason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeRefusal {
    pub path: String,
    pub code: &'static str,
    pub expected: &'static str,
    pub found: &'static str,
}

#[doc = " # Errors"]
#[doc = " Returns [`Unsupported`] when the schema cannot be lowered."]
pub fn ports_from_schema(schema: &Value) -> Result<PortType, Unsupported> {
    match schema.get("type").and_then(Value::as_str) {
        Some("string") => Ok(PortType::String),
        Some("integer") => Ok(PortType::Integer),
        Some("number") => Ok(PortType::Number),
        Some("boolean") => Ok(PortType::Boolean),
        Some("array") => {
            let item = schema.get("items").ok_or_else(|| Unsupported {
                path: "/items".to_owned(),
                reason: Reason::Untyped,
            })?;
            Ok(PortType::List(Box::new(ports_from_schema(item)?)))
        }
        Some(other) => Err(Unsupported {
            path: String::new(),
            reason: Reason::Unsupported(format!("unsupported schema type '{other}'")),
        }),
        None => Err(Unsupported {
            path: String::new(),
            reason: Reason::Untyped,
        }),
    }
}

#[must_use]
pub fn edge_refusal(source: &PortType, target: &PortType) -> Option<EdgeRefusal> {
    if source == target {
        return None;
    }
    Some(EdgeRefusal {
        path: String::new(),
        code: "edge.type_mismatch",
        expected: target.name(),
        found: source.name(),
    })
}
