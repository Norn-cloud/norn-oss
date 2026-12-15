//! Direct typed Norn1 serialization, stack integer formatting, and streaming
//! SHA-256 hashing.
//!
//! `INGEST-CANONICAL-ONCE-1`: a typed value goes straight to the Norn1
//! representation [`crate::canonical_json_of`] would parse back from its Serde
//! JSON text, without writing or parsing that text. Anything outside the plain
//! JSON shapes declines so the text path remains the single source of refusals.

use std::borrow::Cow;
use std::fmt::{Display, Formatter};

use serde::Serialize;
use serde::ser::{self, Impossible};
use sha2::{Digest, Sha256};

use crate::byte_len::CanonicalSink;
use crate::{
    CanonicalJsonError, JsonValue, MAX_JSON_NESTING_DEPTH, is_nfc, next_depth, nfc_borrowed,
    normalize_number_cow, parse_json_tokens, write_string, write_string_raw,
};

/// `serde_json`'s raw-value token (`serde_json::raw::TOKEN`).
pub(crate) const RAW_VALUE: &str = "$serde_json::private::RawValue";

/// Nesting this deep declines, far inside the parser's own limit, so a depth
/// refusal is always the text path's.
const MAX_DEPTH: usize = 64;

/// Format `value` as canonical base-10 ASCII into a stack `[u8; 40]` buffer
/// with zero heap allocation.
pub(crate) fn format_u128(mut value: u128, buf: &mut [u8; 40]) -> &str {
    let mut pos = buf.len();
    if value == 0 {
        pos = pos.saturating_sub(1);
        if let Some(slot) = buf.get_mut(pos) {
            *slot = b'0';
        }
    } else {
        while value > 0 {
            let rem = value.checked_rem(10).unwrap_or(0);
            value = value.checked_div(10).unwrap_or(0);
            pos = pos.saturating_sub(1);
            if let Some(slot) = buf.get_mut(pos) {
                *slot = b'0'.saturating_add(u8::try_from(rem).unwrap_or(0));
            }
        }
    }
    buf.get(pos..)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .unwrap_or("0")
}

/// Format `value` as canonical base-10 ASCII into a stack `[u8; 40]` buffer
/// with zero heap allocation (`i128::MIN` is 40 bytes).
pub(crate) fn format_i128(value: i128, buf: &mut [u8; 40]) -> &str {
    let negative = value < 0;
    let mut mag = value.unsigned_abs();
    let mut pos = buf.len();
    if mag == 0 {
        pos = pos.saturating_sub(1);
        if let Some(slot) = buf.get_mut(pos) {
            *slot = b'0';
        }
    } else {
        while mag > 0 {
            let rem = mag.checked_rem(10).unwrap_or(0);
            mag = mag.checked_div(10).unwrap_or(0);
            pos = pos.saturating_sub(1);
            if let Some(slot) = buf.get_mut(pos) {
                *slot = b'0'.saturating_add(u8::try_from(rem).unwrap_or(0));
            }
        }
        if negative {
            pos = pos.saturating_sub(1);
            if let Some(slot) = buf.get_mut(pos) {
                *slot = b'-';
            }
        }
    }
    buf.get(pos..)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .unwrap_or("0")
}

/// A [`CanonicalSink`] that streams canonical UTF-8 bytes directly into a
/// [`Sha256`] hasher through a small stack buffer, avoiding any intermediate
/// canonical JSON `String`/`Vec<u8>` allocation.
pub(crate) struct Sha256Sink {
    hasher: Sha256,
    buf: [u8; 256],
    len: usize,
}

impl Sha256Sink {
    pub(crate) fn new(prefix: Option<&[u8]>) -> Self {
        let mut hasher = Sha256::new();
        if let Some(tag) = prefix {
            hasher.update(tag);
        }
        Self {
            hasher,
            buf: [0_u8; 256],
            len: 0,
        }
    }

    fn flush(&mut self) {
        if self.len > 0 {
            if let Some(slice) = self.buf.get(..self.len) {
                self.hasher.update(slice);
            }
            self.len = 0;
        }
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if bytes.len() <= self.buf.len().saturating_sub(self.len) {
            let end = self.len.saturating_add(bytes.len());
            if let Some(dst) = self.buf.get_mut(self.len..end) {
                dst.copy_from_slice(bytes);
                self.len = end;
            }
            return;
        }
        self.flush();
        if bytes.len() >= self.buf.len() {
            self.hasher.update(bytes);
        } else if let Some(dst) = self.buf.get_mut(..bytes.len()) {
            dst.copy_from_slice(bytes);
            self.len = bytes.len();
        }
    }

    pub(crate) fn finish(mut self) -> [u8; 32] {
        self.flush();
        self.hasher.finalize().into()
    }
}

impl CanonicalSink for Sha256Sink {
    fn push_char(&mut self, ch: char) {
        let mut encoded = [0_u8; 4];
        self.push_bytes(ch.encode_utf8(&mut encoded).as_bytes());
    }

    fn push_str(&mut self, text: &str) {
        self.push_bytes(text.as_bytes());
    }

    fn push_unicode_escape(&mut self, ch: char) {
        const HEX: [u8; 16] = *b"0123456789abcdef";
        let code = u32::from(ch);
        let nibble = |shift: u32| -> u8 {
            let shifted = code.checked_shr(shift).unwrap_or(0) & 0xf;
            let idx = usize::try_from(shifted).unwrap_or(0);
            HEX.get(idx).copied().unwrap_or(b'0')
        };
        let escaped = [b'\\', b'u', nibble(12), nibble(8), nibble(4), nibble(0)];
        self.push_bytes(&escaped);
    }
}

/// Typed intermediate value built by [`to_value`] without stringifying Rust
/// integers or allocating static struct field names.
pub(crate) enum DirectValue {
    Null,
    Bool(bool),
    Int(i128),
    Uint(u128),
    Number(String),
    Char(char),
    StaticStr(&'static str),
    String(String),
    Array(Vec<DirectValue>),
    Object(Vec<(Cow<'static, str>, DirectValue)>),
}

/// Serialize a [`DirectValue`] into any [`CanonicalSink`].
pub(crate) fn write_direct_value<S: CanonicalSink>(
    value: &DirectValue,
    output: &mut S,
    depth: usize,
    number_bytes: &mut usize,
) -> std::result::Result<(), CanonicalJsonError> {
    if depth > MAX_JSON_NESTING_DEPTH {
        return Err(CanonicalJsonError::NestingTooDeep {
            depth,
            limit: MAX_JSON_NESTING_DEPTH,
            offset: 0,
        });
    }
    match value {
        DirectValue::Null => output.push_str("null"),
        DirectValue::Bool(flag) => output.push_str(if *flag { "true" } else { "false" }),
        DirectValue::Int(number) => {
            let mut buf = [0_u8; 40];
            output.push_str(format_i128(*number, &mut buf));
        }
        DirectValue::Uint(number) => {
            let mut buf = [0_u8; 40];
            output.push_str(format_u128(*number, &mut buf));
        }
        DirectValue::Number(raw) => {
            let normalized = normalize_number_cow(raw, 0, number_bytes)?;
            output.push_str(&normalized);
        }
        DirectValue::Char(ch) => {
            let mut buf = [0_u8; 4];
            write_string(ch.encode_utf8(&mut buf), output);
        }
        DirectValue::StaticStr(text) => write_string(text, output),
        DirectValue::String(text) => write_string(text, output),
        DirectValue::Array(items) => {
            output.push_char('[');
            let mut first = true;
            for item in items {
                if !first {
                    output.push_char(',');
                }
                first = false;
                let child_depth = next_depth(depth, 0)?;
                write_direct_value(item, output, child_depth, number_bytes)?;
            }
            output.push_char(']');
        }
        DirectValue::Object(entries) => {
            write_direct_object(entries, output, depth, number_bytes)?;
        }
    }
    Ok(())
}

fn write_direct_object<S: CanonicalSink>(
    entries: &[(Cow<'static, str>, DirectValue)],
    output: &mut S,
    depth: usize,
    number_bytes: &mut usize,
) -> std::result::Result<(), CanonicalJsonError> {
    let all_nfc = entries.iter().all(|(key, _)| is_nfc(key));
    output.push_char('{');
    if all_nfc {
        let mut first = true;
        for (key, value) in entries {
            if !first {
                output.push_char(',');
            }
            first = false;
            write_string_raw(key, output);
            output.push_char(':');
            let child_depth = next_depth(depth, 0)?;
            write_direct_value(value, output, child_depth, number_bytes)?;
        }
        output.push_char('}');
        return Ok(());
    }

    let mut normalized = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        normalized.push((nfc_borrowed(key), value));
    }
    normalized.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    for window in normalized.windows(2) {
        if let [left, right] = window
            && left.0 == right.0
        {
            return Err(CanonicalJsonError::DuplicateKey {
                key: left.0.to_string(),
                offset: 0,
            });
        }
    }

    let mut first = true;
    for (key, value) in normalized {
        if !first {
            output.push_char(',');
        }
        first = false;
        write_string_raw(&key, output);
        output.push_char(':');
        let child_depth = next_depth(depth, 0)?;
        write_direct_value(value, output, child_depth, number_bytes)?;
    }
    output.push_char('}');
    Ok(())
}

/// Serialize a [`DirectValue`] into Norn1 canonical UTF-8 bytes.
pub(crate) fn serialize(value: &DirectValue) -> std::result::Result<Vec<u8>, CanonicalJsonError> {
    let mut output = String::new();
    let mut number_bytes = 0;
    write_direct_value(value, &mut output, 0, &mut number_bytes)?;
    Ok(output.into_bytes())
}

/// The text path must decide.
#[derive(Debug)]
pub(crate) struct Declined;

impl Display for Declined {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("declined")
    }
}

impl std::error::Error for Declined {}

impl ser::Error for Declined {
    fn custom<T: Display>(_message: T) -> Self {
        Self
    }
}

type Result<T> = std::result::Result<T, Declined>;

/// `value` as a direct Norn1 value, or `None` when the text path must decide.
pub(crate) fn to_value<T: Serialize + ?Sized>(value: &T) -> Option<DirectValue> {
    value.serialize(Direct { depth: 0 }).ok()
}

#[derive(Clone, Copy)]
struct Direct {
    depth: usize,
}

impl Direct {
    fn child(self) -> Result<Self> {
        let depth = self.depth.checked_add(1).ok_or(Declined)?;
        if depth > MAX_DEPTH {
            return Err(Declined);
        }
        Ok(Self { depth })
    }

    /// A float exactly as Serde JSON writes it (non-finite is `null`).
    fn float<F: Serialize>(value: &F) -> Result<DirectValue> {
        let text = serde_json::to_string(value).map_err(|_error| Declined)?;
        Ok(if text == "null" {
            DirectValue::Null
        } else {
            DirectValue::Number(text)
        })
    }
}

fn single(key: &'static str, value: DirectValue) -> DirectValue {
    DirectValue::Object(vec![(Cow::Borrowed(key), value)])
}

impl ser::Serializer for Direct {
    type Ok = DirectValue;
    type Error = Declined;
    type SerializeSeq = Seq;
    type SerializeTuple = Seq;
    type SerializeTupleStruct = Seq;
    type SerializeTupleVariant = Seq;
    type SerializeMap = Map;
    type SerializeStruct = Map;
    type SerializeStructVariant = Map;

    fn serialize_bool(self, value: bool) -> Result<DirectValue> {
        Ok(DirectValue::Bool(value))
    }
    fn serialize_i8(self, value: i8) -> Result<DirectValue> {
        Ok(DirectValue::Int(i128::from(value)))
    }
    fn serialize_i16(self, value: i16) -> Result<DirectValue> {
        Ok(DirectValue::Int(i128::from(value)))
    }
    fn serialize_i32(self, value: i32) -> Result<DirectValue> {
        Ok(DirectValue::Int(i128::from(value)))
    }
    fn serialize_i64(self, value: i64) -> Result<DirectValue> {
        Ok(DirectValue::Int(i128::from(value)))
    }
    fn serialize_i128(self, value: i128) -> Result<DirectValue> {
        Ok(DirectValue::Int(value))
    }
    fn serialize_u8(self, value: u8) -> Result<DirectValue> {
        Ok(DirectValue::Uint(u128::from(value)))
    }
    fn serialize_u16(self, value: u16) -> Result<DirectValue> {
        Ok(DirectValue::Uint(u128::from(value)))
    }
    fn serialize_u32(self, value: u32) -> Result<DirectValue> {
        Ok(DirectValue::Uint(u128::from(value)))
    }
    fn serialize_u64(self, value: u64) -> Result<DirectValue> {
        Ok(DirectValue::Uint(u128::from(value)))
    }
    fn serialize_u128(self, value: u128) -> Result<DirectValue> {
        Ok(DirectValue::Uint(value))
    }
    fn serialize_f32(self, value: f32) -> Result<DirectValue> {
        Self::float(&value)
    }
    fn serialize_f64(self, value: f64) -> Result<DirectValue> {
        Self::float(&value)
    }
    fn serialize_char(self, value: char) -> Result<DirectValue> {
        Ok(DirectValue::Char(value))
    }
    fn serialize_str(self, value: &str) -> Result<DirectValue> {
        Ok(DirectValue::String(value.to_owned()))
    }
    fn serialize_bytes(self, _value: &[u8]) -> Result<DirectValue> {
        Err(Declined)
    }
    fn serialize_none(self) -> Result<DirectValue> {
        Ok(DirectValue::Null)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<DirectValue> {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<DirectValue> {
        Ok(DirectValue::Null)
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<DirectValue> {
        Ok(DirectValue::Null)
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<DirectValue> {
        Ok(DirectValue::StaticStr(variant))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<DirectValue> {
        if name.starts_with("$serde_json::") {
            return Err(Declined);
        }
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<DirectValue> {
        Ok(single(variant, value.serialize(self.child()?)?))
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Seq> {
        Ok(Seq {
            at: self.child()?,
            items: Vec::with_capacity(len.unwrap_or(0)),
            variant: None,
        })
    }
    fn serialize_tuple(self, len: usize) -> Result<Seq> {
        self.serialize_seq(Some(len))
    }
    fn serialize_tuple_struct(self, _name: &'static str, len: usize) -> Result<Seq> {
        self.serialize_seq(Some(len))
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Seq> {
        let mut seq = self.child()?.serialize_seq(Some(len))?;
        seq.variant = Some(variant);
        Ok(seq)
    }
    fn serialize_map(self, len: Option<usize>) -> Result<Map> {
        Ok(Map {
            at: self.child()?,
            entries: Vec::with_capacity(len.unwrap_or(0)),
            key: None,
            variant: None,
            raw: Raw::No,
        })
    }
    fn serialize_struct(self, name: &'static str, len: usize) -> Result<Map> {
        if name.starts_with("$serde_json::") && name != RAW_VALUE {
            return Err(Declined);
        }
        let mut map = self.serialize_map(Some(len))?;
        if name == RAW_VALUE {
            map.raw = Raw::Pending;
        }
        Ok(map)
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Map> {
        let mut map = self.child()?.serialize_map(Some(len))?;
        map.variant = Some(variant);
        Ok(map)
    }
}

struct Seq {
    at: Direct,
    items: Vec<DirectValue>,
    variant: Option<&'static str>,
}

impl Seq {
    fn push<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        self.items.push(value.serialize(self.at)?);
        Ok(())
    }
    fn finish(self) -> DirectValue {
        let array = DirectValue::Array(self.items);
        match self.variant {
            Some(variant) => single(variant, array),
            None => array,
        }
    }
}

impl ser::SerializeSeq for Seq {
    type Ok = DirectValue;
    type Error = Declined;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        self.push(value)
    }
    fn end(self) -> Result<DirectValue> {
        Ok(self.finish())
    }
}

impl ser::SerializeTuple for Seq {
    type Ok = DirectValue;
    type Error = Declined;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        self.push(value)
    }
    fn end(self) -> Result<DirectValue> {
        Ok(self.finish())
    }
}

impl ser::SerializeTupleStruct for Seq {
    type Ok = DirectValue;
    type Error = Declined;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        self.push(value)
    }
    fn end(self) -> Result<DirectValue> {
        Ok(self.finish())
    }
}

impl ser::SerializeTupleVariant for Seq {
    type Ok = DirectValue;
    type Error = Declined;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        self.push(value)
    }
    fn end(self) -> Result<DirectValue> {
        Ok(self.finish())
    }
}

struct Map {
    at: Direct,
    entries: Vec<(Cow<'static, str>, DirectValue)>,
    key: Option<Cow<'static, str>>,
    variant: Option<&'static str>,
    raw: Raw,
}

/// Whether a [`Map`] is a `serde_json` raw value (one field, its JSON text),
/// and that value once read.
enum Raw {
    No,
    Pending,
    Read(DirectValue),
}

impl Map {
    fn finish(mut self) -> Result<DirectValue> {
        if !matches!(self.raw, Raw::No) {
            return Err(Declined);
        }
        let strictly_sorted = self
            .entries
            .windows(2)
            .all(|pair| matches!(pair, [left, right] if left.0 < right.0));
        if !strictly_sorted {
            self.entries
                .sort_unstable_by(|left, right| left.0.cmp(&right.0));
            if self
                .entries
                .windows(2)
                .any(|pair| matches!(pair, [left, right] if left.0 == right.0))
            {
                return Err(Declined);
            }
        }
        let object = DirectValue::Object(self.entries);
        Ok(match self.variant {
            Some(variant) => single(variant, object),
            None => object,
        })
    }
}

impl ser::SerializeMap for Map {
    type Ok = DirectValue;
    type Error = Declined;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<()> {
        self.key = Some(key.serialize(KeySerializer { raw: false })?);
        Ok(())
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        let key = self.key.take().ok_or(Declined)?;
        let value = value.serialize(self.at)?;
        self.entries.push((key, value));
        Ok(())
    }
    fn end(self) -> Result<DirectValue> {
        self.finish()
    }
}

impl ser::SerializeStruct for Map {
    type Ok = DirectValue;
    type Error = Declined;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        if !matches!(self.raw, Raw::No) {
            if key != RAW_VALUE || !matches!(self.raw, Raw::Pending) {
                return Err(Declined);
            }
            let text = value.serialize(KeySerializer { raw: true })?;
            let parsed = parse_json_tokens(text.as_bytes()).map_err(|_error| Declined)?;
            let scalar = match parsed {
                JsonValue::Null => DirectValue::Null,
                JsonValue::Bool(flag) => DirectValue::Bool(flag),
                JsonValue::Number(num) => DirectValue::Number(num),
                JsonValue::String(s) => DirectValue::String(s),
                JsonValue::Array(_) | JsonValue::Object(_) => return Err(Declined),
            };
            self.raw = Raw::Read(scalar);
            return Ok(());
        }
        let value = value.serialize(self.at)?;
        self.entries.push((Cow::Borrowed(key), value));
        Ok(())
    }
    fn end(self) -> Result<DirectValue> {
        match self.raw {
            Raw::Read(value) => Ok(value),
            Raw::Pending => Err(Declined),
            Raw::No => self.finish(),
        }
    }
}

impl ser::SerializeStructVariant for Map {
    type Ok = DirectValue;
    type Error = Declined;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        let value = value.serialize(self.at)?;
        self.entries.push((Cow::Borrowed(key), value));
        Ok(())
    }
    fn end(self) -> Result<DirectValue> {
        self.finish()
    }
}

/// Map keys: strings only (and what Serde JSON writes as one plainly).
struct KeySerializer {
    raw: bool,
}

impl ser::Serializer for KeySerializer {
    type Ok = Cow<'static, str>;
    type Error = Declined;
    type SerializeSeq = Impossible<Cow<'static, str>, Declined>;
    type SerializeTuple = Impossible<Cow<'static, str>, Declined>;
    type SerializeTupleStruct = Impossible<Cow<'static, str>, Declined>;
    type SerializeTupleVariant = Impossible<Cow<'static, str>, Declined>;
    type SerializeMap = Impossible<Cow<'static, str>, Declined>;
    type SerializeStruct = Impossible<Cow<'static, str>, Declined>;
    type SerializeStructVariant = Impossible<Cow<'static, str>, Declined>;

    fn serialize_str(self, value: &str) -> Result<Cow<'static, str>> {
        Ok(Cow::Owned(value.to_owned()))
    }
    fn serialize_char(self, value: char) -> Result<Cow<'static, str>> {
        if self.raw {
            return Err(Declined);
        }
        Ok(Cow::Owned(value.to_string()))
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<Cow<'static, str>> {
        if self.raw {
            return Err(Declined);
        }
        Ok(Cow::Borrowed(variant))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<Cow<'static, str>> {
        if self.raw || name.starts_with("$serde_json::") {
            return Err(Declined);
        }
        value.serialize(self)
    }
    fn serialize_bool(self, _value: bool) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_i8(self, _value: i8) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_i16(self, _value: i16) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_i32(self, _value: i32) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_i64(self, _value: i64) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_u8(self, _value: u8) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_u16(self, _value: u16) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_u32(self, _value: u32) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_u64(self, _value: u64) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_f32(self, _value: f32) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_f64(self, _value: f64) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_bytes(self, _value: &[u8]) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_none(self) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, _value: &T) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_unit(self) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<Cow<'static, str>> {
        Err(Declined)
    }
    fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq> {
        Err(Declined)
    }
    fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple> {
        Err(Declined)
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleStruct> {
        Err(Declined)
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant> {
        Err(Declined)
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap> {
        Err(Declined)
    }
    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<Self::SerializeStruct> {
        Err(Declined)
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant> {
        Err(Declined)
    }
}
