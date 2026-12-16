#![doc = " The abstract domain: every value a [`CoreType`] admits, narrowed to the"]
#![doc = " intervals, lengths and enum members the analyzer can prove. Conformance to a"]
#![doc = " declared type is defined twice over one table, on abstractions ([`fit`]) and"]
#![doc = " on values ([`conform`]), so the analyzer predicts every trap the evaluator"]
#![doc = " raises."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::TrapKind;
use norn_ir::v2::ty::{CoreType, DecimalTy};
use norn_ir::{Rounding, UnitRef};

use crate::compiled::CompiledType;
use crate::num::{self, MAX_MANTISSA, MAX_SCALE, Num};
use crate::value::{DATE_MAX, DATE_MIN, Date, Dec, Value};

#[doc = " An over-approximation of the values one program point can hold."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Abs {
    Bool,
    Int {
        lo: i64,
        hi: i64,
    },
    #[doc = " Mantissas in `lo..=hi` at `scale`, of `unit` when it is a quantity."]
    Dec {
        scale: u8,
        lo: i128,
        hi: i128,
        unit: Option<UnitRef>,
    },
    Currency,
    Text {
        max_bytes: u32,
    },
    Enum(BTreeSet<String>),
    Instant,
    Date {
        lo: Date,
        hi: Date,
    },
    Duration,
    Opt {
        may_none: bool,
        inner: Box<Abs>,
    },
    List {
        max_len: u32,
        elem: Box<Abs>,
    },
    Record(BTreeMap<String, Abs>),
    Json,
}

#[doc = " A runtime conformance failure: a trap, or a value of the wrong shape."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fault {
    Trap(TrapKind),
    Shape,
}

impl From<TrapKind> for Fault {
    fn from(kind: TrapKind) -> Self {
        Self::Trap(kind)
    }
}

pub(crate) fn is_currency(text: &str) -> bool {
    text.len() == 3 && text.bytes().all(|b| b.is_ascii_uppercase())
}

pub(crate) fn dec_bounds(ty: &DecimalTy) -> Result<(i128, i128), String> {
    if ty.scale > MAX_SCALE {
        return Err(format!("decimal scale {} exceeds {MAX_SCALE}", ty.scale));
    }
    let lo = num::parse_at(ty.lo.as_str(), ty.scale);
    let hi = num::parse_at(ty.hi.as_str(), ty.scale);
    match lo.zip(hi) {
        Some((lo, hi)) if lo <= hi => Ok((lo, hi)),
        Some(_) | None => Err(format!(
            "decimal bounds [{}, {}] are not an interval at scale {}",
            ty.lo.as_str(),
            ty.hi.as_str(),
            ty.scale
        )),
    }
}

pub(crate) fn dec_target(ty: &CoreType) -> Option<(&DecimalTy, Option<&UnitRef>)> {
    match ty {
        CoreType::Decimal(dec) => Some((dec, None)),
        CoreType::Quantity(quantity) => Some((&quantity.amount, Some(&quantity.unit))),
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

impl Abs {
    #[doc = " Every value `ty` admits."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " A message when `ty` is ill-formed: an empty range or enum, or a"]
    #[doc = " decimal bound that is malformed or finer than its scale."]
    pub fn of(ty: &CoreType) -> Result<Self, String> {
        Ok(match ty {
            CoreType::Bool => Self::Bool,
            CoreType::Int(range) if range.lo <= range.hi => Self::Int {
                lo: range.lo,
                hi: range.hi,
            },
            CoreType::Int(range) => return Err(format!("empty int range {range:?}")),
            CoreType::Decimal(_) | CoreType::Quantity(_) => {
                let (dec, unit) = dec_target(ty).ok_or("decimal")?;
                let (lo, hi) = dec_bounds(dec)?;
                Self::Dec {
                    scale: dec.scale,
                    lo,
                    hi,
                    unit: unit.cloned(),
                }
            }
            CoreType::Currency => Self::Currency,
            CoreType::Text { max_bytes } => {
                let limits = norn_ir::ValueLimits::DEFAULT;
                let effective = u32::try_from(limits.effective_string_byte_bound(Some(*max_bytes)))
                    .unwrap_or(u32::MAX);
                Self::Text {
                    max_bytes: effective,
                }
            }
            CoreType::Enum { values } if values.is_empty() => return Err("empty enum".into()),
            CoreType::Enum { values } => Self::Enum(values.clone()),
            CoreType::Instant => Self::Instant,
            CoreType::Date => Self::Date {
                lo: DATE_MIN,
                hi: DATE_MAX,
            },
            CoreType::Duration => Self::Duration,
            CoreType::Option { inner } => Self::Opt {
                may_none: true,
                inner: Box::new(Self::of(inner)?),
            },
            CoreType::List { elem, max_len } => {
                let limits = norn_ir::ValueLimits::DEFAULT;
                Self::List {
                    max_len: limits.effective_collection_max_items(Some(*max_len)),
                    elem: Box::new(Self::of(elem)?),
                }
            }
            CoreType::Record { members } => Self::Record(
                members
                    .iter()
                    .map(|(name, ty)| Ok((name.clone(), Self::of(ty)?)))
                    .collect::<Result<_, String>>()?,
            ),
            CoreType::JsonExt => Self::Json,
        })
    }

    #[doc = " Whether `value` is one of the values this abstraction admits."]
    #[must_use]
    pub fn contains(&self, value: &Value) -> bool {
        let limits = norn_ir::ValueLimits::DEFAULT;
        match (self, value) {
            (Self::Bool, Value::Bool(_))
            | (Self::Instant, Value::Instant(_))
            | (Self::Duration, Value::Duration(_))
            | (Self::Json, Value::Record(_)) => true,
            (Self::Json, Value::Json(raw)) => norn_ir::RuntimeValue::from_json_text(raw)
                .is_ok_and(|parsed| limits.check_runtime_value(&parsed).is_ok()),
            (Self::Int { lo, hi }, Value::Int(n)) => (lo..=hi).contains(&n),
            (Self::Dec { scale, lo, hi, .. }, Value::Dec(dec)) => {
                dec.scale() == *scale && (lo..=hi).contains(&&dec.mantissa())
            }
            (Self::Currency, Value::Text(text)) => is_currency(text),
            (Self::Text { max_bytes }, Value::Text(text)) => {
                let max_chars = u64::from(limits.hard_string_max_chars);
                u32::try_from(text.len()).is_ok_and(|len| len <= *max_bytes)
                    && (u64::try_from(text.len()).is_ok_and(|len| len <= max_chars)
                        || u64::try_from(text.chars().count())
                            .is_ok_and(|chars| chars <= max_chars))
            }
            (Self::Enum(values), Value::Text(text)) => values.contains(text),
            (Self::Date { lo, hi }, Value::Date(date)) => (lo..=hi).contains(&date),
            (Self::Opt { may_none, .. }, Value::None) => *may_none,
            (Self::Opt { inner, .. }, Value::Some(value)) => inner.contains(value),
            (Self::List { max_len, elem }, Value::List(items)) => {
                u32::try_from(items.len()).is_ok_and(|len| len <= *max_len)
                    && items.iter().all(|item| elem.contains(item))
                    && core_list_bytes_within(items, limits.hard_collection_max_canonical_bytes)
            }
            (Self::Record(members), Value::Record(fields)) => {
                members.keys().eq(fields.keys())
                    && members
                        .values()
                        .zip(fields.values())
                        .all(|(member, field)| member.contains(field))
            }
            _ => false,
        }
    }

    #[must_use]
    pub fn narrowing(&self, ty: &CoreType) -> BTreeSet<TrapKind> {
        let mut traps = BTreeSet::new();
        if fit(self, ty, &mut traps).is_err() {
            traps.insert(TrapKind::OutOfRange);
        }
        traps
    }

    #[doc = " The fuel one structural walk of a value of this shape costs."]
    #[must_use]
    pub fn weight(&self) -> u64 {
        let (nodes, text) = self.walk_cost();
        nodes.saturating_add(text)
    }

    #[doc = " Keep structural work separate from the extra unit per 64 text bytes."]
    #[doc = " A list shares one canonical byte limit across all of its descendants."]
    #[doc = " NFC can shrink the original text. Each normalized UTF-8 byte accounts"]
    #[doc = " for at most two decomposed scalars (ASCII is stable, other scalars"]
    #[doc = " occupy at least two bytes and decompose to at most four). Each original"]
    #[doc = " scalar contributes at least one of those and occupies at most four bytes."]
    fn walk_cost(&self) -> (u64, u64) {
        match self {
            Self::Text { max_bytes } => (1, u64::from(*max_bytes).checked_div(64).unwrap_or(0)),
            Self::Opt { inner, .. } => {
                let (nodes, text) = inner.walk_cost();
                (nodes.saturating_add(1), text)
            }
            Self::List { max_len, elem } => {
                let (nodes, text) = elem.walk_cost();
                let len = u64::from(*max_len);
                let text_cap = norn_ir::ValueLimits::DEFAULT
                    .hard_collection_max_canonical_bytes
                    .saturating_mul(8)
                    .checked_div(64)
                    .unwrap_or(u64::MAX);
                (
                    len.saturating_mul(nodes).saturating_add(1),
                    len.saturating_mul(text).min(text_cap),
                )
            }
            Self::Record(members) => {
                members
                    .values()
                    .fold((1_u64, 0_u64), |(nodes, text), member| {
                        let (n, t) = member.walk_cost();
                        (nodes.saturating_add(n), text.saturating_add(t))
                    })
            }
            Self::Bool
            | Self::Int { .. }
            | Self::Dec { .. }
            | Self::Currency
            | Self::Enum(_)
            | Self::Instant
            | Self::Date { .. }
            | Self::Duration
            | Self::Json => (1, 0),
        }
    }

    #[doc = " The numeric interval as mantissas at a scale, if numeric."]
    pub(crate) fn interval(&self) -> Option<(Num, Num)> {
        match self {
            Self::Int { lo, hi } => Some((
                Num {
                    m: i128::from(*lo),
                    s: 0,
                },
                Num {
                    m: i128::from(*hi),
                    s: 0,
                },
            )),
            Self::Dec { scale, lo, hi, .. } => {
                Some((Num { m: *lo, s: *scale }, Num { m: *hi, s: *scale }))
            }
            Self::Bool
            | Self::Currency
            | Self::Text { .. }
            | Self::Enum(_)
            | Self::Instant
            | Self::Date { .. }
            | Self::Duration
            | Self::Opt { .. }
            | Self::List { .. }
            | Self::Record(_)
            | Self::Json => None,
        }
    }

    pub(crate) fn unit(&self) -> Option<&UnitRef> {
        match self {
            Self::Dec { unit, .. } => unit.as_ref(),
            Self::Bool
            | Self::Int { .. }
            | Self::Currency
            | Self::Text { .. }
            | Self::Enum(_)
            | Self::Instant
            | Self::Date { .. }
            | Self::Duration
            | Self::Opt { .. }
            | Self::List { .. }
            | Self::Record(_)
            | Self::Json => None,
        }
    }

    #[doc = " The least abstraction over both, when they share a shape."]
    pub(crate) fn join(&self, other: &Self) -> Option<Self> {
        Some(match (self, other) {
            (Self::Int { lo, hi }, Self::Int { lo: lo2, hi: hi2 }) => Self::Int {
                lo: *lo.min(lo2),
                hi: *hi.max(hi2),
            },
            (
                Self::Dec {
                    scale,
                    lo,
                    hi,
                    unit,
                },
                Self::Dec {
                    scale: scale2,
                    lo: lo2,
                    hi: hi2,
                    unit: unit2,
                },
            ) if scale == scale2 && unit == unit2 => Self::Dec {
                scale: *scale,
                lo: *lo.min(lo2),
                hi: *hi.max(hi2),
                unit: unit.clone(),
            },
            (Self::Text { max_bytes }, Self::Text { max_bytes: other }) => Self::Text {
                max_bytes: *max_bytes.max(other),
            },
            (Self::Enum(values), Self::Enum(other)) => {
                Self::Enum(values.union(other).cloned().collect())
            }
            (Self::Date { lo, hi }, Self::Date { lo: lo2, hi: hi2 }) => Self::Date {
                lo: *lo.min(lo2),
                hi: *hi.max(hi2),
            },
            (
                Self::Opt { may_none, inner },
                Self::Opt {
                    may_none: none2,
                    inner: inner2,
                },
            ) => Self::Opt {
                may_none: *may_none || *none2,
                inner: Box::new(inner.join(inner2)?),
            },
            (
                Self::List { max_len, elem },
                Self::List {
                    max_len: len2,
                    elem: elem2,
                },
            ) => Self::List {
                max_len: *max_len.max(len2),
                elem: Box::new(elem.join(elem2)?),
            },
            (Self::Record(members), Self::Record(other)) if members.keys().eq(other.keys()) => {
                Self::Record(
                    members
                        .iter()
                        .zip(other.values())
                        .map(|((name, a), b)| Some((name.clone(), a.join(b)?)))
                        .collect::<Option<_>>()?,
                )
            }
            (a, b) if a == b => a.clone(),
            _ => return None,
        })
    }
}

#[doc = " The interval `[lo, hi]` of a numeric fit, recording an overflow and"]
#[doc = " clamping when it leaves `[min, max]`."]
fn clamp(
    (lo, hi): (i128, i128),
    (min, max): (i128, i128),
    traps: &mut BTreeSet<TrapKind>,
) -> (i128, i128) {
    if lo < min || hi > max {
        traps.insert(TrapKind::Overflow);
    }
    (lo.clamp(min, max), hi.clamp(min, max))
}

pub(crate) fn clamp_int(lo: i128, hi: i128, traps: &mut BTreeSet<TrapKind>) -> Abs {
    let (lo, hi) = clamp(
        (lo, hi),
        (i128::from(i64::MIN), i128::from(i64::MAX)),
        traps,
    );
    let lo = i64::try_from(lo).unwrap_or(i64::MIN);
    let hi = i64::try_from(hi).unwrap_or(i64::MAX);
    Abs::Int { lo, hi }
}

pub(crate) fn clamp_dec(
    (lo, hi): (i128, i128),
    scale: u8,
    unit: Option<UnitRef>,
    traps: &mut BTreeSet<TrapKind>,
) -> Abs {
    let (lo, hi) = clamp(
        (lo, hi),
        (0_i128.saturating_sub(MAX_MANTISSA), MAX_MANTISSA),
        traps,
    );
    Abs::Dec {
        scale,
        lo,
        hi,
        unit,
    }
}

#[doc = " Narrow `[lo, hi]` to the declared `[min, max]`, recording `kind` when some"]
#[doc = " value falls outside it."]
fn within<T: Ord + Copy>(
    (lo, hi): (T, T),
    (min, max): (T, T),
    kind: TrapKind,
    traps: &mut BTreeSet<TrapKind>,
) -> (T, T) {
    if lo < min || hi > max {
        traps.insert(kind);
    }
    if lo.max(min) <= hi.min(max) {
        (lo.max(min), hi.min(max))
    } else {
        (min, max)
    }
}

fn fit_dec(
    inferred: &Abs,
    target: &DecimalTy,
    unit: Option<&UnitRef>,
    traps: &mut BTreeSet<TrapKind>,
) -> Result<Abs, String> {
    let (lo, hi) = inferred.interval().ok_or("expected a number")?;
    if inferred.unit() != unit {
        return Err(format!("unit {:?} does not fit {unit:?}", inferred.unit()));
    }
    let scale = target.scale;
    let mut local = BTreeSet::new();
    let (lo_m, hi_m) = match lo.s.checked_sub(scale) {
        None | Some(0) => (
            num::upscale(lo.m, lo.s, scale).unwrap_or_else(|_| {
                local.insert(TrapKind::Overflow);
                0_i128.saturating_sub(MAX_MANTISSA)
            }),
            num::upscale(hi.m, hi.s, scale).unwrap_or_else(|_| {
                local.insert(TrapKind::Overflow);
                MAX_MANTISSA
            }),
        ),
        Some(drop) => {
            let unit_m = num::pow10(drop).ok_or("scale")?;
            let floor = num::floor_ceil(lo.m, unit_m).ok_or("scale")?.0;
            let (hi_floor, ceil) = num::floor_ceil(hi.m, unit_m).ok_or("scale")?;
            let exact = lo == hi && floor == hi_floor && floor == ceil;
            if Rounding::effective(target.rounding) == Rounding::Refuse && !exact {
                local.insert(TrapKind::RoundingRequired);
            }
            (floor, ceil)
        }
    };
    traps.extend(local);
    let bounds = dec_bounds(target)?;
    let (lo, hi) = within((lo_m, hi_m), bounds, TrapKind::OutOfRange, traps);
    Ok(Abs::Dec {
        scale,
        lo,
        hi,
        unit: unit.cloned(),
    })
}

#[doc = " The abstraction of `inferred` after conforming to the declared `ty`, with"]
#[doc = " every trap conformance may raise."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " A message when `inferred` cannot have type `ty`."]
pub(crate) fn fit(
    inferred: &Abs,
    ty: &CoreType,
    traps: &mut BTreeSet<TrapKind>,
) -> Result<Abs, String> {
    if let Some((target, unit)) = dec_target(ty) {
        return fit_dec(inferred, target, unit, traps);
    }
    Ok(match (inferred, ty) {
        (Abs::Bool, CoreType::Bool) => Abs::Bool,
        (Abs::Currency, CoreType::Currency) => Abs::Currency,
        (Abs::Instant, CoreType::Instant) => Abs::Instant,
        (Abs::Duration, CoreType::Duration) => Abs::Duration,
        (Abs::Json | Abs::Record(_), CoreType::JsonExt) => Abs::Json,
        (Abs::Date { lo, hi }, CoreType::Date) => Abs::Date { lo: *lo, hi: *hi },
        (Abs::Int { lo, hi }, CoreType::Int(range)) => {
            let (lo, hi) = within(
                (*lo, *hi),
                (range.lo, range.hi),
                TrapKind::OutOfRange,
                traps,
            );
            Abs::Int { lo, hi }
        }
        (Abs::Text { max_bytes }, CoreType::Text { max_bytes: max }) => {
            let limits = norn_ir::ValueLimits::DEFAULT;
            let cap =
                u32::try_from(limits.effective_string_byte_bound(Some(*max))).unwrap_or(u32::MAX);
            if *max_bytes > cap {
                traps.insert(TrapKind::TextTooLong);
            }
            Abs::Text {
                max_bytes: (*max_bytes).min(cap),
            }
        }
        (Abs::Enum(values), CoreType::Enum { values: declared }) => {
            if !values.is_subset(declared) {
                traps.insert(TrapKind::OutOfRange);
            }
            let kept: BTreeSet<String> = values.intersection(declared).cloned().collect();
            Abs::Enum(if kept.is_empty() {
                declared.clone()
            } else {
                kept
            })
        }
        (Abs::Opt { may_none, inner }, CoreType::Option { inner: ty }) => Abs::Opt {
            may_none: *may_none,
            inner: Box::new(fit(inner, ty, traps)?),
        },
        (inferred, CoreType::Option { inner: ty }) => Abs::Opt {
            may_none: false,
            inner: Box::new(fit(inferred, ty, traps)?),
        },
        (
            Abs::List { max_len, elem },
            CoreType::List {
                elem: ty,
                max_len: max,
            },
        ) => {
            let limits = norn_ir::ValueLimits::DEFAULT;
            let cap = limits.effective_collection_max_items(Some(*max));
            let fitted_elem = fit(elem, ty, traps)?;
            let fitted_len = (*max_len).min(cap);
            if *max_len > cap
                || (conform_may_grow_canonical_bytes(elem, ty)
                    && abs_list_worst_canonical_bytes(fitted_len, &fitted_elem)
                        > limits.hard_collection_max_canonical_bytes)
            {
                traps.insert(TrapKind::ListTooLong);
            }
            Abs::List {
                max_len: fitted_len,
                elem: Box::new(fitted_elem),
            }
        }
        (Abs::Record(fields), CoreType::Record { members }) if fields.keys().eq(members.keys()) => {
            Abs::Record(
                fields
                    .iter()
                    .zip(members.values())
                    .map(|((name, field), ty)| Ok((name.clone(), fit(field, ty, traps)?)))
                    .collect::<Result<_, String>>()?,
            )
        }
        (inferred, ty) => return Err(format!("{inferred:?} does not fit {ty:?}")),
    })
}

#[doc = " Check text byte and scalar limits against a pre-computed `byte_cap`."]
#[inline]
pub(crate) fn check_text_limits(text: &str, byte_cap: u64) -> bool {
    let limits = norn_ir::ValueLimits::DEFAULT;
    let max_chars = u64::from(limits.hard_string_max_chars);
    u64::try_from(text.len()).is_ok_and(|len| {
        len <= byte_cap
            && (len <= max_chars
                || u64::try_from(text.chars().count()).is_ok_and(|chars| chars <= max_chars))
    })
}

#[doc = " `value` conformed to the compiled `ty`: rescaled, wrapped, or trapped."]
pub(crate) fn conform(value: Value, ty: &CompiledType) -> Result<Value, Fault> {
    if let CompiledType::Dec {
        scale,
        lo,
        hi,
        rounding,
    } = ty
    {
        let number = value.num().ok_or(Fault::Shape)?;
        let m = if number.s == *scale {
            number.m
        } else {
            num::rescale(number.m, number.s, *scale, *rounding)?
        };
        if !(*lo..=*hi).contains(&m) {
            return Err(TrapKind::OutOfRange.into());
        }
        return Dec::new(m, *scale)
            .map(Value::Dec)
            .ok_or(Fault::Trap(TrapKind::Overflow));
    }
    match (value, ty) {
        (value @ Value::Bool(_), CompiledType::Bool)
        | (value @ Value::Instant(_), CompiledType::Instant)
        | (value @ Value::Duration(_), CompiledType::Duration)
        | (value @ Value::Date(_), CompiledType::Date)
        | (value @ Value::None, CompiledType::Option(_))
        | (value @ Value::Record(_), CompiledType::JsonExt) => Ok(value),
        (Value::Json(raw), CompiledType::JsonExt) => {
            let limits = norn_ir::ValueLimits::DEFAULT;
            let parsed =
                norn_ir::RuntimeValue::from_json_text(&raw).map_err(|_error| Fault::Shape)?;
            if limits.check_runtime_value(&parsed).is_err() {
                return Err(TrapKind::TextTooLong.into());
            }
            Ok(Value::Json(raw))
        }
        (Value::Int(n), CompiledType::Int { lo, hi }) if (*lo..=*hi).contains(&n) => {
            Ok(Value::Int(n))
        }
        (Value::Int(_), CompiledType::Int { .. }) => Err(TrapKind::OutOfRange.into()),
        (Value::Text(text), CompiledType::Currency) if is_currency(&text) => Ok(Value::Text(text)),
        (Value::Text(text), CompiledType::Text { byte_cap }) => {
            if check_text_limits(&text, *byte_cap) {
                Ok(Value::Text(text))
            } else {
                Err(TrapKind::TextTooLong.into())
            }
        }
        (Value::Text(text), CompiledType::Enum(values)) => {
            if values.contains(&text) {
                Ok(Value::Text(text))
            } else {
                Err(TrapKind::OutOfRange.into())
            }
        }
        (Value::Some(inner), CompiledType::Option(ty)) => {
            Ok(Value::Some(Box::new(conform(*inner, ty)?)))
        }
        (value, CompiledType::Option(ty)) => Ok(Value::Some(Box::new(conform(value, ty)?))),
        (Value::List(items), CompiledType::List { elem, item_cap }) => {
            let limits = norn_ir::ValueLimits::DEFAULT;
            if !u32::try_from(items.len()).is_ok_and(|len| len <= *item_cap) {
                return Err(TrapKind::ListTooLong.into());
            }
            let conformed = items
                .into_iter()
                .map(|item| conform(item, elem))
                .collect::<Result<Vec<_>, _>>()?;
            if !core_list_bytes_within(&conformed, limits.hard_collection_max_canonical_bytes) {
                return Err(TrapKind::ListTooLong.into());
            }
            Ok(Value::List(conformed))
        }
        (Value::Record(fields), CompiledType::Record(members))
            if fields.keys().eq(members.keys()) =>
        {
            fields
                .into_iter()
                .zip(members.values())
                .map(|((name, field), ty)| Ok((name, conform(field, ty)?)))
                .collect::<Result<_, Fault>>()
                .map(Value::Record)
        }
        _ => Err(Fault::Shape),
    }
}

#[inline]
fn u64_digits(value: u64) -> u64 {
    value
        .checked_ilog10()
        .map_or(1, |digits| u64::from(digits).saturating_add(1))
}

#[inline]
fn i64_canonical_bytes(value: i64) -> u64 {
    u64::from(value < 0).saturating_add(u64_digits(value.unsigned_abs()))
}

#[inline]
fn u128_digits(value: u128) -> u64 {
    value
        .checked_ilog10()
        .map_or(1, |digits| u64::from(digits).saturating_add(1))
}

#[inline]
fn i128_canonical_bytes(value: i128) -> u64 {
    u64::from(value < 0).saturating_add(u128_digits(value.unsigned_abs()))
}

#[doc = " Exact Norn1 canonical byte length of a [`Dec`], matching"]
#[doc = " `norn_canonical::serialize_json` without allocating any strings."]
fn dec_canonical_bytes(dec: Dec) -> u64 {
    let mantissa = dec.mantissa();
    if mantissa == 0 {
        return 1;
    }
    let sign_len = u64::from(mantissa < 0);
    let mut mag = mantissa.unsigned_abs();
    let mut rem_scale = u64::from(dec.scale());
    while rem_scale > 0 && mag.checked_rem(10) == Some(0) {
        mag = mag.checked_div(10).unwrap_or(0);
        rem_scale = rem_scale.saturating_sub(1);
    }
    let digits = u128_digits(mag);
    let body = if rem_scale == 0 {
        digits
    } else if digits > rem_scale {
        digits.saturating_add(1)
    } else {
        rem_scale.saturating_add(2)
    };
    sign_len.saturating_add(body)
}

#[doc = " Exact Norn1 JSON-quoted byte length of an already-NFC UTF-8 string."]
fn escaped_string_bytes(text: &str) -> u64 {
    let mut len = u64::try_from(text.len())
        .unwrap_or(u64::MAX)
        .saturating_add(2);
    for byte in text.bytes() {
        match byte {
            b'"' | b'\\' | 0x08 | 0x09 | 0x0a | 0x0c | 0x0d => {
                len = len.saturating_add(1);
            }
            0x00..=0x1f => {
                len = len.saturating_add(5);
            }
            _ => {}
        }
    }
    len
}

fn canonical_string_bytes(text: &str) -> u64 {
    if text.is_ascii() {
        escaped_string_bytes(text)
    } else {
        let normalized = norn_canonical::nfc(text);
        escaped_string_bytes(&normalized)
    }
}

#[inline]
fn add_bytes(acc: &mut u64, delta: u64, limit: Option<u64>) -> Option<()> {
    let next = acc.checked_add(delta)?;
    if limit.is_some_and(|max| next > max) {
        return None;
    }
    *acc = next;
    Some(())
}

fn core_list_bytes_acc(
    items: &[Value],
    depth: usize,
    acc: &mut u64,
    limit: Option<u64>,
) -> Option<()> {
    if depth > norn_canonical::MAX_JSON_NESTING_DEPTH {
        return None;
    }
    add_bytes(acc, 2, limit)?;
    if items.is_empty() {
        return Some(());
    }
    let child_depth = depth
        .checked_add(1)
        .filter(|next| *next <= norn_canonical::MAX_JSON_NESTING_DEPTH)?;
    let commas = u64::try_from(items.len().saturating_sub(1)).ok()?;
    add_bytes(acc, commas, limit)?;
    for item in items {
        core_value_bytes_acc(item, child_depth, acc, limit)?;
    }
    Some(())
}

fn core_record_bytes_acc(
    fields: &BTreeMap<String, Value>,
    depth: usize,
    acc: &mut u64,
    limit: Option<u64>,
) -> Option<()> {
    if depth > norn_canonical::MAX_JSON_NESTING_DEPTH {
        return None;
    }
    add_bytes(acc, 2, limit)?;
    if fields.is_empty() {
        return Some(());
    }
    let child_depth = depth
        .checked_add(1)
        .filter(|next| *next <= norn_canonical::MAX_JSON_NESTING_DEPTH)?;
    let commas = u64::try_from(fields.len().saturating_sub(1)).ok()?;
    let colons = u64::try_from(fields.len()).ok()?;
    add_bytes(acc, commas.checked_add(colons)?, limit)?;
    if fields.keys().all(|name| name.is_ascii()) {
        for (name, field) in fields {
            add_bytes(acc, escaped_string_bytes(name), limit)?;
            core_value_bytes_acc(field, child_depth, acc, limit)?;
        }
    } else {
        let mut seen = BTreeSet::new();
        for (name, field) in fields {
            let normalized = norn_canonical::nfc(name);
            let key_bytes = escaped_string_bytes(&normalized);
            if !seen.insert(normalized) {
                return None;
            }
            add_bytes(acc, key_bytes, limit)?;
            core_value_bytes_acc(field, child_depth, acc, limit)?;
        }
    }
    Some(())
}

fn core_value_bytes_acc(
    value: &Value,
    depth: usize,
    acc: &mut u64,
    limit: Option<u64>,
) -> Option<()> {
    if depth > norn_canonical::MAX_JSON_NESTING_DEPTH {
        return None;
    }
    match value {
        Value::Bool(flag) => add_bytes(acc, if *flag { 4 } else { 5 }, limit),
        Value::Int(n) => add_bytes(acc, i64_canonical_bytes(*n), limit),
        Value::Dec(dec) => add_bytes(acc, dec_canonical_bytes(*dec), limit),
        Value::Text(text) | Value::Json(text) => {
            add_bytes(acc, canonical_string_bytes(text), limit)
        }
        Value::Date(_) => add_bytes(acc, 12, limit),
        Value::Instant(nanos) | Value::Duration(nanos) => {
            add_bytes(acc, i128_canonical_bytes(*nanos), limit)
        }
        Value::None => add_bytes(acc, 4, limit),
        Value::Some(inner) => core_value_bytes_acc(inner, depth, acc, limit),
        Value::List(items) => core_list_bytes_acc(items, depth, acc, limit),
        Value::Record(fields) => core_record_bytes_acc(fields, depth, acc, limit),
    }
}

pub(crate) fn core_list_bytes_within(items: &[Value], max_bytes: u64) -> bool {
    let mut acc = 0_u64;
    core_list_bytes_acc(items, 0, &mut acc, Some(max_bytes)).is_some()
}

#[doc = " Measure one list element at depth 1 (inside its enclosing list) and deduct"]
#[doc = " its exact Norn1 canonical byte length from `remaining`."]
pub(crate) fn core_item_bytes_within(item: &Value, remaining: u64) -> Option<u64> {
    let mut acc = 0_u64;
    core_value_bytes_acc(item, 1, &mut acc, Some(remaining))?;
    remaining.checked_sub(acc)
}

#[doc = " Whether conforming a value in `inferred` to `ty` can produce a larger"]
#[doc = " canonical JSON encoding than the input value already has."]
#[doc = ""]
#[doc = " Every value already contained in an `Abs::List` satisfies"]
#[doc = " `hard_collection_max_canonical_bytes`, so re-conforming an existing list"]
#[doc = " cannot overflow the canonical byte cap unless element conformance can"]
#[doc = " expand an element (such as decimal rescaling)."]
fn conform_may_grow_canonical_bytes(inferred: &Abs, ty: &CoreType) -> bool {
    if let Some((target, _)) = dec_target(ty) {
        return !matches!(inferred, Abs::Dec { scale, .. } if *scale == target.scale);
    }
    match (inferred, ty) {
        (Abs::Bool, CoreType::Bool)
        | (Abs::Int { .. }, CoreType::Int(_))
        | (Abs::Currency, CoreType::Currency)
        | (Abs::Text { .. }, CoreType::Text { .. })
        | (Abs::Enum(_), CoreType::Enum { .. })
        | (Abs::Instant, CoreType::Instant)
        | (Abs::Date { .. }, CoreType::Date)
        | (Abs::Duration, CoreType::Duration)
        | (Abs::Json | Abs::Record(_), CoreType::JsonExt) => false,
        (Abs::Opt { inner, .. }, CoreType::Option { inner: target }) => {
            conform_may_grow_canonical_bytes(inner, target)
        }
        (other, CoreType::Option { inner: target }) => {
            conform_may_grow_canonical_bytes(other, target)
        }
        (Abs::List { elem, .. }, CoreType::List { elem: target, .. }) => {
            conform_may_grow_canonical_bytes(elem, target)
        }
        (Abs::Record(fields), CoreType::Record { members }) if fields.keys().eq(members.keys()) => {
            fields
                .values()
                .zip(members.values())
                .any(|(field, member)| conform_may_grow_canonical_bytes(field, member))
        }
        _ => true,
    }
}

pub(crate) fn abs_list_item_worst_canonical_bytes(item: &Abs) -> u64 {
    abs_worst_canonical_bytes_at(item, 1)
}

pub(crate) fn abs_list_worst_canonical_bytes(max_len: u32, elem: &Abs) -> u64 {
    abs_list_worst_canonical_bytes_at(max_len, elem, 0)
}

fn abs_list_worst_canonical_bytes_at(max_len: u32, elem: &Abs, depth: usize) -> u64 {
    if depth > norn_canonical::MAX_JSON_NESTING_DEPTH {
        return u64::MAX;
    }
    if max_len == 0 {
        return 2;
    }
    let Some(child_depth) = depth
        .checked_add(1)
        .filter(|next| *next <= norn_canonical::MAX_JSON_NESTING_DEPTH)
    else {
        return u64::MAX;
    };
    let elem_bytes = abs_worst_canonical_bytes_at(elem, child_depth);
    u64::from(max_len)
        .saturating_mul(elem_bytes.saturating_add(1))
        .saturating_add(1)
}

fn record_keys_canonicalizable(fields: &BTreeMap<String, Abs>) -> bool {
    let mut all_ascii = true;
    for name in fields.keys() {
        if !name.is_ascii() {
            all_ascii = false;
            break;
        }
    }
    if all_ascii {
        return true;
    }
    let skeleton = norn_canonical::JsonValue::Object(
        fields
            .keys()
            .map(|name| (name.clone(), norn_canonical::JsonValue::Null))
            .collect(),
    );
    norn_canonical::serialize_json(&skeleton).is_ok()
}

fn abs_worst_canonical_bytes_at(abs: &Abs, depth: usize) -> u64 {
    if depth > norn_canonical::MAX_JSON_NESTING_DEPTH {
        return u64::MAX;
    }
    match abs {
        Abs::Bool | Abs::Currency => 5,
        Abs::Int { lo, hi } => i64_canonical_bytes(*lo).max(i64_canonical_bytes(*hi)),
        Abs::Instant | Abs::Duration => 40,
        Abs::Date { .. } => 16,
        Abs::Dec { .. } => 44,
        Abs::Text { max_bytes } => u64::from(*max_bytes).saturating_mul(6).saturating_add(2),
        Abs::Enum(values) => values
            .iter()
            .map(|value| {
                u64::try_from(value.len())
                    .unwrap_or(u64::MAX)
                    .saturating_mul(6)
                    .saturating_add(2)
            })
            .max()
            .unwrap_or(2),
        Abs::Opt { may_none, inner } => {
            let inner_bytes = abs_worst_canonical_bytes_at(inner, depth);
            if *may_none {
                inner_bytes.max(4)
            } else {
                inner_bytes
            }
        }
        Abs::List { max_len, elem } => abs_list_worst_canonical_bytes_at(*max_len, elem, depth),
        Abs::Record(fields) => {
            if fields.is_empty() {
                return 2;
            }
            if !record_keys_canonicalizable(fields) {
                return u64::MAX;
            }
            let Some(child_depth) = depth
                .checked_add(1)
                .filter(|next| *next <= norn_canonical::MAX_JSON_NESTING_DEPTH)
            else {
                return u64::MAX;
            };
            fields.iter().fold(2_u64, |acc, (name, field)| {
                let key = u64::try_from(name.len())
                    .unwrap_or(u64::MAX)
                    .saturating_mul(6)
                    .saturating_add(3);
                acc.saturating_add(key)
                    .saturating_add(abs_worst_canonical_bytes_at(field, child_depth))
                    .saturating_add(1)
            })
        }
        Abs::Json => u64::MAX,
    }
}
