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

/// Reference to a unit of measure in a standard unit vocabulary, matching
/// `norn-ir`'s `UnitRef` wire contract without linking production crates.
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

impl Value {
    pub fn boolean(&self) -> Result<bool> {
        if let Self::Bool(b) = self {
            Ok(*b)
        } else {
            Err(Fault::Code("type"))
        }
    }

    pub fn instant(&self) -> Result<i128> {
        if let Self::Instant(n) = self {
            Ok(*n)
        } else {
            Err(Fault::Code("type"))
        }
    }

    pub fn text(&self) -> Result<&str> {
        if let Self::Text(s) = self {
            Ok(s)
        } else {
            Err(Fault::Code("type"))
        }
    }

    pub fn date(&self) -> Result<i32> {
        if let Self::Date(d) = self {
            Ok(*d)
        } else {
            Err(Fault::Code("type"))
        }
    }

    pub fn int(&self) -> Result<i64> {
        if let Self::Int(n) = self {
            Ok(*n)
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
pub(crate) const MAX_LIST_CANONICAL_BYTES: u64 = 1 << 20;
pub(crate) const MAX_TEXT_BYTES: usize = 1 << 20;
const MAX_JSON_NESTING_DEPTH: usize = 256;

pub(crate) fn text_weight(max_bytes: usize) -> u64 {
    let effective = max_bytes.min(MAX_TEXT_BYTES);
    1_u64.saturating_add(u64::try_from(effective / 64).unwrap_or(u64::MAX))
}

fn decimal_digits(mut n: u128) -> u64 {
    let mut digits = 1;
    while n >= 10 {
        n /= 10;
        digits += 1;
    }
    digits
}

fn signed_int_bytes(n: i128) -> u64 {
    u64::from(n < 0) + decimal_digits(n.unsigned_abs())
}

fn canonical_decimal_bytes(dec: Dec) -> u64 {
    if dec.mantissa == 0 {
        return 1;
    }
    let sign = u64::from(dec.mantissa < 0);
    let mut abs = dec.mantissa.unsigned_abs();
    let mut scale = dec.scale;
    while scale > 0 && abs.is_multiple_of(10) {
        abs /= 10;
        scale -= 1;
    }
    let digits = decimal_digits(abs);
    if scale == 0 {
        sign + digits
    } else if digits > u64::from(scale) {
        sign + digits + 1
    } else {
        sign + 2 + u64::from(scale)
    }
}

// Mirror Norn1's RFC 8259 string escaping without linking norn-canonical or a
// Unicode normalization crate (tools/norn-ref keeps only serde, serde_json,
// sha2). Exact for ASCII and already-NFC UTF-8; non-NFC text whose UTF-8 byte
// length changes under NFC (for example NFD "e\u{0301}" or singleton
// expansions such as "\u{0958}") is not normalized here.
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

fn canonical_string_bytes(text: &str, limit: u64) -> Option<u64> {
    let rem = charge_canonical_string(text, limit)?;
    Some(limit - rem)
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
        Value::Instant(nanos) | Value::Duration(nanos) => {
            remaining.checked_sub(signed_int_bytes(*nanos))
        }
        Value::Option(None) => remaining.checked_sub(4),
        Value::Option(Some(inner)) => charge_canonical_value(inner, depth, remaining),
        Value::List(items) => {
            let mut left = remaining.checked_sub(2)?;
            if !items.is_empty() {
                let child_depth = depth.checked_add(1)?;
                if child_depth > MAX_JSON_NESTING_DEPTH {
                    return None;
                }
                let commas = u64::try_from(items.len().saturating_sub(1)).ok()?;
                left = left.checked_sub(commas)?;
                for item in items {
                    left = charge_canonical_value(item, child_depth, left)?;
                }
            }
            Some(left)
        }
        Value::Record(fields) => {
            // Without Unicode NFC tables, distinct non-ASCII record keys that
            // collide only after NFC normalization are not rejected here.
            let mut left = remaining.checked_sub(2)?;
            if !fields.is_empty() {
                let child_depth = depth.checked_add(1)?;
                if child_depth > MAX_JSON_NESTING_DEPTH {
                    return None;
                }
                let commas = u64::try_from(fields.len().saturating_sub(1)).ok()?;
                left = left.checked_sub(commas)?;
                for (name, field) in fields {
                    left = charge_canonical_string(name, left)?;
                    left = left.checked_sub(1)?;
                    left = charge_canonical_value(field, child_depth, left)?;
                }
            }
            Some(left)
        }
        Value::Json(raw) => charge_canonical_string(&raw.0.to_string(), remaining),
    }
}

pub(crate) fn list_canonical_budget(len: usize) -> Option<u64> {
    let separators = u64::try_from(len.saturating_sub(1)).ok()?;
    MAX_LIST_CANONICAL_BYTES
        .checked_sub(2)?
        .checked_sub(separators)
}

pub(crate) fn charge_list_item(remaining: Option<u64>, item: &Value) -> Option<u64> {
    charge_canonical_value(item, 1, remaining?)
}

fn collect_list<T>(
    ty: &Ty,
    items: impl ExactSizeIterator<Item = T>,
    mut convert: impl FnMut(T) -> Result<Value>,
) -> Result<Value> {
    let len = items.len();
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

impl Ty {
    pub(crate) fn is_numeric(&self) -> bool {
        matches!(
            self,
            Self::Int { .. } | Self::Decimal(_) | Self::Quantity { .. }
        )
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
            Self::Decimal(t) | Self::Quantity { amount: t, .. } => Some(t.scale),
            _ => None,
        }
    }

    pub(crate) fn unit(&self) -> Option<&UnitRef> {
        match self {
            Self::Quantity { unit, .. } => Some(unit),
            Self::Bool
            | Self::Int { .. }
            | Self::Decimal(_)
            | Self::Currency
            | Self::Text { .. }
            | Self::Enum { .. }
            | Self::Instant
            | Self::Duration
            | Self::Date
            | Self::Option { .. }
            | Self::List { .. }
            | Self::Record { .. }
            | Self::JsonExt => None,
        }
    }

    /// Whether `self` can receive a decimal value with `unit`, matching
    /// `norn-core`'s `abs::fit` for `Abs::Dec`: `Decimal`, matching `Quantity`,
    /// or any `Option` wrapper around one; never `Int` or other non-decimals.
    pub(crate) fn accepts_decimal_with_unit(&self, unit: Option<&UnitRef>) -> bool {
        let mut target = self;
        while let Self::Option { inner } = target {
            target = inner.as_ref();
        }
        match (target, unit) {
            (Self::Decimal(_), None) => true,
            (
                Self::Quantity {
                    unit: target_unit, ..
                },
                Some(expected),
            ) => target_unit == expected,
            _ => false,
        }
    }

    /// Whether `self` can receive a list of unitless decimals, matching
    /// `norn-core`'s `abs::fit` for `Abs::List { elem: Abs::Dec { unit: None, .. }, .. }`.
    pub(crate) fn accepts_decimal_list(&self) -> bool {
        let mut target = self;
        while let Self::Option { inner } = target {
            target = inner.as_ref();
        }
        matches!(target, Self::List { elem, .. } if elem.accepts_decimal_with_unit(None))
    }

    /// Whether two types share a joinable shape in `norn-core`'s `Abs::join`,
    /// independent of whether any runtime elements exist.
    pub(crate) fn joinable(&self, other: &Self) -> bool {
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
            (Self::Decimal(left), Self::Decimal(right)) => left.scale == right.scale,
            (
                Self::Quantity {
                    amount: left,
                    unit: left_unit,
                },
                Self::Quantity {
                    amount: right,
                    unit: right_unit,
                },
            ) => left.scale == right.scale && left_unit == right_unit,
            (Self::Option { inner: left }, Self::Option { inner: right }) => left.joinable(right),
            (Self::List { elem: left, .. }, Self::List { elem: right, .. }) => left.joinable(right),
            (Self::Record { members: left }, Self::Record { members: right }) => {
                left.keys().eq(right.keys())
                    && left
                        .values()
                        .zip(right.values())
                        .all(|(lhs, rhs)| lhs.joinable(rhs))
            }
            _ => false,
        }
    }

    /// Whether a value of type `self` statically conforms to `target`,
    /// matching `norn-core`'s `abs::fit` shape and unit rules.
    pub(crate) fn fits(&self, target: &Self) -> bool {
        match (self, target) {
            (Self::Int { .. } | Self::Decimal(_), Self::Decimal(_))
            | (Self::Bool, Self::Bool)
            | (Self::Int { .. }, Self::Int { .. })
            | (Self::Currency, Self::Currency)
            | (Self::Text { .. }, Self::Text { .. })
            | (Self::Enum { .. }, Self::Enum { .. })
            | (Self::Instant, Self::Instant)
            | (Self::Duration, Self::Duration)
            | (Self::Date, Self::Date)
            | (Self::JsonExt, Self::JsonExt) => true,
            (
                Self::Quantity { unit, .. },
                Self::Quantity {
                    unit: target_unit, ..
                },
            ) => unit == target_unit,
            (
                Self::Option { inner },
                Self::Option {
                    inner: target_inner,
                },
            ) => inner.fits(target_inner),
            (
                src,
                Self::Option {
                    inner: target_inner,
                },
            ) => src.fits(target_inner),
            (
                Self::List { elem, .. },
                Self::List {
                    elem: target_elem, ..
                },
            ) => elem.fits(target_elem),
            (
                Self::Record { members },
                Self::Record {
                    members: target_members,
                },
            ) => {
                members.keys().eq(target_members.keys())
                    && members
                        .values()
                        .zip(target_members.values())
                        .all(|(src, dst)| src.fits(dst))
            }
            _ => false,
        }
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
                return collect_list(self, items.iter(), |v| elem.read(v));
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
                collect_list(self, items.into_iter(), |v| elem.conform(v))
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

    fn measure_conformed(&self, value: &Value) -> Result<Option<(u64, usize)>> {
        match (self, value) {
            (Self::Decimal(t) | Self::Quantity { amount: t, .. }, v) => {
                let d = v.number()?.rescale(t.scale, t.rounding)?;
                if d < t.lo.parse()? || d > t.hi.parse()? {
                    return Err(Fault::Code("out-of-range"));
                }
                Ok(Some((canonical_decimal_bytes(d), 0)))
            }
            (Self::Int { lo, hi }, Value::Int(n)) if (*lo..=*hi).contains(n) => {
                Ok(Some((signed_int_bytes(i128::from(*n)), 0)))
            }
            (Self::Enum { values }, Value::Enum(s) | Value::Text(s)) if values.contains(s) => {
                Ok(canonical_string_bytes(s, MAX_LIST_CANONICAL_BYTES).map(|bytes| (bytes, 0)))
            }
            (Self::Int { .. } | Self::Enum { .. }, _) => Err(Fault::Code("out-of-range")),
            (Self::Text { max_bytes }, Value::Text(s)) => {
                if s.len() > (*max_bytes).min(MAX_TEXT_BYTES) {
                    Err(Fault::Code("text-too-long"))
                } else {
                    Ok(canonical_string_bytes(s, MAX_LIST_CANONICAL_BYTES).map(|bytes| (bytes, 0)))
                }
            }
            (Self::Currency, Value::Text(s))
                if s.len() == 3 && s.bytes().all(|c| c.is_ascii_uppercase()) =>
            {
                Ok(Some((5, 0)))
            }
            (Self::Option { .. }, Value::Option(None)) => Ok(Some((4, 0))),
            (Self::Date, Value::Date(_)) => Ok(Some((12, 0))),
            (Self::Instant, Value::Instant(nanos)) | (Self::Duration, Value::Duration(nanos)) => {
                Ok(Some((signed_int_bytes(*nanos), 0)))
            }
            (Self::Bool, Value::Bool(flag)) => Ok(Some((if *flag { 4 } else { 5 }, 0))),
            (Self::JsonExt, Value::Json(raw)) => Ok(canonical_string_bytes(
                &raw.0.to_string(),
                MAX_LIST_CANONICAL_BYTES,
            )
            .map(|bytes| (bytes, 0))),
            (Self::Option { inner }, v) => {
                let inner_v = if let Value::Option(Some(inner_v)) = v {
                    inner_v.as_ref()
                } else {
                    v
                };
                inner.measure_conformed(inner_v)
            }
            (Self::List { elem, .. }, Value::List(items)) => {
                self.check_list_len(items.len())?;
                let mut remaining = list_canonical_budget(items.len());
                let mut height = 0_usize;
                for item in items {
                    match elem.measure_conformed(item)? {
                        Some((bytes, item_height)) => {
                            let child_height = item_height.saturating_add(1);
                            if child_height > MAX_JSON_NESTING_DEPTH {
                                remaining = None;
                            } else {
                                height = height.max(child_height);
                                remaining = remaining.and_then(|left| left.checked_sub(bytes));
                            }
                        }
                        None => remaining = None,
                    }
                }
                let left = remaining.ok_or(Fault::Code("list-too-long"))?;
                Ok(Some((MAX_LIST_CANONICAL_BYTES - left, height)))
            }
            (Self::Record { members }, Value::Record(fields))
                if members.keys().eq(fields.keys()) =>
            {
                let mut remaining = MAX_LIST_CANONICAL_BYTES.checked_sub(2);
                let mut height = 0_usize;
                if !fields.is_empty() {
                    let commas = u64::try_from(fields.len().saturating_sub(1)).ok();
                    remaining = remaining.and_then(|left| left.checked_sub(commas?));
                    for (name, field) in fields {
                        remaining = remaining
                            .and_then(|left| charge_canonical_string(name, left)?.checked_sub(1));
                        match members[name].measure_conformed(field)? {
                            Some((bytes, field_height)) => {
                                let child_height = field_height.saturating_add(1);
                                if child_height > MAX_JSON_NESTING_DEPTH {
                                    remaining = None;
                                } else {
                                    height = height.max(child_height);
                                    remaining = remaining.and_then(|left| left.checked_sub(bytes));
                                }
                            }
                            None => remaining = None,
                        }
                    }
                }
                Ok(remaining.map(|left| (MAX_LIST_CANONICAL_BYTES - left, height)))
            }
            _ => Err(Fault::Code("type")),
        }
    }

    /// Concatenate `left` and `right` under `self`, checking combined item count,
    /// element conformance, and the 1 MiB canonical byte bound before allocating
    /// or copying the output list.
    pub(crate) fn concat_lists(&self, left: &[Value], right: &[Value]) -> Result<Value> {
        let Self::List { elem, .. } = self else {
            return Err(Fault::Code("type"));
        };
        let total_len = left
            .len()
            .checked_add(right.len())
            .ok_or(Fault::Code("list-too-long"))?;
        self.check_list_len(total_len)?;
        let mut remaining = list_canonical_budget(total_len);
        for raw in left.iter().chain(right.iter()) {
            match elem.measure_conformed(raw)? {
                Some((bytes, height)) if height < MAX_JSON_NESTING_DEPTH => {
                    remaining = remaining.and_then(|left_bytes| left_bytes.checked_sub(bytes));
                }
                _ => remaining = None,
            }
        }
        remaining.ok_or(Fault::Code("list-too-long"))?;
        let mut out = Vec::with_capacity(total_len);
        for raw in left.iter().chain(right.iter()) {
            out.push(elem.conform(raw.clone())?);
        }
        Ok(Value::List(out))
    }
}
