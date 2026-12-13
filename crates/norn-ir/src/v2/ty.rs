//! Refined core types: every resolved Norn property kind, with the bounds the
//! v2 checker reasons over.
//!
//! A `ref` property type and an interface `decimal-binding` resolve to the type
//! they name before lowering, `timestamp` lowers to [`CoreType::Instant`], and
//! a monetary or quantity decimal keeps its scale and range in [`DecimalTy`].

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Rounding;
use crate::entity_v2::property::{DecimalLiteral, UnitRef};

/// An inclusive `i64` range. Bounds outside the safe JSON integer range use canonical decimal strings.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IntRange {
    #[serde(with = "crate::integer_text::exact")]
    #[schemars(with = "crate::integer_text::exact::CoreInteger")]
    pub lo: i64,
    #[serde(with = "crate::integer_text::exact")]
    #[schemars(with = "crate::integer_text::exact::CoreInteger")]
    pub hi: i64,
}

/// An exact decimal held at `scale` fraction digits within `[lo, hi]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecimalTy {
    pub scale: u8,
    pub lo: DecimalLiteral,
    pub hi: DecimalLiteral,
    /// VAL-ROUND: explicit store/rescale mode; omission means exact/refuse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rounding: Option<Rounding>,
}

impl DecimalTy {
    /// Whether the original coefficient fits at this scale. Normalizing first
    /// would silently discard declared fraction digits, including trailing zeros.
    #[must_use]
    pub fn fits_exact(mantissa: i128, scale: u8) -> bool {
        rust_decimal::Decimal::try_from_i128_with_scale(mantissa, u32::from(scale)).is_ok()
    }
}

/// A decimal amount of one declared unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuantityTy {
    pub amount: DecimalTy,
    pub unit: UnitRef,
}

/// A refined core type, tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum CoreType {
    /// `true` or `false`.
    Bool,
    /// A bounded integer.
    Int(IntRange),
    /// A bounded exact decimal.
    Decimal(Box<DecimalTy>),
    /// A bounded exact decimal of one unit.
    Quantity(Box<QuantityTy>),
    /// An ISO 4217 currency code.
    Currency,
    /// Text of at most `max_bytes` UTF-8 bytes.
    Text { max_bytes: u32 },
    /// One of a closed set of values.
    Enum { values: BTreeSet<String> },
    /// An instant with an explicit offset.
    Instant,
    /// A calendar date with no time and no zone.
    Date,
    /// An exact elapsed duration.
    Duration,
    /// An absent or present value.
    Option { inner: Box<CoreType> },
    /// A list of at most `max_len` elements.
    List { elem: Box<CoreType>, max_len: u32 },
    /// A closed record; every member is present.
    Record { members: BTreeMap<String, CoreType> },
    /// Opaque JSON the checker does not interpret.
    JsonExt,
}
