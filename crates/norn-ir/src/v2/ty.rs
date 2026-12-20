use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Rounding;
use crate::entity_v2::property::{DecimalLiteral, UnitRef};

#[doc = " An inclusive `i64` range. Bounds outside the safe JSON integer range use canonical decimal strings."]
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

#[doc = " An exact decimal held at `scale` fraction digits within `[lo, hi]`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecimalTy {
    pub scale: u8,
    pub lo: DecimalLiteral,
    pub hi: DecimalLiteral,
    #[doc = " VAL-ROUND: explicit store/rescale mode; omission means exact/refuse."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rounding: Option<Rounding>,
}

#[must_use]
pub fn widest_decimal(scale: u8) -> DecimalTy {
    const MAX_MANTISSA_DIGITS: &str = "79228162514264337593543950335";
    let clamped = scale.min(28);
    let split = MAX_MANTISSA_DIGITS
        .len()
        .saturating_sub(usize::from(clamped));
    let (whole, frac) = MAX_MANTISSA_DIGITS
        .split_at_checked(split)
        .unwrap_or((MAX_MANTISSA_DIGITS, ""));
    let hi = if frac.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{frac}")
    };
    DecimalTy {
        scale: clamped,
        lo: DecimalLiteral(format!("-{hi}")),
        hi: DecimalLiteral(hi),
        rounding: None,
    }
}

impl DecimalTy {
    #[must_use]
    pub fn fits_exact(mantissa: i128, scale: u8) -> bool {
        rust_decimal::Decimal::try_from_i128_with_scale(mantissa, u32::from(scale)).is_ok()
    }
}

#[doc = " A decimal amount of one declared unit."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuantityTy {
    pub amount: DecimalTy,
    pub unit: UnitRef,
}

#[doc = " A refined core type, tagged by `kind`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum CoreType {
    #[doc = " `true` or `false`."]
    Bool,
    #[doc = " A bounded integer."]
    Int(IntRange),
    #[doc = " A bounded exact decimal."]
    Decimal(Box<DecimalTy>),
    #[doc = " A bounded exact decimal of one unit."]
    Quantity(Box<QuantityTy>),
    #[doc = " An ISO 4217 currency code."]
    Currency,
    #[doc = " Text of at most `max_bytes` UTF-8 bytes."]
    Text { max_bytes: u32 },
    #[doc = " One of a closed set of values."]
    Enum { values: BTreeSet<String> },
    #[doc = " An instant with an explicit offset."]
    Instant,
    #[doc = " A calendar date with no time and no zone."]
    Date,
    #[doc = " An exact elapsed duration."]
    Duration,
    #[doc = " An absent or present value."]
    Option { inner: Box<CoreType> },
    #[doc = " A list of at most `max_len` elements."]
    List { elem: Box<CoreType>, max_len: u32 },
    #[doc = " A closed record; every member is present."]
    Record {
        #[serde(deserialize_with = "record_members")]
        members: BTreeMap<String, CoreType>,
    },
    #[doc = " Opaque JSON the checker does not interpret."]
    JsonExt,
}

impl CoreType {
    #[must_use]
    pub fn non_optional(&self) -> &Self {
        if let Self::Option { inner } = self {
            inner
        } else {
            self
        }
    }

    #[must_use]
    pub fn decimal_parts(&self) -> Option<(&DecimalTy, Option<&UnitRef>)> {
        if let Self::Decimal(amount) = self {
            Some((amount, None))
        } else if let Self::Quantity(quantity) = self {
            Some((&quantity.amount, Some(&quantity.unit)))
        } else {
            None
        }
    }
}

pub(super) fn record_members<'de, D, T>(input: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Members<T>(std::marker::PhantomData<T>);

    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Members<T> {
        type Value = BTreeMap<String, T>;

        fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            out.write_str("a closed record with unique member names")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            use serde::de::Error as _;
            let mut fields = BTreeMap::new();
            let mut names = BTreeSet::new();
            while let Some(key) = map.next_key::<String>()? {
                if !names.insert(norn_canonical::nfc(&key)) {
                    return Err(M::Error::custom("duplicate Core record member"));
                }
                fields.insert(key, map.next_value::<T>()?);
            }
            Ok(fields)
        }
    }

    input.deserialize_map(Members::<T>(std::marker::PhantomData))
}
