#![doc = " Representation-independent JSON number semantics."]
#![doc = ""]
#![doc = " `serde_json` stores a [`serde_json::Number`] differently depending on a"]
#![doc = " Cargo feature that any crate in the build graph can switch on:"]
#![doc = ""]
#![doc = " - by default a number is eagerly parsed into `u64`, `i64`, or `f64`, and"]
#![doc = "   re-serialized from that binary value (`1.50` becomes `1.5`, `1e2`"]
#![doc = "   becomes `100.0`);"]
#![doc = " - with `arbitrary_precision` the source literal is kept verbatim, the"]
#![doc = "   `as_*` accessors parse it on demand, and self-describing deserialization"]
#![doc = "   (`deserialize_any`, `#[serde(untagged)]`, `#[serde(flatten)]`) sees a"]
#![doc = "   private single-entry map instead of a number."]
#![doc = ""]
#![doc = " Resolver-v2 feature unification means kernel crates cannot choose which of"]
#![doc = " the two they get. [`JsonNumber`] classifies a number from its JSON literal"]
#![doc = " alone, with the default-profile rules, so every kernel gate, conversion,"]
#![doc = " and Legacy0 hash gives the same answer under either feature set. The"]
#![doc = " binary value comes from `serde_json`'s own primitive `f64` parser, which"]
#![doc = " is compiled identically in both profiles, so it reproduces the historical"]
#![doc = " default-profile value bit for bit (Legacy0 identities stay verifiable)."]
#![doc = ""]
#![doc = " Known residual: under `arbitrary_precision` `serde_json` reserves the"]
#![doc = " object key `$serde_json::private::Number`, so a literal object with only"]
#![doc = " that key decodes as a number. No Norn payload uses that key; exact-decimal"]
#![doc = " ingress removes the dependence altogether."]
#![doc = ""]
#![doc = " This is a tolerance layer for the existing binary `f64`/`u64`/`i64` wire"]
#![doc = " types. The exact-decimal direction ( section 2,"]
#![doc = " ) is served by the Norn1 profile's exact decimal strings, which never"]
#![doc = " pass through `serde_json` numbers."]

use crate::CanonicalJsonError;

#[doc = " The default-profile class of a JSON number."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonNumberKind {
    #[doc = " An integer literal without fraction or exponent in `0..=u64::MAX`."]
    NonNegativeInteger(u64),
    #[doc = " A negative, non-zero integer literal without fraction or exponent in"]
    #[doc = " `i64::MIN..0`."]
    NegativeInteger(i64),
    #[doc = " Every other finite number."]
    Float,
}

#[doc = " A JSON number classified by the `serde_json` default-profile rules, with"]
#[doc = " its binary64 value exactly as the historical default profile parses it."]
#[doc = ""]
#[doc = " One deliberate deviation: every negative-zero value (`-0`, `-0.0`, `-0e5`,"]
#[doc = " and literals such as `-1e-999` that underflow to `-0.0`)"]
#[doc = " collapses to the integer `0`. Under `arbitrary_precision` `serde_json`"]
#[doc = " eagerly parses the integer literal `-0` as `0` while keeping `-0.0`"]
#[doc = " verbatim; the default profile parses both as `-0.0`. Only collapsing all"]
#[doc = " of them to `0` gives one answer under both profiles, and it matches Norn1,"]
#[doc = " which already canonicalizes negative zero to `0`."]
#[doc = ""]
#[doc = " Compatibility note: this changes Legacy0 bytes for negative-zero inputs"]
#[doc = " (`-0.0` used to render as `-0.0`). No tracked fixture contains one, but an"]
#[doc = " external, pre-existing Legacy0 artifact with a negative zero would no"]
#[doc = " longer re-hash to its stored identity and needs compatibility handling:"]
#[doc = " verify the stored hash against the pre-rendering before re-verifying."]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JsonNumber {
    kind: JsonNumberKind,
    value: f64,
}

impl JsonNumber {
    #[doc = " Classify one JSON number literal."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns [`CanonicalJsonError::InvalidDecimal`] when `literal` is not a"]
    #[doc = " JSON number and [`CanonicalJsonError::NumberTooLarge`] when it"]
    #[doc = " overflows binary64."]
    pub fn parse_literal(literal: &str) -> Result<Self, CanonicalJsonError> {
        let is_integer_literal =
            json_number_shape(literal).ok_or_else(|| CanonicalJsonError::InvalidDecimal {
                value: literal.to_owned(),
                offset: 0,
            })?;
        let value = serde_json::from_str::<f64>(literal)
            .ok()
            .filter(|value| value.is_finite())
            .ok_or_else(|| CanonicalJsonError::NumberTooLarge {
                value: literal.to_owned(),
                offset: 0,
            })?;
        if is_integer_literal {
            if let Ok(integer) = literal.parse::<u64>() {
                return Ok(Self {
                    kind: JsonNumberKind::NonNegativeInteger(integer),
                    value,
                });
            }
            if let Ok(integer) = literal.parse::<i64>() {
                if integer == 0 {
                    return Ok(Self::from_non_negative(0));
                }
                return Ok(Self {
                    kind: JsonNumberKind::NegativeInteger(integer),
                    value,
                });
            }
        }
        Ok(Self::from_float(value))
    }

    #[doc = " Classify a [`serde_json::Number`] that was **constructed in memory**"]
    #[doc = " (`Number::from`, `Number::from_f64`, `json!`, `to_value`), with the"]
    #[doc = " same bits under both `serde_json` profiles."]
    #[doc = ""]
    #[doc = " The stored value is taken as is: `as_u64`/`as_i64`/`as_f64` read the"]
    #[doc = " binary value in the default profile and parse the shortest-round-trip"]
    #[doc = " rendering exactly (Rust's correctly rounded parser) under"]
    #[doc = " `arbitrary_precision`. Use [`JsonNumber::from_parsed_serde`] for"]
    #[doc = " numbers that `serde_json` parsed from JSON text."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns [`CanonicalJsonError::NumberTooLarge`] when the number is not a"]
    #[doc = " finite binary64 value."]
    pub fn from_serde(number: &serde_json::Number) -> Result<Self, CanonicalJsonError> {
        if let Some(value) = number.as_u64() {
            return Ok(Self::from_non_negative(value));
        }
        if let Some(value) = number.as_i64() {
            return Ok(Self::from_negative(value));
        }
        number
            .as_f64()
            .filter(|value| value.is_finite())
            .map(Self::from_float)
            .ok_or_else(|| CanonicalJsonError::NumberTooLarge {
                value: number.to_string(),
                offset: 0,
            })
    }

    #[doc = " Classify a [`serde_json::Number`] that `serde_json` **parsed from JSON"]
    #[doc = " text** (bytes or a string, including through a deserializer), with the"]
    #[doc = " value the historical default profile's parser produces under both"]
    #[doc = " profiles."]
    #[doc = ""]
    #[doc = " In the default profile the number was already parsed once and its"]
    #[doc = " stored value is used. Under `arbitrary_precision` it is still the"]
    #[doc = " source literal, which is parsed exactly once with `serde_json`'s own"]
    #[doc = " primitive `f64` parser (compiled identically in both profiles)."]
    #[doc = ""]
    #[doc = " Do not use this for numbers constructed in memory: under"]
    #[doc = " `arbitrary_precision` their rendering would be re-parsed with the"]
    #[doc = " historical parser, which can move a near-halfway value by one bit"]
    #[doc = " (for example `Number::from_f64(9.1417e60)`). Use"]
    #[doc = " [`JsonNumber::from_serde`] for those."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns the same errors as [`JsonNumber::parse_literal`]."]
    pub fn from_parsed_serde(number: &serde_json::Number) -> Result<Self, CanonicalJsonError> {
        if serde_json_keeps_literals() {
            Self::parse_literal(number.to_string().as_str())
        } else {
            Self::from_serde(number)
        }
    }

    fn from_non_negative(value: u64) -> Self {
        Self {
            kind: JsonNumberKind::NonNegativeInteger(value),
            value: u64_as_f64(value),
        }
    }

    fn from_i64(value: i64) -> Self {
        match u64::try_from(value) {
            Ok(value) => Self::from_non_negative(value),
            Err(_) => Self::from_negative(value),
        }
    }

    fn from_negative(value: i64) -> Self {
        if value == 0 {
            return Self::from_non_negative(0);
        }
        Self {
            kind: JsonNumberKind::NegativeInteger(value),
            value: i64_as_f64(value),
        }
    }

    fn from_float(value: f64) -> Self {
        if value == 0.0 && value.is_sign_negative() {
            Self::from_non_negative(0)
        } else {
            Self {
                kind: JsonNumberKind::Float,
                value,
            }
        }
    }

    #[doc = " Return the default-profile class."]
    #[must_use]
    pub const fn kind(self) -> JsonNumberKind {
        self.kind
    }

    #[doc = " Return the binary64 value."]
    #[must_use]
    pub const fn as_f64(self) -> f64 {
        self.value
    }

    #[doc = " Whether the literal was an integer admitted as `u64` or `i64`."]
    #[must_use]
    pub const fn is_integer(self) -> bool {
        !matches!(self.kind, JsonNumberKind::Float)
    }

    #[doc = " Rebuild the `serde_json` number the default profile would have parsed."]
    #[doc = ""]
    #[doc = " Serializing the result gives the same bytes under both feature sets."]
    #[must_use]
    pub fn to_serde(self) -> serde_json::Number {
        match self.kind {
            JsonNumberKind::NonNegativeInteger(value) => serde_json::Number::from(value),
            JsonNumberKind::NegativeInteger(value) => serde_json::Number::from(value),
            JsonNumberKind::Float => serde_json::Number::from_f64(self.value)
                .unwrap_or_else(|| serde_json::Number::from(0_u8)),
        }
    }
}

#[doc = " Whether `serde_json` keeps number literals verbatim, i.e. whether"]
#[doc = " `arbitrary_precision` is enabled somewhere in the build graph. Probed once"]
#[doc = " at runtime because a dependency's features are not visible to `cfg!`."]
fn serde_json_keeps_literals() -> bool {
    static KEEPS_LITERALS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *KEEPS_LITERALS.get_or_init(|| {
        serde_json::from_str::<serde_json::Number>("1.50")
            .is_ok_and(|number| number.to_string() == "1.50")
    })
}

fn u64_as_f64(value: u64) -> f64 {
    if let Ok(small) = u32::try_from(value) {
        return f64::from(small);
    }
    integer_as_f64_display(value)
}

fn i64_as_f64(value: i64) -> f64 {
    if let Ok(small) = i32::try_from(value) {
        return f64::from(small);
    }
    integer_as_f64_display(value)
}

#[doc = " Binary64 value of an integer outside `u32`/`i32` via `serde_json`'s"]
#[doc = " primitive parser over a stack buffer (zero heap allocation, bit-identical"]
#[doc = " to the historical default profile)."]
fn integer_as_f64_display(value: impl std::fmt::Display) -> f64 {
    let mut buf = [0_u8; 24];
    let mut cursor = std::io::Cursor::new(buf.as_mut_slice());
    if std::io::Write::write_fmt(&mut cursor, format_args!("{value}")).is_err() {
        return 0.0;
    }
    let len = usize::try_from(cursor.position()).unwrap_or(0);
    buf.get(..len)
        .and_then(|bytes| serde_json::from_slice::<f64>(bytes).ok())
        .unwrap_or(0.0)
}

#[doc = " Validate the RFC 8259 number grammar. Returns `Some(true)` for an integer"]
#[doc = " literal (no fraction, no exponent), `Some(false)` for any other valid"]
#[doc = " number, and `None` for invalid input."]
fn json_number_shape(literal: &str) -> Option<bool> {
    let mut bytes = literal.bytes().peekable();
    bytes.next_if_eq(&b'-');
    match bytes.next()? {
        b'0' => {}
        b'1'..=b'9' => while bytes.next_if(u8::is_ascii_digit).is_some() {},
        _ => return None,
    }
    let mut is_integer = true;
    if bytes.next_if_eq(&b'.').is_some() {
        is_integer = false;
        bytes.next_if(u8::is_ascii_digit)?;
        while bytes.next_if(u8::is_ascii_digit).is_some() {}
    }
    if bytes.next_if(|byte| matches!(byte, b'e' | b'E')).is_some() {
        is_integer = false;
        bytes.next_if(|byte| matches!(byte, b'+' | b'-'));
        bytes.next_if(u8::is_ascii_digit)?;
        while bytes.next_if(u8::is_ascii_digit).is_some() {}
    }
    bytes.next().is_none().then_some(is_integer)
}

#[doc = " A caller-owned JSON tree that [`deserialize_json_tree`] can build."]
#[doc = ""]
#[doc = " This lets crates without a `serde_json` dependency (for example"]
#[doc = " `norn-ir`) decode generic JSON with the representation-independent"]
#[doc = " number rule instead of a derived `#[serde(untagged)]` visitor, which sees"]
#[doc = " numbers as a private map under `serde_json/arbitrary_precision`."]
pub trait JsonTree: Sized {
    #[doc = " Build `null`."]
    fn null() -> Self;
    #[doc = " Build a boolean."]
    fn boolean(value: bool) -> Self;
    #[doc = " Build a number."]
    fn number(value: JsonNumber) -> Self;
    #[doc = " Build a string."]
    fn string(value: String) -> Self;
    #[doc = " Build an array."]
    fn array(values: Vec<Self>) -> Self;
    #[doc = " Build an object from its entries. With duplicate keys the last entry"]
    #[doc = " wins, as in `serde_json`."]
    fn object(entries: Vec<(String, Self)>) -> Self;
}

#[doc = " Deserialize self-describing JSON input into a [`JsonTree`] with the same"]
#[doc = " numbers whether or not `serde_json/arbitrary_precision` is enabled."]
#[doc = ""]
#[doc = " Numbers keep the origin `serde_json` reports for them:"]
#[doc = ""]
#[doc = " - `visit_u64`/`visit_i64`/`visit_f64`: a binary value (every number in"]
#[doc = "   the default profile; integers and in-memory `Value` numbers under"]
#[doc = "   `arbitrary_precision`, whose `Number::deserialize_any` visits `f64` for"]
#[doc = "   a shortest-round-trip rendering). The stored bits are kept."]
#[doc = " - the private number map, which `arbitrary_precision` uses only for a"]
#[doc = "   source literal it has not parsed (JSON text, or a `Value` still holding"]
#[doc = "   such a literal). The literal is parsed once, as the historical default"]
#[doc = "   profile parses text ([`JsonNumber::parse_literal`])."]
#[doc = ""]
#[doc = " So JSON text decodes like the default profile's text parse and an"]
#[doc = " in-memory `Value` (`serde_json::from_value`) keeps its constructed bits."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns the deserializer's error for malformed input, or a custom error"]
#[doc = " for a number that overflows binary64."]
pub fn deserialize_json_tree<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: JsonTree,
{
    deserialize_json_tree_at(deserializer, 0)
}

fn deserialize_json_tree_at<'de, D, T>(deserializer: D, depth: usize) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: JsonTree,
{
    if depth > crate::MAX_JSON_NESTING_DEPTH {
        return Err(serde::de::Error::custom(
            CanonicalJsonError::NestingTooDeep {
                depth,
                limit: crate::MAX_JSON_NESTING_DEPTH,
                offset: 0,
            },
        ));
    }
    deserializer.deserialize_any(JsonTreeVisitor {
        depth,
        marker: std::marker::PhantomData,
    })
}

#[doc = " The map key `serde_json` uses for an unparsed number literal under"]
#[doc = " `arbitrary_precision` (`serde_json::number::TOKEN`, not exported). It is"]
#[doc = " honoured only when that feature is actually on, so in the default profile"]
#[doc = " an object with this key stays an object; `tests::private_number_token_matches`"]
#[doc = " pins it against the running `serde_json`."]
const SERDE_JSON_NUMBER_TOKEN: &str = "$serde_json::private::Number";

struct JsonTreeVisitor<T> {
    depth: usize,
    marker: std::marker::PhantomData<T>,
}

impl<'de, T: JsonTree> serde::de::Visitor<'de> for JsonTreeVisitor<T> {
    type Value = T;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<T, E> {
        Ok(T::null())
    }

    fn visit_none<E: serde::de::Error>(self) -> Result<T, E> {
        Ok(T::null())
    }

    fn visit_some<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<T, D::Error> {
        deserialize_json_tree_at(deserializer, self.depth)
    }

    fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<T, E> {
        Ok(T::boolean(value))
    }

    fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<T, E> {
        Ok(T::number(JsonNumber::from_non_negative(value)))
    }

    fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<T, E> {
        Ok(T::number(JsonNumber::from_i64(value)))
    }

    fn visit_u128<E: serde::de::Error>(self, value: u128) -> Result<T, E> {
        let mut buf = [0_u8; 40];
        JsonNumber::parse_literal(crate::direct::format_u128(value, &mut buf))
            .map(T::number)
            .map_err(E::custom)
    }

    fn visit_i128<E: serde::de::Error>(self, value: i128) -> Result<T, E> {
        let mut buf = [0_u8; 40];
        JsonNumber::parse_literal(crate::direct::format_i128(value, &mut buf))
            .map(T::number)
            .map_err(E::custom)
    }

    fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<T, E> {
        if value.is_finite() {
            Ok(T::number(JsonNumber::from_float(value)))
        } else {
            Err(E::custom(CanonicalJsonError::NonFiniteNumber {
                value: value.to_string(),
                offset: 0,
            }))
        }
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<T, E> {
        Ok(T::string(value.to_owned()))
    }

    fn visit_string<E: serde::de::Error>(self, value: String) -> Result<T, E> {
        Ok(T::string(value))
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut access: A) -> Result<T, A::Error> {
        let mut values = Vec::new();
        let next = self.depth.saturating_add(1);
        while let Some(value) = access.next_element_seed(JsonTreeSeed::<T> {
            depth: next,
            marker: std::marker::PhantomData,
        })? {
            values.push(value);
        }
        Ok(T::array(values))
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut access: A) -> Result<T, A::Error> {
        let mut entries = Vec::new();
        let next = self.depth.saturating_add(1);
        while let Some(key) = access.next_key::<String>()? {
            if entries.is_empty() && key == SERDE_JSON_NUMBER_TOKEN && serde_json_keeps_literals() {
                let literal = access.next_value::<String>()?;
                if access.next_key::<String>()?.is_some() {
                    return Err(serde::de::Error::custom(
                        "serde_json number literal map has extra entries",
                    ));
                }
                return JsonNumber::parse_literal(literal.as_str())
                    .map(T::number)
                    .map_err(serde::de::Error::custom);
            }
            let value = access.next_value_seed(JsonTreeSeed::<T> {
                depth: next,
                marker: std::marker::PhantomData,
            })?;
            entries.push((key, value));
        }
        Ok(T::object(entries))
    }
}

struct JsonTreeSeed<T> {
    depth: usize,
    marker: std::marker::PhantomData<T>,
}

impl<'de, T: JsonTree> serde::de::DeserializeSeed<'de> for JsonTreeSeed<T> {
    type Value = T;

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<T, D::Error> {
        deserialize_json_tree_at(deserializer, self.depth)
    }
}

#[doc = " Convert an **in-memory** `serde_json::Value` (built with `json!`,"]
#[doc = " `to_value`, `Number::from_f64`, ...) into a [`JsonTree`], keeping every"]
#[doc = " number's stored value ([`JsonNumber::from_serde`]) under both"]
#[doc = " `serde_json` profiles. Use [`deserialize_json_tree`] for JSON text."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`CanonicalJsonError::NumberTooLarge`] for a number that is not a"]
#[doc = " finite binary64 value, or [`CanonicalJsonError::NestingTooDeep`] if nesting"]
#[doc = " exceeds [`crate::MAX_JSON_NESTING_DEPTH`]."]
pub fn json_tree_from_value<T: JsonTree>(
    value: serde_json::Value,
) -> Result<T, CanonicalJsonError> {
    json_tree_from(value, NumberOrigin::Constructed, 0)
}

#[doc = " Where the numbers of a `serde_json` value came from; see"]
#[doc = " [`JsonNumber::from_serde`] and [`JsonNumber::from_parsed_serde`]."]
#[derive(Clone, Copy)]
pub(crate) enum NumberOrigin {
    #[doc = " Parsed from JSON text."]
    Parsed,
    #[doc = " Built in memory."]
    Constructed,
}

impl NumberOrigin {
    pub(crate) fn classify(
        self,
        number: &serde_json::Number,
    ) -> Result<JsonNumber, CanonicalJsonError> {
        match self {
            Self::Parsed => JsonNumber::from_parsed_serde(number),
            Self::Constructed => JsonNumber::from_serde(number),
        }
    }
}

fn json_tree_from<T: JsonTree>(
    value: serde_json::Value,
    origin: NumberOrigin,
    depth: usize,
) -> Result<T, CanonicalJsonError> {
    if depth > crate::MAX_JSON_NESTING_DEPTH {
        return Err(CanonicalJsonError::NestingTooDeep {
            depth,
            limit: crate::MAX_JSON_NESTING_DEPTH,
            offset: 0,
        });
    }
    Ok(match value {
        serde_json::Value::Null => T::null(),
        serde_json::Value::Bool(value) => T::boolean(value),
        serde_json::Value::Number(number) => T::number(origin.classify(&number)?),
        serde_json::Value::String(value) => T::string(value),
        serde_json::Value::Array(values) => {
            let child_depth = if values.is_empty() {
                depth
            } else {
                crate::next_depth(depth, 0)?
            };
            T::array(
                values
                    .into_iter()
                    .map(|value| json_tree_from(value, origin, child_depth))
                    .collect::<Result<_, _>>()?,
            )
        }
        serde_json::Value::Object(entries) => {
            let child_depth = if entries.is_empty() {
                depth
            } else {
                crate::next_depth(depth, 0)?
            };
            T::object(
                entries
                    .into_iter()
                    .map(|(key, value)| {
                        json_tree_from(value, origin, child_depth).map(|value| (key, value))
                    })
                    .collect::<Result<_, _>>()?,
            )
        }
    })
}

pub(crate) fn legacy_canonicalize(
    mut value: serde_json::Value,
    origin: NumberOrigin,
) -> Result<Vec<u8>, CanonicalJsonError> {
    prune_legacy_optional_nulls(&mut value);
    let value = sort_legacy_json_value(value, origin, 0)?;
    serde_json::to_vec(&value).map_err(|error| CanonicalJsonError::LegacySerialize {
        message: error.to_string(),
    })
}

fn prune_legacy_optional_nulls(value: &mut serde_json::Value) {
    if let Some(scope) = value
        .get_mut("scope")
        .and_then(serde_json::Value::as_object_mut)
    {
        scope.retain(|_, item| !item.is_null());
    }

    if let Some(provenance) = value
        .get_mut("provenance")
        .and_then(serde_json::Value::as_object_mut)
    {
        provenance.retain(|_, item| !item.is_null());
    }

    if let Some(dependencies) = value
        .get_mut("dependencies")
        .and_then(serde_json::Value::as_array_mut)
    {
        for dependency in dependencies {
            if let Some(dependency) = dependency.as_object_mut() {
                dependency.retain(|_, item| !item.is_null());
            }
        }
    }
}

#[doc = " Sort object keys recursively and rewrite every number to the form the"]
#[doc = " `serde_json` default profile produces, so Legacy0 bytes do not depend on"]
#[doc = " whether `serde_json/arbitrary_precision` is enabled."]
fn sort_legacy_json_value(
    value: serde_json::Value,
    origin: NumberOrigin,
    depth: usize,
) -> Result<serde_json::Value, CanonicalJsonError> {
    if depth > crate::MAX_JSON_NESTING_DEPTH {
        return Err(CanonicalJsonError::NestingTooDeep {
            depth,
            limit: crate::MAX_JSON_NESTING_DEPTH,
            offset: 0,
        });
    }
    Ok(match value {
        serde_json::Value::Array(values) => {
            let child_depth = if values.is_empty() {
                depth
            } else {
                crate::next_depth(depth, 0)?
            };
            serde_json::Value::Array(
                values
                    .into_iter()
                    .map(|value| sort_legacy_json_value(value, origin, child_depth))
                    .collect::<Result<_, _>>()?,
            )
        }
        serde_json::Value::Object(object) => {
            let child_depth = if object.is_empty() {
                depth
            } else {
                crate::next_depth(depth, 0)?
            };
            let mut entries = object
                .into_iter()
                .map(|(key, value)| {
                    sort_legacy_json_value(value, origin, child_depth).map(|value| (key, value))
                })
                .collect::<Result<Vec<_>, _>>()?;
            entries.sort_unstable_by(|left, right| left.0.cmp(&right.0));

            let mut sorted = serde_json::Map::new();
            for (key, value) in entries {
                sorted.insert(key, value);
            }
            serde_json::Value::Object(sorted)
        }
        serde_json::Value::Number(number) => serde_json::Value::Number(
            origin
                .classify(&number)
                .map_err(|error| CanonicalJsonError::LegacyParse {
                    message: error.to_string(),
                })?
                .to_serde(),
        ),
        other @ (serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::String(_)) => other,
    })
}

#[cfg(test)]
mod tests {
    use super::{JsonNumber, JsonNumberKind};

    #[derive(Debug, PartialEq)]
    enum Tree {
        Null,
        Bool(bool),
        Number(u64),
        String(String),
        Array(Vec<Tree>),
        Object(Vec<(String, Tree)>),
    }

    impl super::JsonTree for Tree {
        fn null() -> Self {
            Self::Null
        }
        fn boolean(value: bool) -> Self {
            Self::Bool(value)
        }
        fn number(value: JsonNumber) -> Self {
            Self::Number(value.as_f64().to_bits())
        }
        fn string(value: String) -> Self {
            Self::String(value)
        }
        fn array(values: Vec<Self>) -> Self {
            Self::Array(values)
        }
        fn object(entries: Vec<(String, Self)>) -> Self {
            Self::Object(entries)
        }
    }

    fn bits(text: &str) -> Tree {
        Tree::Number(text.parse::<f64>().expect("float").to_bits())
    }

    #[doc = " review: text keeps the historical default-profile parse, an"]
    #[doc = " in-memory `Value` keeps its constructed bits, under both profiles."]
    #[test]
    fn json_tree_keeps_number_origin_under_both_profiles() {
        crate::check_property(-32_i32..=32, |value| {
            let constructed = serde_json::json!([value,{"nested":f64::from(value)/10.0}]);
            let from_value: Tree =
                super::deserialize_json_tree(constructed.clone()).expect("from value");
            let converted: Tree = super::json_tree_from_value(constructed).expect("converted");
            assert_eq!(from_value, converted);
        });
        let token = r#"{"$serde_json::private::Number":"1"}"#;
        let decoded: Result<Tree, _> =
            super::deserialize_json_tree(&mut serde_json::Deserializer::from_str(token));
        if super::serde_json_keeps_literals() {
            assert_eq!(decoded.expect("literal"), bits("1"));
        } else {
            assert_eq!(
                decoded.expect("object"),
                Tree::Object(vec![(
                    super::SERDE_JSON_NUMBER_TOKEN.to_owned(),
                    Tree::String("1".to_owned())
                )])
            );
        }
    }

    #[test]
    fn classifies_literals_with_default_profile_rules() {
        crate::check_property(-1000_i32..=1000, |n| {
            let signed = n.to_string();
            let kind = if let Ok(u) = u64::try_from(n) {
                JsonNumberKind::NonNegativeInteger(u)
            } else {
                JsonNumberKind::NegativeInteger(i64::from(n))
            };
            let actual = JsonNumber::parse_literal(&signed).expect("integer");
            assert_eq!(actual.kind(), kind);
            assert_eq!(actual.as_f64().to_bits(), f64::from(n).to_bits());
            for suffix in [".0", "e0", "E+0"] {
                let float = JsonNumber::parse_literal(&format!("{n}{suffix}")).expect("float");
                assert_eq!(float.kind(), JsonNumberKind::Float);
                assert_eq!(float.as_f64().to_bits(), actual.as_f64().to_bits());
            }
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn accepts_exactly_the_finite_literals_serde_json_reads() {
        use norn_testkit::hegel::{Hegel, generators as gs};
        let alphabet = ['0', '1', '4', '9', '-', '+', '.', 'e', 'E', ' ', 'x', 'N'];
        Hegel::new(|tc| {
            let picks = tc.draw(gs::vecs(gs::integers::<usize>().max_value(11)).max_size(7));
            let literal: String = picks.into_iter().map(|at| alphabet[at]).collect();
            let finite = serde_json::from_str::<f64>(&literal).is_ok_and(f64::is_finite);
            let expected = finite && !literal.contains(' ');
            assert_eq!(JsonNumber::parse_literal(&literal).is_ok(), expected);
        })
        .run();
    }
}
