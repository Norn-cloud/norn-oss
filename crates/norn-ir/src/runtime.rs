#![doc = " Exact runtime values."]
#![doc = ""]
#![doc = " Definition IR keeps [`crate::JsonValue`] (an `f64` number) and its"]
#![doc = " historical hashes, which stay stable. Values that flow through a running cell (fact"]
#![doc = " values, decision outputs, command and timer records, the store, the ABI,"]
#![doc = " and the API) are [`RuntimeValue`]s instead, whose numbers are exact"]
#![doc = " [`Decimal`]s: money and quantities never pass through `f64`."]
#![doc = ""]
#![doc = " # Numbers"]
#![doc = ""]
#![doc = " A [`Decimal`] is the expression engine's decimal (`rust_decimal`): a 96-bit"]
#![doc = " integer mantissa with a scale of at most 28 fractional digits, the"]
#![doc = " `norn-zen/6` profile's number (`crates/norn-expr/README.md`). A value"]
#![doc = " outside that range is refused, never rounded. There is one numeric kind:"]
#![doc = " an integer is a decimal of scale 0."]
#![doc = ""]
#![doc = " The canonical text of a decimal is its Norn1 number form: plain digits, no"]
#![doc = " exponent, no trailing fractional zeros, no negative zero (`1.50` and"]
#![doc = " `1.5e0` are both `1.5`; `-0.0` is `0`). Equality, ordering, hashing, and"]
#![doc = " serialization use that value, so `1.50 == 1.5`."]
#![doc = ""]
#![doc = " # JSON"]
#![doc = ""]
#![doc = " With `serde_json` a decimal is written as a JSON number token with its"]
#![doc = " exact canonical text, and read back from the exact token text, through"]
#![doc = " `serde_json`'s raw-value support (not `arbitrary_precision`, which stays"]
#![doc = " out of the kernel). Parsing JSON text with"]
#![doc = " [`RuntimeValue::from_json_text`] or `serde_json::from_str`/`from_slice`"]
#![doc = " is exact. Converting an in-memory `serde_json::Value` (for example from the"]
#![doc = " `json!` macro) reads each number from `serde_json`'s own rendering, which is"]
#![doc = " exact for integers and the shortest round-trip text for a float: that is a"]
#![doc = " construction convenience, not an ingress path. The other way round,"]
#![doc = " `serde_json::to_value` of a decimal that a binary `serde_json` number cannot"]
#![doc = " hold is an error, never a silent rounding."]
#![doc = ""]
#![doc = " # Hashing"]
#![doc = ""]
#![doc = " [`RuntimeValue::canonical_json`] is Norn1 canonical JSON (strings and keys"]
#![doc = " NFC-normalized, keys sorted, numbers in canonical decimal form), so a"]
#![doc = " runtime value hashes like the same document parsed from text by"]
#![doc = " `norn_canonical`, natively and on `wasm32`."]

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

use norn_canonical::{
    ByteCounter, CanonicalJsonError, CanonicalSink, JsonValue as CanonicalJson,
    MAX_JSON_NESTING_DEPTH, is_nfc_str, nfc_cow, write_canonical_str, write_canonical_str_raw,
};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::de::{DeserializeOwned, Error as _};
use serde::ser::SerializeStruct as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

use crate::JsonValue;

#[doc = " Canonical lowercase hexadecimal encoding for byte strings on the wire."]
pub use norn_canonical::hex;

#[doc = " An exact decimal: the engine's 96-bit decimal, scale at most 28."]
#[derive(Clone, Copy)]
pub struct Decimal(rust_decimal::Decimal);

#[doc = " The wire decimal grammar, in words ([`Decimal::parse_wire`])."]
pub const WIRE_DECIMAL_GRAMMAR: &str =
    "a JSON decimal `-?(0|[1-9][0-9]*)(.[0-9]+)?` without exponent, `+` or whitespace";

#[doc = " A runtime object: properties in key order."]
pub type RuntimeObject = BTreeMap<String, RuntimeValue>;

#[doc = " A JSON-shaped runtime value whose numbers are exact [`Decimal`]s."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub enum RuntimeValue {
    #[doc = " `null`."]
    #[default]
    Null,
    #[doc = " A boolean."]
    Bool(bool),
    #[doc = " An exact decimal number."]
    Number(Decimal),
    #[doc = " A string, kept as given (hashing NFC-normalizes it)."]
    String(String),
    #[doc = " An ordered array."]
    Array(Vec<RuntimeValue>),
    #[doc = " An object with unique keys, in key order."]
    Object(RuntimeObject),
}

macro_rules! define_runtime_value_error {
    (
        $(#[$enum_meta:meta])*
        pub enum RuntimeValueError {
            $(
                $(#[$variant_meta:meta])*
                $variant:ident $({
                    $(
                        $(#[$field_meta:meta])*
                        $field:ident: $field_ty:ty,
                    )*
                })?,
            )+
        }
    ) => {
        $(#[$enum_meta])*
        pub enum RuntimeValueError {
            $(
                $(#[$variant_meta])*
                $variant $({
                    $(
                        $(#[$field_meta])*
                        $field: $field_ty,
                    )*
                })?,
            )+
        }

        impl RuntimeValueError {
            #[doc = " Total number of declared [`RuntimeValueError`] variants."]
            pub const VARIANT_COUNT: usize = [$(stringify!($variant)),+].len();
        }
    };
}

define_runtime_value_error! {
    #[doc = " Why a value is not an exact runtime value."]
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum RuntimeValueError {
        #[doc = " The text is not valid JSON (or not a JSON number, for a decimal)."]
        InvalidJson {
            #[doc = " What was wrong."]
            message: String,
        },
        #[doc = " A number is outside the exact decimal range (96-bit mantissa, scale"]
        #[doc = " at most 28); it would have to be rounded."]
        Inexact {
            #[doc = " The number as given."]
            number: String,
        },
        #[doc = " An `f64` that is not finite."]
        NonFinite,
    }
}

impl fmt::Display for RuntimeValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson { message } => write!(f, "invalid JSON: {message}"),
            Self::Inexact { number } => write!(
                f,
                "{number} is not an exact decimal (96-bit mantissa, at most 28 fractional digits); numbers are never rounded"
            ),
            Self::NonFinite => f.write_str("a non-finite number is not a decimal"),
        }
    }
}

impl std::error::Error for RuntimeValueError {}

impl From<CanonicalJsonError> for RuntimeValueError {
    fn from(error: CanonicalJsonError) -> Self {
        Self::InvalidJson {
            message: error.to_string(),
        }
    }
}

#[path = "decimal_sum.rs"]
mod decimal_sum;

#[doc = " Exact unordered aggregation of runtime decimal values."]
#[derive(Default)]
pub struct DecimalSum(decimal_sum::DecimalSum);

impl DecimalSum {
    #[doc = " Include an exact decimal within the term-count bound."]
    pub fn push(&mut self, value: Decimal) -> Option<()> {
        self.0.push(value.0)
    }

    #[doc = " The normalized sum, when representable."]
    #[must_use]
    pub fn total(&self) -> Option<Decimal> {
        self.0.total().map(Decimal)
    }
}

impl Decimal {
    #[doc = " Zero."]
    pub const ZERO: Self = Self(rust_decimal::Decimal::ZERO);

    #[doc = " The decimal of a JSON number token (`12.50`, `-3`, `1.5e2`), exactly."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`RuntimeValueError::InvalidJson`] if `text` is not one JSON number;"]
    #[doc = " [`RuntimeValueError::Inexact`] if it is outside the decimal range."]
    pub fn parse(text: &str) -> Result<Self, RuntimeValueError> {
        match norn_canonical::parse_json(text)? {
            CanonicalJson::Number(canonical) => Self::from_canonical_text(&canonical, text),
            CanonicalJson::Null
            | CanonicalJson::Bool(_)
            | CanonicalJson::String(_)
            | CanonicalJson::Array(_)
            | CanonicalJson::Object(_) => Err(RuntimeValueError::InvalidJson {
                message: format!("{text:?} is not a JSON number"),
            }),
        }
    }

    #[doc = " VAL-EXACT-1 / MAP-DECIMAL-TEXT-1: the one strict decoder for decimal"]
    #[doc = " text on the wire, shared by the action boundary and source mappings:"]
    #[doc = " the JSON decimal grammar `-?(0|[1-9][0-9]*)(.[0-9]+)?` exactly (no"]
    #[doc = " exponent, `+`, leading zero or whitespace), then [`Self::parse`]'s"]
    #[doc = " precision bound (96-bit mantissa, at most 28 fractional digits)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`RuntimeValueError::InvalidJson`] for text outside the grammar;"]
    #[doc = " [`RuntimeValueError::Inexact`] for a value outside the decimal range."]
    pub fn parse_wire(text: &str) -> Result<Self, RuntimeValueError> {
        if !Self::is_wire_decimal(text) {
            return Err(RuntimeValueError::InvalidJson {
                message: format!("{text:?} is not {WIRE_DECIMAL_GRAMMAR}"),
            });
        }
        Self::parse(text)
    }

    #[doc = " Whether `text` is in the strict wire decimal grammar"]
    #[doc = " ([`Self::parse_wire`]), before any precision bound."]
    #[must_use]
    pub fn is_wire_decimal(text: &str) -> bool {
        let unsigned = text.strip_prefix('-').unwrap_or(text);
        let (int, frac) = match unsigned.split_once('.') {
            Some((int, frac)) => (int, Some(frac)),
            None => (unsigned, None),
        };
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let int_ok = digits(int) && (int == "0" || !int.starts_with('0'));
        int_ok && frac.is_none_or(digits)
    }

    #[doc = " The decimal of a Norn1 canonical number string (already normalized:"]
    #[doc = " plain digits, no exponent). `original` names the input in errors."]
    fn from_canonical_text(canonical: &str, original: &str) -> Result<Self, RuntimeValueError> {
        let inexact = || RuntimeValueError::Inexact {
            number: original.to_owned(),
        };
        let value = rust_decimal::Decimal::from_str_exact(canonical).map_err(|_error| inexact())?;
        let value = value.normalize();
        let mut buf = [0_u8; 40];
        if format_decimal_parts(value.mantissa(), value.scale(), &mut buf) != canonical {
            return Err(inexact());
        }
        Ok(Self(value))
    }

    #[doc = " Format this decimal's canonical Norn1 text into a stack `[u8; 40]`"]
    #[doc = " buffer with zero heap allocation."]
    #[must_use]
    pub fn format_to_buf<'a>(&self, buf: &'a mut [u8; 40]) -> &'a str {
        format_decimal_parts(self.0.mantissa(), self.0.scale(), buf)
    }

    #[doc = " The canonical decimal text, for example `-12.5`."]
    #[must_use]
    pub fn canonical(&self) -> String {
        let mut buf = [0_u8; 40];
        self.format_to_buf(&mut buf).to_owned()
    }

    #[doc = " The signed 96-bit integer mantissa of the canonical form (`value * 10^scale`)."]
    #[must_use]
    pub const fn mantissa(&self) -> i128 {
        self.0.mantissa()
    }

    #[doc = " The number of fractional digits of the canonical form."]
    #[must_use]
    pub const fn scale(&self) -> u32 {
        self.0.scale()
    }

    #[doc = " Quantize once at a declared property site. A wider target must still"]
    #[doc = " fit the 96-bit coefficient *before* removing insignificant zeros."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Refuses site scales above 18, overflow and unapproved rounding."]
    pub fn quantize(self, scale: u64, mode: crate::Rounding) -> Result<Self, String> {
        let scale = u32::try_from(scale).map_err(|error| {
            format!("expression evaluation failed: unsupported exact-site scale: {error}")
        })?;
        if scale > 18 {
            return Err("number is outside the declared exact scale".into());
        }
        let value = self.0.normalize();
        let factor = 10_i128
            .checked_pow(scale.abs_diff(value.scale()))
            .ok_or("scaled coefficient overflow")?;
        let coefficient = if scale >= value.scale() {
            value
                .mantissa()
                .checked_mul(factor)
                .ok_or("scaled coefficient overflow")?
        } else {
            crate::rounding::round_div(value.mantissa(), factor, mode).map_err(|trap| {
                if trap == crate::v2::core::TrapKind::RoundingRequired {
                    "inexact result refused"
                } else {
                    "rounding overflow"
                }
            })?
        };
        rust_decimal::Decimal::try_from_i128_with_scale(coefficient, scale)
            .map(|exact| Self(exact.normalize()))
            .map_err(|error| match error {
                rust_decimal::Error::ExceedsMaximumPossibleValue
                | rust_decimal::Error::LessThanMinimumPossibleValue => {
                    "number exceeds the exact decimal range".to_owned()
                }
                rust_decimal::Error::ErrorString(_)
                | rust_decimal::Error::Underflow
                | rust_decimal::Error::ScaleExceedsMaximumPrecision(_)
                | rust_decimal::Error::ConversionTo(_) => error.to_string(),
            })
    }

    #[doc = " Whether the value is an integer."]
    #[must_use]
    pub fn is_integer(&self) -> bool {
        self.0.is_integer()
    }

    #[doc = " The exact sum, normalized, or `None` when it cannot be held without"]
    #[doc = " rounding (and, at the 96-bit limit, when the exact sum would need its"]
    #[doc = " trailing zeros dropped to fit)."]
    #[must_use]
    pub fn checked_add(self, other: Self) -> Option<Self> {
        self.exact(other, self.0.checked_add(other.0)?)
    }

    #[doc = " The exact difference, normalized, or `None` as for [`Self::checked_add`]."]
    #[must_use]
    pub fn checked_sub(self, other: Self) -> Option<Self> {
        self.exact(other, self.0.checked_sub(other.0)?)
    }

    #[doc = " `result` of a sum or difference of `self` and `other`, normalized, or"]
    #[doc = " `None` when it was rounded. The exact result has the operands' larger"]
    #[doc = " scale; when its 96-bit mantissa overflows, the engine rescales to fewer"]
    #[doc = " digits, rounding (dectest `dqadd75034`: a back-subtraction rounds too,"]
    #[doc = " so it cannot detect this). A result that lost only trailing zeros to"]
    #[doc = " that rescale is refused as well: near the 96-bit limit the scale is"]
    #[doc = " the only exact witness."]
    fn exact(self, other: Self, result: rust_decimal::Decimal) -> Option<Self> {
        (result.scale() == self.0.scale().max(other.0.scale())).then(|| Self(result.normalize()))
    }

    #[doc = " The value as an `i64`, when it is an integer in range."]
    #[must_use]
    pub fn to_i64(&self) -> Option<i64> {
        if self.0.scale() == 0 {
            return i64::try_from(self.0.mantissa()).ok();
        }
        if !self.0.is_integer() {
            return None;
        }
        i64::try_from(self.0.normalize().mantissa()).ok()
    }

    #[doc = " The exact decimal of a finite `f64`, read from its shortest"]
    #[doc = " round-trip text (`0.1` is `0.1`, not the binary expansion). For"]
    #[doc = " in-memory construction only; ingress parses text."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`RuntimeValueError::NonFinite`] or [`RuntimeValueError::Inexact`]."]
    pub fn from_f64_shortest(value: f64) -> Result<Self, RuntimeValueError> {
        if !value.is_finite() {
            return Err(RuntimeValueError::NonFinite);
        }
        Self::parse(&format!("{value}"))
    }
}

impl From<i64> for Decimal {
    fn from(value: i64) -> Self {
        Self(rust_decimal::Decimal::from(value))
    }
}

impl From<u32> for Decimal {
    fn from(value: u32) -> Self {
        Self(rust_decimal::Decimal::from(value))
    }
}

impl From<u64> for Decimal {
    fn from(value: u64) -> Self {
        Self(rust_decimal::Decimal::from(value))
    }
}

impl FromStr for Decimal {
    type Err = RuntimeValueError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl fmt::Debug for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Decimal({})", self.0)
    }
}

impl PartialEq for Decimal {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for Decimal {}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.cmp(&other.0)
    }
}

impl Hash for Decimal {
    fn hash<H: Hasher>(&self, state: &mut H) {
        if self.0.is_zero() {
            0_i128.hash(state);
            0_u32.hash(state);
            return;
        }
        if self.0.scale() == 0 {
            self.0.mantissa().hash(state);
            0_u32.hash(state);
            return;
        }
        let norm = self.0.normalize();
        norm.mantissa().hash(state);
        norm.scale().hash(state);
    }
}

impl Decimal {
    #[doc = " Serialize into an in-memory `serde_json::Value`, whose numbers are"]
    #[doc = " binary: an integer in `u64`/`i64` range, or the `f64` whose shortest"]
    #[doc = " round-trip text is this decimal, directly (never through"]
    #[doc = " `serde_json`'s own text parser); anything else is an error."]
    fn serialize_binary<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0.is_integer() {
            let mantissa = if self.0.scale() == 0 {
                self.0.mantissa()
            } else {
                self.0.normalize().mantissa()
            };
            if let Ok(value) = u64::try_from(mantissa) {
                return serializer.serialize_u64(value);
            }
            if let Ok(value) = i64::try_from(mantissa) {
                return serializer.serialize_i64(value);
            }
        }
        let mut buf = [0_u8; 40];
        let text = self.format_to_buf(&mut buf);
        match text.parse::<f64>() {
            Ok(float)
                if float.is_finite()
                    && Self::parse(&format!("{float}")).is_ok_and(|back| back == *self) =>
            {
                serializer.serialize_f64(float)
            }
            _ => Err(serde::ser::Error::custom(format!(
                "{self} does not fit a serde_json::Value number exactly; serialize to text (serde_json::to_string, norn_ir::runtime::encode) instead"
            ))),
        }
    }
}

#[doc = " Whether `S` builds an in-memory `serde_json::Value` (`serde_json::to_value`"]
#[doc = " and nested or wrapper serializers such as `FlatMapSerializer` around it),"]
#[doc = " whose numbers are binary."]
fn builds_serde_json_value<S>() -> bool {
    std::any::type_name::<S>().contains("serde_json::value::")
}

#[doc = " `serde_json`'s raw-value token (`serde_json::raw::TOKEN`)."]
const SERDE_JSON_RAW_VALUE_TOKEN: &str = "$serde_json::private::RawValue";

impl Serialize for Decimal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0.scale() == 0 {
            let mantissa = self.0.mantissa();
            if let Ok(value) = u64::try_from(mantissa) {
                return serializer.serialize_u64(value);
            }
            if let Ok(value) = i64::try_from(mantissa) {
                return serializer.serialize_i64(value);
            }
        }
        if builds_serde_json_value::<S>() {
            return self.serialize_binary(serializer);
        }
        let mut buf = [0_u8; 40];
        let text = self.format_to_buf(&mut buf);
        let mut raw = serializer.serialize_struct(SERDE_JSON_RAW_VALUE_TOKEN, 1)?;
        raw.serialize_field(SERDE_JSON_RAW_VALUE_TOKEN, text)?;
        raw.end()
    }
}

#[doc = " Format a signed 96-bit decimal `(mantissa, scale)` in canonical Norn1 form"]
#[doc = " into a stack `[u8; 40]` buffer with zero heap allocation."]
fn format_decimal_parts(mantissa: i128, scale: u32, buf: &mut [u8; 40]) -> &str {
    let negative = mantissa < 0;
    let mut mag = mantissa.unsigned_abs();
    if mag == 0 {
        return "0";
    }
    let mut digits = [0_u8; 32];
    let mut dstart = digits.len();
    while mag > u128::from(u64::MAX) {
        let rem = mag.checked_rem(10).unwrap_or(0);
        mag = mag.checked_div(10).unwrap_or(0);
        dstart = dstart.saturating_sub(1);
        if let Some(slot) = digits.get_mut(dstart) {
            *slot = b'0'.saturating_add(u8::try_from(rem).unwrap_or(0));
        }
    }
    if let Ok(mut small) = u64::try_from(mag) {
        while small > 0 {
            let rem = small.checked_rem(10).unwrap_or(0);
            small = small.checked_div(10).unwrap_or(0);
            dstart = dstart.saturating_sub(1);
            if let Some(slot) = digits.get_mut(dstart) {
                *slot = b'0'.saturating_add(u8::try_from(rem).unwrap_or(0));
            }
        }
    }

    let mut dend = digits.len();
    let mut scale = usize::try_from(scale).unwrap_or(0);
    while scale > 0 && dend > dstart && digits.get(dend.saturating_sub(1)) == Some(&b'0') {
        dend = dend.saturating_sub(1);
        scale = scale.saturating_sub(1);
    }

    let dlen = dend.saturating_sub(dstart);
    let mut out = 0_usize;
    let push_byte = |buf: &mut [u8; 40], out: &mut usize, byte: u8| {
        if let Some(slot) = buf.get_mut(*out) {
            *slot = byte;
            *out = out.saturating_add(1);
        }
    };
    let push_slice = |buf: &mut [u8; 40], out: &mut usize, src: &[u8]| {
        let end = out.saturating_add(src.len());
        if let Some(dst) = buf.get_mut(*out..end) {
            dst.copy_from_slice(src);
            *out = end;
        }
    };

    if negative {
        push_byte(buf, &mut out, b'-');
    }
    if scale == 0 {
        if let Some(src) = digits.get(dstart..dend) {
            push_slice(buf, &mut out, src);
        }
    } else if scale < dlen {
        let split = dstart.saturating_add(dlen.saturating_sub(scale));
        if let Some(left) = digits.get(dstart..split) {
            push_slice(buf, &mut out, left);
        }
        push_byte(buf, &mut out, b'.');
        if let Some(right) = digits.get(split..dend) {
            push_slice(buf, &mut out, right);
        }
    } else {
        push_byte(buf, &mut out, b'0');
        push_byte(buf, &mut out, b'.');
        for _ in 0..scale.saturating_sub(dlen) {
            push_byte(buf, &mut out, b'0');
        }
        if let Some(src) = digits.get(dstart..dend) {
            push_slice(buf, &mut out, src);
        }
    }

    buf.get(..out)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .unwrap_or("0")
}

impl<'de> Deserialize<'de> for Decimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        Self::parse(raw.get()).map_err(D::Error::custom)
    }
}

impl RuntimeValue {
    #[doc = " Parse one JSON document exactly: numbers become [`Decimal`]s from their"]
    #[doc = " token text; strings and keys are kept as given."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Invalid JSON (including duplicate keys) or an inexact number."]
    pub fn from_json_text(text: impl AsRef<[u8]>) -> Result<Self, RuntimeValueError> {
        Self::from_canonical_owned(norn_canonical::parse_json_verbatim(text)?)
    }

    #[doc = " Consuming equivalent of [`Self::from_canonical`]: moves keys and string"]
    #[doc = " values out of `value` without cloning."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " A number outside the decimal range."]
    pub fn from_canonical_owned(value: CanonicalJson) -> Result<Self, RuntimeValueError> {
        Ok(match value {
            CanonicalJson::Null => Self::Null,
            CanonicalJson::Bool(flag) => Self::Bool(flag),
            CanonicalJson::Number(text) => {
                Self::Number(Decimal::from_canonical_text(&text, &text)?)
            }
            CanonicalJson::String(text) => Self::String(text),
            CanonicalJson::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(Self::from_canonical_owned(item)?);
                }
                Self::Array(out)
            }
            CanonicalJson::Object(entries) => {
                let mut out = BTreeMap::new();
                for (key, item) in entries {
                    out.insert(key, Self::from_canonical_owned(item)?);
                }
                Self::Object(out)
            }
        })
    }

    #[doc = " The runtime value of a parsed Norn1 value (whose numbers are exact"]
    #[doc = " decimal strings)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " A number outside the decimal range."]
    pub fn from_canonical(value: &CanonicalJson) -> Result<Self, RuntimeValueError> {
        Ok(match value {
            CanonicalJson::Null => Self::Null,
            CanonicalJson::Bool(flag) => Self::Bool(*flag),
            CanonicalJson::Number(text) => Self::Number(Decimal::from_canonical_text(text, text)?),
            CanonicalJson::String(text) => Self::String(text.clone()),
            CanonicalJson::Array(items) => Self::Array(
                items
                    .iter()
                    .map(Self::from_canonical)
                    .collect::<Result<_, _>>()?,
            ),
            CanonicalJson::Object(entries) => Self::Object(
                entries
                    .iter()
                    .map(|(key, item)| Ok((key.clone(), Self::from_canonical(item)?)))
                    .collect::<Result<_, RuntimeValueError>>()?,
            ),
        })
    }

    #[doc = " The value as a Norn1 value (numbers as canonical decimal strings)."]
    #[must_use]
    pub fn to_canonical(&self) -> CanonicalJson {
        match self {
            Self::Null => CanonicalJson::Null,
            Self::Bool(flag) => CanonicalJson::Bool(*flag),
            Self::Number(number) => CanonicalJson::Number(number.canonical()),
            Self::String(text) => CanonicalJson::String(text.clone()),
            Self::Array(items) => {
                CanonicalJson::Array(items.iter().map(Self::to_canonical).collect())
            }
            Self::Object(entries) => CanonicalJson::Object(
                entries
                    .iter()
                    .map(|(key, item)| (key.clone(), item.to_canonical()))
                    .collect(),
            ),
        }
    }

    #[doc = " Stream this value's Norn1 canonical JSON directly into any"]
    #[doc = " [`CanonicalSink`] without constructing an intermediate [`CanonicalJson`]"]
    #[doc = " tree."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns [`CanonicalJsonError::NestingTooDeep`] or"]
    #[doc = " [`CanonicalJsonError::DuplicateKey`] when keys collide after NFC"]
    #[doc = " normalization."]
    pub fn write_canonical<S: CanonicalSink>(
        &self,
        sink: &mut S,
    ) -> Result<(), CanonicalJsonError> {
        self.write_canonical_depth(sink, 0)
    }

    fn write_canonical_depth<S: CanonicalSink>(
        &self,
        sink: &mut S,
        depth: usize,
    ) -> Result<(), CanonicalJsonError> {
        if depth > MAX_JSON_NESTING_DEPTH {
            return Err(CanonicalJsonError::NestingTooDeep {
                depth,
                limit: MAX_JSON_NESTING_DEPTH,
                offset: 0,
            });
        }
        match self {
            Self::Null => sink.push_str("null"),
            Self::Bool(flag) => sink.push_str(if *flag { "true" } else { "false" }),
            Self::Number(number) => {
                let mut buf = [0_u8; 40];
                sink.push_str(number.format_to_buf(&mut buf));
            }
            Self::String(text) => write_canonical_str(text, sink),
            Self::Array(items) => {
                sink.push_char('[');
                for (idx, item) in items.iter().enumerate() {
                    if idx != 0 {
                        sink.push_char(',');
                    }
                    let child_depth =
                        depth
                            .checked_add(1)
                            .ok_or(CanonicalJsonError::NestingTooDeep {
                                depth,
                                limit: MAX_JSON_NESTING_DEPTH,
                                offset: 0,
                            })?;
                    if child_depth > MAX_JSON_NESTING_DEPTH {
                        return Err(CanonicalJsonError::NestingTooDeep {
                            depth: child_depth,
                            limit: MAX_JSON_NESTING_DEPTH,
                            offset: 0,
                        });
                    }
                    item.write_canonical_depth(sink, child_depth)?;
                }
                sink.push_char(']');
            }
            Self::Object(entries) => {
                let all_nfc = entries.keys().all(|key| is_nfc_str(key));
                sink.push_char('{');
                if all_nfc {
                    for (idx, (key, item)) in entries.iter().enumerate() {
                        if idx != 0 {
                            sink.push_char(',');
                        }
                        write_canonical_str_raw(key, sink);
                        sink.push_char(':');
                        let child_depth =
                            depth
                                .checked_add(1)
                                .ok_or(CanonicalJsonError::NestingTooDeep {
                                    depth,
                                    limit: MAX_JSON_NESTING_DEPTH,
                                    offset: 0,
                                })?;
                        if child_depth > MAX_JSON_NESTING_DEPTH {
                            return Err(CanonicalJsonError::NestingTooDeep {
                                depth: child_depth,
                                limit: MAX_JSON_NESTING_DEPTH,
                                offset: 0,
                            });
                        }
                        item.write_canonical_depth(sink, child_depth)?;
                    }
                    sink.push_char('}');
                    return Ok(());
                }
                let mut normalized = Vec::with_capacity(entries.len());
                for (key, item) in entries {
                    normalized.push((nfc_cow(key), item));
                }
                normalized.sort_unstable_by(|left, right| left.0.cmp(&right.0));
                for pair in normalized.windows(2) {
                    if let [left, right] = pair
                        && left.0 == right.0
                    {
                        return Err(CanonicalJsonError::DuplicateKey {
                            key: left.0.to_string(),
                            offset: 0,
                        });
                    }
                }
                for (idx, (key, item)) in normalized.into_iter().enumerate() {
                    if idx != 0 {
                        sink.push_char(',');
                    }
                    write_canonical_str_raw(&key, sink);
                    sink.push_char(':');
                    let child_depth =
                        depth
                            .checked_add(1)
                            .ok_or(CanonicalJsonError::NestingTooDeep {
                                depth,
                                limit: MAX_JSON_NESTING_DEPTH,
                                offset: 0,
                            })?;
                    if child_depth > MAX_JSON_NESTING_DEPTH {
                        return Err(CanonicalJsonError::NestingTooDeep {
                            depth: child_depth,
                            limit: MAX_JSON_NESTING_DEPTH,
                            offset: 0,
                        });
                    }
                    item.write_canonical_depth(sink, child_depth)?;
                }
                sink.push_char('}');
            }
        }
        Ok(())
    }

    #[doc = " Exact UTF-8 byte length of [`Self::canonical_json`], counted directly"]
    #[doc = " with zero intermediate tree or output buffer allocation."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Keys that collide after NFC normalization or nesting depth overflow."]
    pub fn canonical_byte_len(&self) -> Result<usize, RuntimeValueError> {
        let mut counter = ByteCounter::new();
        self.write_canonical(&mut counter)?;
        Ok(counter.finish()?)
    }

    #[doc = " Norn1 canonical JSON bytes of the value: the bytes a runtime value is"]
    #[doc = " hashed over."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Keys that collide after NFC normalization."]
    pub fn canonical_json(&self) -> Result<Vec<u8>, RuntimeValueError> {
        let mut output = String::new();
        self.write_canonical(&mut output)?;
        Ok(output.into_bytes())
    }

    #[doc = " The runtime value of a definition-IR value. IR numbers are `f64`;"]
    #[doc = " each is read from its shortest round-trip text. Definition defaults"]
    #[doc = " that must be exact are parsed from their source text at admission"]
    #[doc = " instead."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " A non-finite or out-of-range number."]
    pub fn from_ir(value: &JsonValue) -> Result<Self, RuntimeValueError> {
        Ok(match value {
            JsonValue::Null => Self::Null,
            JsonValue::Bool(flag) => Self::Bool(*flag),
            JsonValue::Number(number) => Self::Number(Decimal::from_f64_shortest(*number)?),
            JsonValue::String(text) => Self::String(text.clone()),
            JsonValue::Array(items) => {
                Self::Array(items.iter().map(Self::from_ir).collect::<Result<_, _>>()?)
            }
            JsonValue::Object(entries) => Self::Object(
                entries
                    .iter()
                    .map(|(key, item)| Ok((key.clone(), Self::from_ir(item)?)))
                    .collect::<Result<_, RuntimeValueError>>()?,
            ),
        })
    }

    #[doc = " The decimal, if this is a number."]
    #[must_use]
    pub const fn as_decimal(&self) -> Option<&Decimal> {
        match self {
            Self::Number(number) => Some(number),
            Self::Null | Self::Bool(_) | Self::String(_) | Self::Array(_) | Self::Object(_) => None,
        }
    }

    #[doc = " The text, if this is a string."]
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::Array(_) | Self::Object(_) => None,
        }
    }

    #[doc = " Whether this is `null`."]
    #[must_use]
    pub const fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    #[doc = " The flag, if this is a boolean."]
    #[must_use]
    pub const fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(flag) => Some(*flag),
            Self::Null | Self::Number(_) | Self::String(_) | Self::Array(_) | Self::Object(_) => {
                None
            }
        }
    }

    #[doc = " The integer, if this is a number that is an integer in `i64` range."]
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        self.as_decimal().and_then(Decimal::to_i64)
    }

    #[doc = " The entries, if this is an object."]
    #[must_use]
    pub const fn as_object(&self) -> Option<&RuntimeObject> {
        match self {
            Self::Object(entries) => Some(entries),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) | Self::Array(_) => None,
        }
    }

    #[doc = " The entries, mutably, if this is an object."]
    pub const fn as_object_mut(&mut self) -> Option<&mut RuntimeObject> {
        match self {
            Self::Object(entries) => Some(entries),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) | Self::Array(_) => None,
        }
    }

    #[doc = " The items, if this is an array."]
    #[must_use]
    pub const fn as_array(&self) -> Option<&Vec<Self>> {
        match self {
            Self::Array(items) => Some(items),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) | Self::Object(_) => {
                None
            }
        }
    }

    #[doc = " Member `key`, if this is an object that has it."]
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Self> {
        self.as_object().and_then(|entries| entries.get(key))
    }

    #[doc = " The value at a JSON Pointer (RFC 6901: `/a/0/b`, `~1` for `/`, `~0`"]
    #[doc = " for `~`); `\"\"` is the value itself."]
    #[must_use]
    pub fn pointer(&self, pointer: &str) -> Option<&Self> {
        if pointer.is_empty() {
            return Some(self);
        }
        let path = pointer.strip_prefix('/')?;
        path.split('/').try_fold(self, |value, token| {
            let decoded: Cow<'_, str> = if token.contains('~') {
                Cow::Owned(token.replace("~1", "/").replace("~0", "~"))
            } else {
                Cow::Borrowed(token)
            };
            match value {
                Self::Object(entries) => entries.get(decoded.as_ref()),
                Self::Array(items) => {
                    array_index(decoded.as_ref()).and_then(|index| items.get(index))
                }
                Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) => None,
            }
        })
    }

    #[doc = " The runtime value of an in-memory `serde_json::Value` (for example a"]
    #[doc = " `json!` literal): integers exactly, other numbers by `serde_json`'s"]
    #[doc = " own text. A construction convenience, not an ingress path."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " A number outside the decimal range."]
    pub fn from_json(value: serde_json::Value) -> Result<Self, RuntimeValueError> {
        serde_json::from_value(value).map_err(|error| RuntimeValueError::InvalidJson {
            message: error.to_string(),
        })
    }
}

#[doc = " An RFC 6901 array index: `0` or ASCII digits without a leading zero, so"]
#[doc = " `01`, `+1` and `-1` select nothing (they still name object members)."]
fn array_index(token: &str) -> Option<usize> {
    let canonical = token.bytes().all(|byte| byte.is_ascii_digit())
        && (token == "0" || !token.starts_with('0'));
    if canonical { token.parse().ok() } else { None }
}

impl From<Decimal> for RuntimeValue {
    fn from(value: Decimal) -> Self {
        Self::Number(value)
    }
}

impl From<i64> for RuntimeValue {
    fn from(value: i64) -> Self {
        Self::Number(Decimal::from(value))
    }
}

impl From<bool> for RuntimeValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<&str> for RuntimeValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl From<String> for RuntimeValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl Serialize for RuntimeValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(flag) => serializer.serialize_bool(*flag),
            Self::Number(number) => number.serialize(serializer),
            Self::String(text) => serializer.serialize_str(text),
            Self::Array(items) => items.serialize(serializer),
            Self::Object(entries) => entries.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for RuntimeValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        Self::from_json_text(raw.get()).map_err(D::Error::custom)
    }
}

impl JsonSchema for Decimal {
    fn schema_name() -> Cow<'static, str> {
        "Decimal".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        schemars::json_schema!({ "type": "number" })
    }
}

#[doc = " Runtime JSON preserves exact numeric tokens. A binary-number schema would"]
#[doc = " invite a lossy SDK conversion, so clients must decode this opaque JSON value"]
#[doc = " from retained source text with an exact-number parser."]
impl JsonSchema for RuntimeValue {
    fn schema_name() -> Cow<'static, str> {
        "RuntimeValue".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        schemars::json_schema!({
            "description": "Exact JSON value. Number tokens retain decimal precision and are not binary64 values. Preserve source text or use an exact-decimal JSON parser; JavaScript JSON.parse may lose precision."
        })
    }
}

#[doc = " Decode typed data from a runtime value, exactly: through the value's"]
#[doc = " exact JSON text, so decimals reach the typed data's own decoders (and the"]
#[doc = " exact [`RuntimeValue`] fields inside it) without passing through `f64`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " The data does not decode (the message names the reason)."]
pub fn decode<T: DeserializeOwned>(value: &RuntimeValue) -> Result<T, String> {
    let text = serde_json::to_string(value).map_err(|error| error.to_string())?;
    serde_json::from_str(&text).map_err(|error| error.to_string())
}

#[doc = " Encode typed data as a runtime value, exactly (the inverse of [`decode`])."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " The data does not serialize, or holds a number outside the decimal range."]
pub fn encode<T: Serialize + ?Sized>(value: &T) -> Result<RuntimeValue, String> {
    let text = serde_json::to_string(value).map_err(|error| error.to_string())?;
    RuntimeValue::from_json_text(text).map_err(|error| error.to_string())
}

#[doc = " A member of a decoded record that may be absent or present (including"]
#[doc = " present as `null`): `#[serde(default)]` gives [`Self::Absent`] for a"]
#[doc = " missing member, and a present one decodes as a [`RuntimeValue`]."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Member {
    #[doc = " The member is not in the record."]
    #[default]
    Absent,
    #[doc = " The member's value."]
    Present(RuntimeValue),
}

impl<'de> Deserialize<'de> for Member {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        RuntimeValue::deserialize(deserializer).map(Self::Present)
    }
}

#[doc = " Exact conversion of plain data to a [`RuntimeValue`], for building runtime"]
#[doc = " records in code ([`crate::runtime_object!`]) without going through"]
#[doc = " `serde_json`'s binary numbers."]
pub trait ToRuntime {
    #[doc = " The value as an exact runtime value."]
    fn to_runtime(&self) -> RuntimeValue;
}

impl ToRuntime for RuntimeValue {
    fn to_runtime(&self) -> RuntimeValue {
        self.clone()
    }
}

impl ToRuntime for RuntimeObject {
    fn to_runtime(&self) -> RuntimeValue {
        RuntimeValue::Object(self.clone())
    }
}

impl ToRuntime for Decimal {
    fn to_runtime(&self) -> RuntimeValue {
        RuntimeValue::Number(*self)
    }
}

impl ToRuntime for str {
    fn to_runtime(&self) -> RuntimeValue {
        RuntimeValue::String(self.to_owned())
    }
}

impl ToRuntime for String {
    fn to_runtime(&self) -> RuntimeValue {
        RuntimeValue::String(self.clone())
    }
}

impl ToRuntime for bool {
    fn to_runtime(&self) -> RuntimeValue {
        RuntimeValue::Bool(*self)
    }
}

impl ToRuntime for i64 {
    fn to_runtime(&self) -> RuntimeValue {
        RuntimeValue::Number(Decimal::from(*self))
    }
}

impl ToRuntime for u64 {
    fn to_runtime(&self) -> RuntimeValue {
        RuntimeValue::Number(Decimal::from(*self))
    }
}

impl ToRuntime for u32 {
    fn to_runtime(&self) -> RuntimeValue {
        RuntimeValue::Number(Decimal::from(*self))
    }
}

impl ToRuntime for usize {
    fn to_runtime(&self) -> RuntimeValue {
        u64::try_from(*self).map_or(RuntimeValue::Null, |value| value.to_runtime())
    }
}

impl<T: ToRuntime + ?Sized> ToRuntime for &T {
    fn to_runtime(&self) -> RuntimeValue {
        (**self).to_runtime()
    }
}

impl<T: ToRuntime> ToRuntime for Option<T> {
    fn to_runtime(&self) -> RuntimeValue {
        self.as_ref()
            .map_or(RuntimeValue::Null, ToRuntime::to_runtime)
    }
}

impl<T: ToRuntime> ToRuntime for [T] {
    fn to_runtime(&self) -> RuntimeValue {
        RuntimeValue::Array(self.iter().map(ToRuntime::to_runtime).collect())
    }
}

impl<T: ToRuntime> ToRuntime for Vec<T> {
    fn to_runtime(&self) -> RuntimeValue {
        self.as_slice().to_runtime()
    }
}

#[doc = " A runtime object from `key => value` pairs, each value converted exactly"]
#[doc = " with [`runtime::ToRuntime`](crate::runtime::ToRuntime): the exact"]
#[doc = " counterpart of `serde_json::json!({...})` for runtime records."]
#[doc = ""]
#[doc = " ```"]
#[doc = " use norn_ir::runtime_object;"]
#[doc = " let seq: u64 = 7;"]
#[doc = " let record = runtime_object! { \"type\" => \"timer.fired\", \"seq\" => seq };"]
#[doc = " assert_eq!(record.get(\"seq\").and_then(norn_ir::RuntimeValue::as_i64), Some(7));"]
#[doc = " ```"]
#[macro_export]
macro_rules! runtime_object {
    ($($key:expr => $value:expr),* $(,)?) => {
        $crate::RuntimeValue::Object($crate::RuntimeObject::from([
            $((::std::string::String::from($key), $crate::runtime::ToRuntime::to_runtime(&$value))),*
        ]))
    };
}
