use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::calendar;
pub use crate::decimal::{Dec, Rounding};
pub use crate::rational::Rat;
use crate::{Fault, Result, ensure, string};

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
        unit: UnitRef,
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

/// Reference to a unit of measure in a standard unit vocabulary.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct UnitRef {
    system: UnitSystem,
    code: String,
}

/// Standard unit vocabulary, matching `norn-ir`'s `UnitSystem`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum UnitSystem {
    Ucum,
    Qudt,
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

macro_rules! expect_copy {
    ($($name:ident => $var:ident($ret:ty)),* $(,)?) => {
        $(pub fn $name(&self) -> Result<$ret> {
            match self { Self::$var(v) => Ok(*v), _ => Err(Fault::Code("type")) }
        })*
    };
}

impl Value {
    expect_copy!(boolean => Bool(bool), instant => Instant(i128), date => Date(i32), int => Int(i64));

    pub fn text(&self) -> Result<&str> {
        match self {
            Self::Text(s) => Ok(s),
            _ => Err(Fault::Code("type")),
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
    raw.as_i64()
        .or_else(|| raw.as_str()?.parse::<i64>().ok())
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

pub(crate) const MAX_LIST_ITEMS: usize = 10_000;
pub(crate) const MAX_LIST_CANONICAL_BYTES: u64 = 1 << 20;
pub(crate) const MAX_TEXT_BYTES: usize = 1 << 20;
const MAX_JSON_NESTING_DEPTH: usize = 256;

pub(crate) fn text_weight(max_bytes: usize) -> u64 {
    1_u64.saturating_add(u64::try_from(max_bytes.min(MAX_TEXT_BYTES) / 64).unwrap_or(u64::MAX))
}

fn digits10(n: u128) -> u64 {
    u64::from(n.checked_ilog10().unwrap_or(0)) + 1
}

fn signed_int_bytes(n: i128) -> u64 {
    u64::from(n < 0) + digits10(n.unsigned_abs())
}

fn canonical_decimal_bytes(dec: Dec) -> u64 {
    if dec.mantissa == 0 {
        return 1;
    }
    let sign = u64::from(dec.mantissa < 0);
    let (mut abs, mut scale) = (dec.mantissa.unsigned_abs(), dec.scale);
    while scale > 0 && abs.is_multiple_of(10) {
        abs /= 10;
        scale -= 1;
    }
    let digits = digits10(abs);
    let s = u64::from(scale);
    if scale == 0 {
        sign + digits
    } else if digits > s {
        sign + digits + 1
    } else {
        sign + 2 + s
    }
}

fn charge_canonical_string(text: &str, remaining: u64) -> Option<u64> {
    let mut left = remaining.checked_sub(2)?;
    for byte in text.bytes() {
        let width = match byte {
            b'"' | b'\\' | 0x08 | 0x0c | b'\n' | b'\r' | b'\t' => 2,
            0x00..=0x1f => 6,
            _ => 1,
        };
        left = left.checked_sub(width)?;
    }
    Some(left)
}

fn enter_container(len: usize, depth: usize, remaining: u64) -> Option<(usize, u64)> {
    let left = remaining.checked_sub(2)?;
    if len == 0 {
        return Some((depth, left));
    }
    let child_depth = depth
        .checked_add(1)
        .filter(|&d| d <= MAX_JSON_NESTING_DEPTH)?;
    Some((child_depth, left.checked_sub(u64::try_from(len - 1).ok()?)?))
}

fn charge_canonical_value(value: &Value, depth: usize, remaining: u64) -> Option<u64> {
    if depth > MAX_JSON_NESTING_DEPTH {
        return None;
    }
    match value {
        Value::Bool(flag) => remaining.checked_sub(if *flag { 4 } else { 5 }),
        Value::Int(n) => remaining.checked_sub(signed_int_bytes(i128::from(*n))),
        Value::Dec(dec) => remaining.checked_sub(canonical_decimal_bytes(*dec)),
        Value::Text(text) | Value::Enum(text) => charge_canonical_string(text, remaining),
        Value::Date(_) => remaining.checked_sub(12),
        Value::Instant(n) | Value::Duration(n) => remaining.checked_sub(signed_int_bytes(*n)),
        Value::Option(None) => remaining.checked_sub(4),
        Value::Option(Some(inner)) => charge_canonical_value(inner, depth, remaining),
        Value::List(items) => {
            let (child_depth, mut left) = enter_container(items.len(), depth, remaining)?;
            for item in items {
                left = charge_canonical_value(item, child_depth, left)?;
            }
            Some(left)
        }
        Value::Record(fields) => {
            let (child_depth, mut left) = enter_container(fields.len(), depth, remaining)?;
            for (name, field) in fields {
                left = charge_canonical_string(name, left)?.checked_sub(1)?;
                left = charge_canonical_value(field, child_depth, left)?;
            }
            Some(left)
        }
        Value::Json(raw) => charge_canonical_string(&raw.0.to_string(), remaining),
    }
}

pub(crate) fn list_canonical_budget(len: usize) -> Option<u64> {
    let seps = u64::try_from(len.saturating_sub(1)).ok()?;
    MAX_LIST_CANONICAL_BYTES.checked_sub(2)?.checked_sub(seps)
}

pub(crate) fn charge_list_item(remaining: Option<u64>, item: &Value) -> Option<u64> {
    charge_canonical_value(item, 1, remaining?)
}

fn collect_list<T>(
    ty: &Ty,
    len: usize,
    items: impl Iterator<Item = T>,
    mut convert: impl FnMut(T) -> Result<Value>,
) -> Result<Value> {
    ty.check_list_len(len)?;
    let mut remaining = list_canonical_budget(len);
    let mut out = Vec::new();
    for raw in items {
        let item = convert(raw)?;
        remaining = charge_list_item(remaining, &item);
        if remaining.is_some() {
            out.push(item);
        }
    }
    remaining.ok_or(Fault::Code("list-too-long"))?;
    Ok(Value::List(out))
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Compat {
    Join,
    Fit,
}

impl Ty {
    pub(crate) fn is_numeric(&self) -> bool {
        self.numeric_scale().is_some()
    }

    pub(crate) fn decimal_scale(&self) -> Option<u8> {
        match self {
            Self::Decimal(t) | Self::Quantity { amount: t, .. } => Some(t.scale),
            _ => None,
        }
    }

    pub(crate) fn numeric_scale(&self) -> Option<u8> {
        match self {
            Self::Int { .. } => Some(0),
            _ => self.decimal_scale(),
        }
    }

    pub(crate) fn unit(&self) -> Option<&UnitRef> {
        match self {
            Self::Quantity { unit, .. } => Some(unit),
            _ => None,
        }
    }

    fn peel_option(&self) -> &Self {
        let mut target = self;
        while let Self::Option { inner } = target {
            target = inner.as_ref();
        }
        target
    }

    pub(crate) fn accepts_decimal_with_unit(&self, unit: Option<&UnitRef>) -> bool {
        match (self.peel_option(), unit) {
            (Self::Decimal(_), None) => true,
            (Self::Quantity { unit: u, .. }, Some(expected)) => u == expected,
            _ => false,
        }
    }

    pub(crate) fn accepts_decimal_list(&self) -> bool {
        matches!(self.peel_option(), Self::List { elem, .. } if elem.accepts_decimal_with_unit(None))
    }

    fn compat(&self, other: &Self, mode: Compat) -> bool {
        match (self, other) {
            (Self::Bool, Self::Bool)
            | (Self::Int { .. }, Self::Int { .. })
            | (Self::Currency, Self::Currency)
            | (Self::Text { .. }, Self::Text { .. })
            | (Self::Enum { .. }, Self::Enum { .. })
            | (Self::Instant, Self::Instant)
            | (Self::Duration, Self::Duration)
            | (Self::Date, Self::Date)
            | (Self::JsonExt, Self::JsonExt) => true,
            (Self::Int { .. }, Self::Decimal(_)) => mode == Compat::Fit,
            (Self::Decimal(a), Self::Decimal(b)) => mode == Compat::Fit || a.scale == b.scale,
            (
                Self::Quantity {
                    amount: a,
                    unit: ua,
                },
                Self::Quantity {
                    amount: b,
                    unit: ub,
                },
            ) => ua == ub && (mode == Compat::Fit || a.scale == b.scale),
            (Self::Option { inner: a }, Self::Option { inner: b })
            | (Self::List { elem: a, .. }, Self::List { elem: b, .. }) => a.compat(b, mode),
            (src, Self::Option { inner }) if mode == Compat::Fit => src.compat(inner, mode),
            (Self::Record { members: a }, Self::Record { members: b }) => {
                a.keys().eq(b.keys()) && a.values().zip(b.values()).all(|(l, r)| l.compat(r, mode))
            }
            _ => false,
        }
    }

    pub(crate) fn joinable(&self, other: &Self) -> bool {
        self.compat(other, Compat::Join)
    }

    pub(crate) fn fits(&self, target: &Self) -> bool {
        self.compat(target, Compat::Fit)
    }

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
            Self::Instant => {
                let text = numeric_text(raw)?;
                Value::Instant(if text.contains('T') {
                    calendar::instant(&text)?
                } else {
                    text.parse().map_err(Fault::number("instant"))?
                })
            }
            Self::Duration => Value::Duration(calendar::duration(&numeric_text(raw)?)?),
            Self::Option { inner } => Value::Option(
                (!raw.is_null())
                    .then(|| inner.read(raw).map(Box::new))
                    .transpose()?,
            ),
            Self::List { elem, .. } => {
                let items = raw.as_array().ok_or(Fault::Code("type"))?;
                return collect_list(self, items.len(), items.iter(), |v| elem.read(v));
            }
            Self::Record { members } => {
                let fields = raw.as_object().ok_or(Fault::Code("type"))?;
                ensure(members.len() == fields.len(), "type")?;
                let out = members
                    .iter()
                    .map(|(k, t)| {
                        Ok((
                            k.clone(),
                            t.read(fields.get(k).ok_or(Fault::Code("type"))?)?,
                        ))
                    })
                    .collect::<Result<_>>()?;
                Value::Record(out)
            }
            Self::JsonExt => Value::Json(Opaque(raw.clone())),
        };
        self.conform(v)
    }

    pub fn conform(&self, value: Value) -> Result<Value> {
        match (self, value) {
            (Self::Decimal(t) | Self::Quantity { amount: t, .. }, v) => {
                let d = v.number()?.rescale(t.scale, t.rounding)?;
                ensure(d >= t.lo.parse()? && d <= t.hi.parse()?, "out-of-range")?;
                Ok(Value::Dec(d))
            }
            (Self::Int { lo, hi }, Value::Int(n)) if (*lo..=*hi).contains(&n) => Ok(Value::Int(n)),
            (Self::Enum { values }, Value::Enum(s) | Value::Text(s)) if values.contains(&s) => {
                Ok(Value::Enum(s))
            }
            (Self::Int { .. } | Self::Enum { .. }, _) => Err(Fault::Code("out-of-range")),
            (Self::Text { max_bytes }, Value::Text(s)) => {
                ensure(s.len() <= (*max_bytes).min(MAX_TEXT_BYTES), "text-too-long")?;
                Ok(Value::Text(s))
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
                let inner_v = if let Value::Option(Some(inner_v)) = v {
                    *inner_v
                } else {
                    v
                };
                Ok(Value::Option(Some(Box::new(inner.conform(inner_v)?))))
            }
            (Self::List { elem, .. }, Value::List(items)) => {
                collect_list(self, items.len(), items.into_iter(), |v| elem.conform(v))
            }
            (Self::Record { members }, Value::Record(fields))
                if members.keys().eq(fields.keys()) =>
            {
                let out = fields
                    .into_iter()
                    .map(|(k, v)| {
                        let v = members[&k].conform(v)?;
                        Ok((k, v))
                    })
                    .collect::<Result<_>>()?;
                Ok(Value::Record(out))
            }
            _ => Err(Fault::Code("type")),
        }
    }

    pub(crate) fn concat_lists(&self, left: &[Value], right: &[Value]) -> Result<Value> {
        let Self::List { elem, .. } = self else {
            return Err(Fault::Code("type"));
        };
        let len = left
            .len()
            .checked_add(right.len())
            .ok_or(Fault::Code("list-too-long"))?;
        collect_list(self, len, left.iter().chain(right.iter()), |v| {
            elem.conform(v.clone())
        })
    }
}
