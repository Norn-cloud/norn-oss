use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::calendar;
pub use crate::decimal::{Dec, Rounding};
pub use crate::rational::Rat;
use crate::{Fault, Result, string};

#[derive(Debug, Clone, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Ty {
    Bool,
    Int {
        #[serde(deserialize_with = "crate::value::core_integer")]
        lo: i64,
        #[serde(deserialize_with = "crate::value::core_integer")]
        hi: i64,
    },
    Decimal(DecimalType),
    Quantity {
        amount: DecimalType,
        #[serde(rename = "unit")]
        _unit: Json,
    },
    Currency,
    Text {
        max_bytes: usize,
    },
    Enum {
        values: Vec<String>,
    },
    Instant,
    Duration,
    Date,
    Option {
        inner: Box<Self>,
    },
    List {
        elem: Box<Self>,
        max_len: usize,
    },
    Record {
        members: BTreeMap<String, Self>,
    },
    JsonExt,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct DecimalType {
    scale: u8,
    lo: String,
    hi: String,
    #[serde(default)]
    rounding: Rounding,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Opaque(Json);

impl Ord for Opaque {
    fn cmp(&self, rhs: &Self) -> std::cmp::Ordering {
        self.0.to_string().cmp(&rhs.0.to_string())
    }
}

impl PartialOrd for Opaque {
    fn partial_cmp(&self, rhs: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(rhs))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Value {
    Bool(bool),
    Int(i64),
    Dec(Dec),
    Text(String),
    Enum(String),
    Date(i32),
    Instant(i128),
    Duration(i128),
    Option(Option<Box<Self>>),
    List(Vec<Self>),
    Record(BTreeMap<String, Self>),
    Json(Opaque),
}

impl Value {
    pub fn boolean(&self) -> Result<bool> {
        if let Self::Bool(b) = self {
            Ok(*b)
        } else {
            Err(Fault::Code("type"))
        }
    }

    pub fn number(&self) -> Result<Dec> {
        match self {
            Self::Int(n) => Ok(Dec::from(*n)),
            Self::Dec(d) => Ok(*d),
            _ => Err(Fault::Code("type")),
        }
    }

    pub fn wire(&self) -> Json {
        match self {
            Self::Int(n) => integer_wire(*n),
            Self::Bool(b) => json!(b),
            Self::Text(s) | Self::Enum(s) => json!(s),
            Self::Date(d) => json!(calendar::format_date(*d)),
            Self::Dec(d) => json!(d.to_string()),
            Self::Instant(n) | Self::Duration(n) => json!(n.to_string()),
            Self::Option(None) => Json::Null,
            Self::Option(Some(v)) => v.wire(),
            Self::List(items) => items.iter().map(Self::wire).collect(),
            Self::Record(fields) => fields.iter().map(|(k, v)| (k.clone(), v.wire())).collect(),
            Self::Json(v) => v.0.clone(),
        }
    }
}

fn integer_wire(n: i64) -> Json {
    if n.unsigned_abs() < (1_u64 << 53) {
        json!(n)
    } else {
        json!(n.to_string())
    }
}

pub(crate) fn core_integer<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> std::result::Result<i64, D::Error> {
    let raw = Json::deserialize(de)?;
    let parsed = raw.as_i64().or_else(|| raw.as_str()?.parse::<i64>().ok());
    parsed
        .filter(|n| integer_wire(*n) == raw)
        .ok_or_else(|| serde::de::Error::custom("noncanonical Core integer"))
}

fn numeric_text(raw: &Json) -> Result<String> {
    if raw.is_number() {
        Ok(raw.to_string())
    } else {
        Ok(string(raw)?.to_owned())
    }
}

// Mirror the hard ceilings in norn-ir's limit profile without linking the engine.
const MAX_LIST_ITEMS: usize = 10_000;
const MAX_TEXT_BYTES: usize = 1 << 20;

impl Ty {
    pub fn check_list_len(&self, len: usize) -> Result<()> {
        match self {
            Self::List { max_len, .. } if len <= (*max_len).min(MAX_LIST_ITEMS) => Ok(()),
            Self::List { .. } => Err(Fault::Code("list-too-long")),
            _ => Err(Fault::Code("type")),
        }
    }

    pub fn read(&self, raw: &Json) -> Result<Value> {
        let v = match self {
            Self::Bool => Value::Bool(raw.as_bool().ok_or(Fault::Code("type"))?),
            Self::Int { .. } => Value::Int(
                numeric_text(raw)?
                    .parse()
                    .map_err(Fault::number("out-of-range"))?,
            ),
            Self::Decimal(_) | Self::Quantity { .. } => Value::Dec(numeric_text(raw)?.parse()?),
            Self::Enum { .. } => Value::Enum(string(raw)?.to_owned()),
            Self::Text { .. } | Self::Currency => Value::Text(string(raw)?.to_owned()),
            Self::Date => Value::Date(calendar::date(string(raw)?)?),
            Self::Instant | Self::Duration => {
                let text = numeric_text(raw)?;
                if matches!(self, Self::Instant) {
                    Value::Instant(if text.contains('T') {
                        calendar::instant(&text)?
                    } else {
                        text.parse().map_err(Fault::number("instant"))?
                    })
                } else {
                    Value::Duration(calendar::duration(&text)?)
                }
            }
            Self::Option { inner } => Value::Option(if raw.is_null() {
                None
            } else {
                Some(Box::new(inner.read(raw)?))
            }),
            Self::List { elem, .. } => {
                let items = raw.as_array().ok_or(Fault::Code("type"))?;
                self.check_list_len(items.len())?;
                Value::List(items.iter().map(|v| elem.read(v)).collect::<Result<_>>()?)
            }
            Self::Record { members } => {
                let fields = raw.as_object().ok_or(Fault::Code("type"))?;
                if members.len() != fields.len() {
                    return Err(Fault::Code("type"));
                }
                Value::Record(
                    members
                        .iter()
                        .map(|(k, t)| {
                            Ok((
                                k.clone(),
                                t.read(fields.get(k).ok_or(Fault::Code("type"))?)?,
                            ))
                        })
                        .collect::<Result<_>>()?,
                )
            }
            Self::JsonExt => Value::Json(Opaque(raw.clone())),
        };
        self.conform(v)
    }

    pub fn conform(&self, value: Value) -> Result<Value> {
        match (self, value) {
            (Self::Decimal(t) | Self::Quantity { amount: t, .. }, v) => {
                let d = v.number()?.rescale(t.scale, t.rounding)?;
                if d < t.lo.parse()? || d > t.hi.parse()? {
                    return Err(Fault::Code("out-of-range"));
                }
                Ok(Value::Dec(d))
            }
            (Self::Int { lo, hi }, Value::Int(n)) if (*lo..=*hi).contains(&n) => Ok(Value::Int(n)),
            (Self::Enum { values }, Value::Enum(s) | Value::Text(s)) if values.contains(&s) => {
                Ok(Value::Enum(s))
            }
            (Self::Int { .. } | Self::Enum { .. }, _) => Err(Fault::Code("out-of-range")),
            (Self::Text { max_bytes }, Value::Text(s)) => {
                if s.len() > (*max_bytes).min(MAX_TEXT_BYTES) {
                    Err(Fault::Code("text-too-long"))
                } else {
                    Ok(Value::Text(s))
                }
            }
            (Self::Currency, Value::Text(s))
                if s.len() == 3 && s.bytes().all(|c| c.is_ascii_uppercase()) =>
            {
                Ok(Value::Text(s))
            }
            (Self::Option { .. }, v @ Value::Option(None))
            | (Self::Date, v @ Value::Date(_))
            | (Self::Instant, v @ Value::Instant(_))
            | (Self::Duration, v @ Value::Duration(_))
            | (Self::Bool, v @ Value::Bool(_))
            | (Self::JsonExt, v @ Value::Json(_)) => Ok(v),
            (Self::Option { inner }, v) => {
                let v = if let Value::Option(Some(v)) = v {
                    *v
                } else {
                    v
                };
                Ok(Value::Option(Some(Box::new(inner.conform(v)?))))
            }
            (Self::List { elem, .. }, Value::List(items)) => {
                self.check_list_len(items.len())?;
                Ok(Value::List(
                    items
                        .into_iter()
                        .map(|v| elem.conform(v))
                        .collect::<Result<_>>()?,
                ))
            }
            (Self::Record { members }, Value::Record(fields))
                if members.keys().eq(fields.keys()) =>
            {
                Ok(Value::Record(
                    fields
                        .into_iter()
                        .map(|(k, v)| {
                            let v = members[&k].conform(v)?;
                            Ok((k, v))
                        })
                        .collect::<Result<_>>()?,
                ))
            }
            _ => Err(Fault::Code("type")),
        }
    }
}
