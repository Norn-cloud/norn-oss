#![doc = " Zero-tree streaming typed Norn1 serialization, stack integer formatting,"]
#![doc = " and streaming SHA-256 hashing."]
#![doc = ""]
#![doc = " `INGEST-CANONICAL-ONCE-1`: a typed value streams directly into any"]
#![doc = " [`CanonicalSink`] (`String`, [`Sha256Sink`], [`crate::ByteCounter`]) without"]
#![doc = " constructing an intermediate `DirectValue` or `JsonValue` heap tree."]
#![doc = " Anything outside the plain JSON shapes declines so the text path remains the"]
#![doc = " single source of refusals."]

use std::fmt::{Display, Formatter};

use serde::Serialize;
use serde::ser::{self, Impossible};
use sha2::{Digest, Sha256};

use crate::byte_len::CanonicalSink;
use crate::{
    JsonValue, charge_number_bytes, is_canonical_number, is_nfc, nfc_borrowed,
    normalize_number_cow, parse_json_tokens, write_string, write_string_raw,
};

#[doc = " `serde_json`'s raw-value token (`serde_json::raw::TOKEN`)."]
pub(crate) const RAW_VALUE: &str = "$serde_json::private::RawValue";

#[doc = " Nesting this deep declines, far inside the parser's own limit, so a depth"]
#[doc = " refusal is always the text path's."]
const MAX_DEPTH: usize = 64;

#[doc = " Format `value` as canonical base-10 ASCII into a stack `[u8; 40]` buffer"]
#[doc = " with zero heap allocation. Uses a `u64` fast-path to avoid 128-bit division"]
#[doc = " for values in `0..=u64::MAX`."]
pub(crate) fn format_u128(mut value: u128, buf: &mut [u8; 40]) -> &str {
    let mut pos = buf.len();
    if value == 0 {
        pos = pos.saturating_sub(1);
        if let Some(slot) = buf.get_mut(pos) {
            *slot = b'0';
        }
    } else {
        while value > u128::from(u64::MAX) {
            let rem = value.checked_rem(10).unwrap_or(0);
            value = value.checked_div(10).unwrap_or(0);
            pos = pos.saturating_sub(1);
            if let Some(slot) = buf.get_mut(pos) {
                *slot = b'0'.saturating_add(u8::try_from(rem).unwrap_or(0));
            }
        }
        if let Ok(mut small) = u64::try_from(value) {
            while small > 0 {
                let rem = small.checked_rem(10).unwrap_or(0);
                small = small.checked_div(10).unwrap_or(0);
                pos = pos.saturating_sub(1);
                if let Some(slot) = buf.get_mut(pos) {
                    *slot = b'0'.saturating_add(u8::try_from(rem).unwrap_or(0));
                }
            }
        }
    }
    buf.get(pos..)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .unwrap_or("0")
}

#[doc = " Format `value` as canonical base-10 ASCII into a stack `[u8; 40]` buffer"]
#[doc = " with zero heap allocation (`i128::MIN` is 40 bytes). Uses a `u64` fast-path"]
#[doc = " for magnitudes in `0..=u64::MAX`."]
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
        while mag > u128::from(u64::MAX) {
            let rem = mag.checked_rem(10).unwrap_or(0);
            mag = mag.checked_div(10).unwrap_or(0);
            pos = pos.saturating_sub(1);
            if let Some(slot) = buf.get_mut(pos) {
                *slot = b'0'.saturating_add(u8::try_from(rem).unwrap_or(0));
            }
        }
        if let Ok(mut small) = u64::try_from(mag) {
            while small > 0 {
                let rem = small.checked_rem(10).unwrap_or(0);
                small = small.checked_div(10).unwrap_or(0);
                pos = pos.saturating_sub(1);
                if let Some(slot) = buf.get_mut(pos) {
                    *slot = b'0'.saturating_add(u8::try_from(rem).unwrap_or(0));
                }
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

#[doc = " A [`CanonicalSink`] that streams canonical UTF-8 bytes directly into a"]
#[doc = " [`Sha256`] hasher through a small stack buffer, avoiding any intermediate"]
#[doc = " canonical JSON `String`/`Vec<u8>` allocation."]
pub struct Sha256Sink {
    hasher: Sha256,
    buf: [u8; 512],
    len: usize,
}

impl Sha256Sink {
    #[doc = " Create a new streaming SHA-256 sink with an optional domain prefix."]
    #[must_use]
    pub fn new(prefix: Option<&[u8]>) -> Self {
        let mut hasher = Sha256::new();
        if let Some(tag) = prefix {
            hasher.update(tag);
        }
        Self {
            hasher,
            buf: [0_u8; 512],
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

    #[inline]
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

    #[doc = " Finalize the hash and return the 32-byte SHA-256 digest."]
    #[must_use]
    pub fn finish(mut self) -> [u8; 32] {
        self.flush();
        self.hasher.finalize().into()
    }
}

impl CanonicalSink for Sha256Sink {
    #[inline]
    fn push_char(&mut self, ch: char) {
        let mut encoded = [0_u8; 4];
        self.push_bytes(ch.encode_utf8(&mut encoded).as_bytes());
    }

    #[inline]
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

#[doc = " The text path must decide."]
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

#[derive(Clone, Copy)]
enum KeyRepr {
    Static(&'static str),
    Span(usize, usize),
}

#[derive(Clone, Copy)]
struct BufferedEntry {
    key: KeyRepr,
    val_start: usize,
    val_end: usize,
}

#[derive(Default)]
struct StreamState {
    depth: usize,
    number_bytes: usize,
    buf_pool: Vec<String>,
    entry_pool: Vec<Vec<BufferedEntry>>,
}

impl StreamState {
    fn pop_buf(&mut self) -> String {
        let mut buf = self.buf_pool.pop().unwrap_or_default();
        buf.clear();
        buf
    }

    fn push_buf(&mut self, mut buf: String) {
        buf.clear();
        self.buf_pool.push(buf);
    }

    fn pop_entries(&mut self, hint: usize) -> Vec<BufferedEntry> {
        let mut entries = self.entry_pool.pop().unwrap_or_default();
        entries.clear();
        if entries.capacity() < hint {
            entries.reserve(hint.saturating_sub(entries.len()));
        }
        entries
    }

    fn push_entries(&mut self, mut entries: Vec<BufferedEntry>) {
        entries.clear();
        self.entry_pool.push(entries);
    }
}

#[doc = " Stream `value` directly into `sink` as Norn1 canonical JSON without"]
#[doc = " materializing an intermediate value tree. Returns `false` when the text"]
#[doc = " path must decide (e.g. duplicate keys, nesting > 64, unsupported raw value)."]
pub(crate) fn stream_into<S: CanonicalSink, T: Serialize + ?Sized>(
    value: &T,
    sink: &mut S,
) -> bool {
    let mut state = StreamState::default();
    value
        .serialize(StreamingSerializer {
            sink,
            state: &mut state,
        })
        .is_ok()
}

#[doc = " Stream `value` directly into canonical Norn1 UTF-8 bytes, returning `None`"]
#[doc = " when the text path must decide."]
pub(crate) fn stream_to_vec<T: Serialize + ?Sized>(value: &T) -> Option<Vec<u8>> {
    let mut output = String::new();
    if stream_into(value, &mut output) {
        Some(output.into_bytes())
    } else {
        None
    }
}

struct StreamingSerializer<'a, S: CanonicalSink> {
    sink: &'a mut S,
    state: &'a mut StreamState,
}

impl<S: CanonicalSink> StreamingSerializer<'_, S> {
    fn write_float<F: Serialize>(self, value: &F) -> Result<()> {
        let text = serde_json::to_string(value).map_err(|_error| Declined)?;
        if text == "null" {
            self.sink.push_str("null");
        } else {
            let normalized = normalize_number_cow(&text, 0, &mut self.state.number_bytes)
                .map_err(|_error| Declined)?;
            self.sink.push_str(&normalized);
        }
        Ok(())
    }
}

impl<'a, S: CanonicalSink> ser::Serializer for StreamingSerializer<'a, S> {
    type Ok = ();
    type Error = Declined;
    type SerializeSeq = StreamSeq<'a, S>;
    type SerializeTuple = StreamSeq<'a, S>;
    type SerializeTupleStruct = StreamSeq<'a, S>;
    type SerializeTupleVariant = StreamSeq<'a, S>;
    type SerializeMap = StreamMap<'a, S>;
    type SerializeStruct = StreamMap<'a, S>;
    type SerializeStructVariant = StreamMap<'a, S>;

    fn serialize_bool(self, value: bool) -> Result<()> {
        self.sink.push_str(if value { "true" } else { "false" });
        Ok(())
    }

    fn serialize_i8(self, value: i8) -> Result<()> {
        self.serialize_i128(i128::from(value))
    }

    fn serialize_i16(self, value: i16) -> Result<()> {
        self.serialize_i128(i128::from(value))
    }

    fn serialize_i32(self, value: i32) -> Result<()> {
        self.serialize_i128(i128::from(value))
    }

    fn serialize_i64(self, value: i64) -> Result<()> {
        self.serialize_i128(i128::from(value))
    }

    fn serialize_i128(self, value: i128) -> Result<()> {
        let mut buf = [0_u8; 40];
        self.sink.push_str(format_i128(value, &mut buf));
        Ok(())
    }

    fn serialize_u8(self, value: u8) -> Result<()> {
        self.serialize_u128(u128::from(value))
    }

    fn serialize_u16(self, value: u16) -> Result<()> {
        self.serialize_u128(u128::from(value))
    }

    fn serialize_u32(self, value: u32) -> Result<()> {
        self.serialize_u128(u128::from(value))
    }

    fn serialize_u64(self, value: u64) -> Result<()> {
        self.serialize_u128(u128::from(value))
    }

    fn serialize_u128(self, value: u128) -> Result<()> {
        let mut buf = [0_u8; 40];
        self.sink.push_str(format_u128(value, &mut buf));
        Ok(())
    }

    fn serialize_f32(self, value: f32) -> Result<()> {
        self.write_float(&value)
    }

    fn serialize_f64(self, value: f64) -> Result<()> {
        self.write_float(&value)
    }

    fn serialize_char(self, value: char) -> Result<()> {
        let mut buf = [0_u8; 4];
        write_string(value.encode_utf8(&mut buf), self.sink);
        Ok(())
    }

    fn serialize_str(self, value: &str) -> Result<()> {
        write_string(value, self.sink);
        Ok(())
    }

    fn serialize_bytes(self, _value: &[u8]) -> Result<()> {
        Err(Declined)
    }

    fn serialize_none(self) -> Result<()> {
        self.sink.push_str("null");
        Ok(())
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<()> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<()> {
        self.sink.push_str("null");
        Ok(())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<()> {
        self.sink.push_str("null");
        Ok(())
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<()> {
        write_string(variant, self.sink);
        Ok(())
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<()> {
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
    ) -> Result<()> {
        let prev_depth = self.state.depth;
        let next_depth = prev_depth.checked_add(1).ok_or(Declined)?;
        if next_depth > MAX_DEPTH {
            return Err(Declined);
        }
        self.sink.push_char('{');
        write_string(variant, self.sink);
        self.sink.push_char(':');
        self.state.depth = next_depth;
        let result = value.serialize(StreamingSerializer {
            sink: self.sink,
            state: self.state,
        });
        self.state.depth = prev_depth;
        result?;
        self.sink.push_char('}');
        Ok(())
    }

    fn serialize_seq(self, _len: Option<usize>) -> Result<StreamSeq<'a, S>> {
        let prev_depth = self.state.depth;
        let next_depth = prev_depth.checked_add(1).ok_or(Declined)?;
        if next_depth > MAX_DEPTH {
            return Err(Declined);
        }
        self.state.depth = next_depth;
        self.sink.push_char('[');
        Ok(StreamSeq {
            sink: self.sink,
            state: self.state,
            first: true,
            wrapped: false,
            prev_depth,
        })
    }

    fn serialize_tuple(self, len: usize) -> Result<StreamSeq<'a, S>> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(self, _name: &'static str, len: usize) -> Result<StreamSeq<'a, S>> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<StreamSeq<'a, S>> {
        let prev_depth = self.state.depth;
        let next_depth = prev_depth.checked_add(2).ok_or(Declined)?;
        if next_depth > MAX_DEPTH {
            return Err(Declined);
        }
        self.state.depth = next_depth;
        self.sink.push_char('{');
        write_string(variant, self.sink);
        self.sink.push_str(":[");
        Ok(StreamSeq {
            sink: self.sink,
            state: self.state,
            first: true,
            wrapped: true,
            prev_depth,
        })
    }

    fn serialize_map(self, len: Option<usize>) -> Result<StreamMap<'a, S>> {
        let prev_depth = self.state.depth;
        let next_depth = prev_depth.checked_add(1).ok_or(Declined)?;
        if next_depth > MAX_DEPTH {
            return Err(Declined);
        }
        self.state.depth = next_depth;
        let buf = self.state.pop_buf();
        let entries = self.state.pop_entries(len.unwrap_or(0));
        Ok(StreamMap {
            sink: self.sink,
            state: self.state,
            buf,
            entries,
            pending_key: None,
            variant: None,
            raw: StreamRaw::No,
            prev_depth,
        })
    }

    fn serialize_struct(self, name: &'static str, len: usize) -> Result<StreamMap<'a, S>> {
        if name == RAW_VALUE {
            return Ok(StreamMap {
                sink: self.sink,
                state: self.state,
                buf: String::new(),
                entries: Vec::new(),
                pending_key: None,
                variant: None,
                raw: StreamRaw::Pending,
                prev_depth: 0,
            });
        }
        if name.starts_with("$serde_json::") {
            return Err(Declined);
        }
        self.serialize_map(Some(len))
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<StreamMap<'a, S>> {
        let prev_depth = self.state.depth;
        let next_depth = prev_depth.checked_add(2).ok_or(Declined)?;
        if next_depth > MAX_DEPTH {
            return Err(Declined);
        }
        self.state.depth = next_depth;
        let buf = self.state.pop_buf();
        let entries = self.state.pop_entries(len);
        Ok(StreamMap {
            sink: self.sink,
            state: self.state,
            buf,
            entries,
            pending_key: None,
            variant: Some(variant),
            raw: StreamRaw::No,
            prev_depth,
        })
    }
}

struct StreamSeq<'a, S: CanonicalSink> {
    sink: &'a mut S,
    state: &'a mut StreamState,
    first: bool,
    wrapped: bool,
    prev_depth: usize,
}

impl<S: CanonicalSink> StreamSeq<'_, S> {
    fn push<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        if !self.first {
            self.sink.push_char(',');
        }
        self.first = false;
        value.serialize(StreamingSerializer {
            sink: self.sink,
            state: self.state,
        })
    }

    fn finish(self) {
        self.sink.push_char(']');
        if self.wrapped {
            self.sink.push_char('}');
        }
        self.state.depth = self.prev_depth;
    }
}

impl<S: CanonicalSink> ser::SerializeSeq for StreamSeq<'_, S> {
    type Ok = ();
    type Error = Declined;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        self.push(value)
    }

    fn end(self) -> Result<()> {
        self.finish();
        Ok(())
    }
}

impl<S: CanonicalSink> ser::SerializeTuple for StreamSeq<'_, S> {
    type Ok = ();
    type Error = Declined;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        self.push(value)
    }

    fn end(self) -> Result<()> {
        self.finish();
        Ok(())
    }
}

impl<S: CanonicalSink> ser::SerializeTupleStruct for StreamSeq<'_, S> {
    type Ok = ();
    type Error = Declined;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        self.push(value)
    }

    fn end(self) -> Result<()> {
        self.finish();
        Ok(())
    }
}

impl<S: CanonicalSink> ser::SerializeTupleVariant for StreamSeq<'_, S> {
    type Ok = ();
    type Error = Declined;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        self.push(value)
    }

    fn end(self) -> Result<()> {
        self.finish();
        Ok(())
    }
}

enum StreamRaw {
    No,
    Pending,
    Written,
}

struct StreamMap<'a, S: CanonicalSink> {
    sink: &'a mut S,
    state: &'a mut StreamState,
    buf: String,
    entries: Vec<BufferedEntry>,
    pending_key: Option<KeyRepr>,
    variant: Option<&'static str>,
    raw: StreamRaw,
    prev_depth: usize,
}

#[inline]
fn key_slice(buf: &str, key: KeyRepr) -> &str {
    match key {
        KeyRepr::Static(text) => text,
        KeyRepr::Span(start, end) => buf.get(start..end).unwrap_or(""),
    }
}

#[inline]
fn push_key_str(buf: &mut String, text: &str) -> KeyRepr {
    let start = buf.len();
    let normalized = nfc_borrowed(text);
    buf.push_str(&normalized);
    KeyRepr::Span(start, buf.len())
}

#[inline]
fn push_static_key(buf: &mut String, key: &'static str) -> KeyRepr {
    if is_nfc(key) {
        KeyRepr::Static(key)
    } else {
        push_key_str(buf, key)
    }
}

impl<S: CanonicalSink> StreamMap<'_, S> {
    fn finish(mut self) -> Result<()> {
        if !matches!(self.raw, StreamRaw::No) || self.pending_key.is_some() {
            return Err(Declined);
        }
        let buf_str = self.buf.as_str();
        let strictly_sorted = self.entries.windows(2).all(|pair| {
            matches!(pair, [left, right] if key_slice(buf_str, left.key) < key_slice(buf_str, right.key))
        });
        if !strictly_sorted {
            let buf_ref = self.buf.as_str();
            self.entries.sort_unstable_by(|left, right| {
                key_slice(buf_ref, left.key).cmp(key_slice(buf_ref, right.key))
            });
            let buf_ref = self.buf.as_str();
            if self.entries.windows(2).any(|pair| {
                matches!(pair, [left, right] if key_slice(buf_ref, left.key) == key_slice(buf_ref, right.key))
            }) {
                return Err(Declined);
            }
        }

        if let Some(variant) = self.variant {
            self.sink.push_char('{');
            write_string(variant, self.sink);
            self.sink.push_char(':');
        }
        self.sink.push_char('{');
        let buf_ref = self.buf.as_str();
        for (idx, entry) in self.entries.iter().enumerate() {
            if idx != 0 {
                self.sink.push_char(',');
            }
            write_string_raw(key_slice(buf_ref, entry.key), self.sink);
            self.sink.push_char(':');
            if let Some(val) = buf_ref.get(entry.val_start..entry.val_end) {
                self.sink.push_str(val);
            }
        }
        self.sink.push_char('}');
        if self.variant.is_some() {
            self.sink.push_char('}');
        }

        self.state.depth = self.prev_depth;
        self.state.push_buf(self.buf);
        self.state.push_entries(self.entries);
        Ok(())
    }
}

impl<S: CanonicalSink> ser::SerializeMap for StreamMap<'_, S> {
    type Ok = ();
    type Error = Declined;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<()> {
        if self.pending_key.is_some() {
            return Err(Declined);
        }
        let repr = key.serialize(StreamKeySerializer { buf: &mut self.buf })?;
        self.pending_key = Some(repr);
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        let key = self.pending_key.take().ok_or(Declined)?;
        let val_start = self.buf.len();
        value.serialize(StreamingSerializer {
            sink: &mut self.buf,
            state: self.state,
        })?;
        let val_end = self.buf.len();
        self.entries.push(BufferedEntry {
            key,
            val_start,
            val_end,
        });
        Ok(())
    }

    fn end(self) -> Result<()> {
        self.finish()
    }
}

impl<S: CanonicalSink> ser::SerializeStruct for StreamMap<'_, S> {
    type Ok = ();
    type Error = Declined;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        if !matches!(self.raw, StreamRaw::No) {
            if key != RAW_VALUE || !matches!(self.raw, StreamRaw::Pending) {
                return Err(Declined);
            }
            value.serialize(RawValueSerializer {
                sink: self.sink,
                state: self.state,
            })?;
            self.raw = StreamRaw::Written;
            return Ok(());
        }
        let key_repr = push_static_key(&mut self.buf, key);
        let val_start = self.buf.len();
        value.serialize(StreamingSerializer {
            sink: &mut self.buf,
            state: self.state,
        })?;
        let val_end = self.buf.len();
        self.entries.push(BufferedEntry {
            key: key_repr,
            val_start,
            val_end,
        });
        Ok(())
    }

    fn end(self) -> Result<()> {
        match self.raw {
            StreamRaw::Written => Ok(()),
            StreamRaw::Pending => Err(Declined),
            StreamRaw::No => self.finish(),
        }
    }
}

impl<S: CanonicalSink> ser::SerializeStructVariant for StreamMap<'_, S> {
    type Ok = ();
    type Error = Declined;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        let key_repr = push_static_key(&mut self.buf, key);
        let val_start = self.buf.len();
        value.serialize(StreamingSerializer {
            sink: &mut self.buf,
            state: self.state,
        })?;
        let val_end = self.buf.len();
        self.entries.push(BufferedEntry {
            key: key_repr,
            val_start,
            val_end,
        });
        Ok(())
    }

    fn end(self) -> Result<()> {
        self.finish()
    }
}

#[doc = " Serialize a `serde_json::value::RawValue` string payload directly into a"]
#[doc = " [`CanonicalSink`] with a zero-alloc fast path for already-canonical numbers."]
struct RawValueSerializer<'a, S: CanonicalSink> {
    sink: &'a mut S,
    state: &'a mut StreamState,
}

impl<S: CanonicalSink> ser::Serializer for RawValueSerializer<'_, S> {
    type Ok = ();
    type Error = Declined;
    type SerializeSeq = Impossible<(), Declined>;
    type SerializeTuple = Impossible<(), Declined>;
    type SerializeTupleStruct = Impossible<(), Declined>;
    type SerializeTupleVariant = Impossible<(), Declined>;
    type SerializeMap = Impossible<(), Declined>;
    type SerializeStruct = Impossible<(), Declined>;
    type SerializeStructVariant = Impossible<(), Declined>;

    fn serialize_str(self, text: &str) -> Result<()> {
        if is_canonical_number(text) {
            charge_number_bytes(text, 0, text.len(), &mut self.state.number_bytes)
                .map_err(|_error| Declined)?;
            self.sink.push_str(text);
            return Ok(());
        }
        let parsed = parse_json_tokens(text.as_bytes()).map_err(|_error| Declined)?;
        match parsed {
            JsonValue::Null => self.sink.push_str("null"),
            JsonValue::Bool(flag) => self.sink.push_str(if flag { "true" } else { "false" }),
            JsonValue::Number(num) => {
                let normalized = normalize_number_cow(&num, 0, &mut self.state.number_bytes)
                    .map_err(|_error| Declined)?;
                self.sink.push_str(&normalized);
            }
            JsonValue::String(s) => write_string(&s, self.sink),
            JsonValue::Array(_) | JsonValue::Object(_) => return Err(Declined),
        }
        Ok(())
    }

    fn serialize_bool(self, _value: bool) -> Result<()> {
        Err(Declined)
    }
    fn serialize_i8(self, _value: i8) -> Result<()> {
        Err(Declined)
    }
    fn serialize_i16(self, _value: i16) -> Result<()> {
        Err(Declined)
    }
    fn serialize_i32(self, _value: i32) -> Result<()> {
        Err(Declined)
    }
    fn serialize_i64(self, _value: i64) -> Result<()> {
        Err(Declined)
    }
    fn serialize_u8(self, _value: u8) -> Result<()> {
        Err(Declined)
    }
    fn serialize_u16(self, _value: u16) -> Result<()> {
        Err(Declined)
    }
    fn serialize_u32(self, _value: u32) -> Result<()> {
        Err(Declined)
    }
    fn serialize_u64(self, _value: u64) -> Result<()> {
        Err(Declined)
    }
    fn serialize_f32(self, _value: f32) -> Result<()> {
        Err(Declined)
    }
    fn serialize_f64(self, _value: f64) -> Result<()> {
        Err(Declined)
    }
    fn serialize_char(self, _value: char) -> Result<()> {
        Err(Declined)
    }
    fn serialize_bytes(self, _value: &[u8]) -> Result<()> {
        Err(Declined)
    }
    fn serialize_none(self) -> Result<()> {
        Err(Declined)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, _value: &T) -> Result<()> {
        Err(Declined)
    }
    fn serialize_unit(self) -> Result<()> {
        Err(Declined)
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<()> {
        Err(Declined)
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
    ) -> Result<()> {
        Err(Declined)
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _value: &T,
    ) -> Result<()> {
        Err(Declined)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<()> {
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

#[doc = " Map keys: strings only (and what Serde JSON writes as one plainly), written"]
#[doc = " directly into the map's reusable scratch buffer with NFC normalization."]
struct StreamKeySerializer<'a> {
    buf: &'a mut String,
}

impl ser::Serializer for StreamKeySerializer<'_> {
    type Ok = KeyRepr;
    type Error = Declined;
    type SerializeSeq = Impossible<KeyRepr, Declined>;
    type SerializeTuple = Impossible<KeyRepr, Declined>;
    type SerializeTupleStruct = Impossible<KeyRepr, Declined>;
    type SerializeTupleVariant = Impossible<KeyRepr, Declined>;
    type SerializeMap = Impossible<KeyRepr, Declined>;
    type SerializeStruct = Impossible<KeyRepr, Declined>;
    type SerializeStructVariant = Impossible<KeyRepr, Declined>;

    fn serialize_str(self, value: &str) -> Result<KeyRepr> {
        Ok(push_key_str(self.buf, value))
    }

    fn serialize_char(self, value: char) -> Result<KeyRepr> {
        let mut encoded = [0_u8; 4];
        Ok(push_key_str(self.buf, value.encode_utf8(&mut encoded)))
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<KeyRepr> {
        Ok(push_static_key(self.buf, variant))
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<KeyRepr> {
        if name.starts_with("$serde_json::") {
            return Err(Declined);
        }
        value.serialize(self)
    }

    fn serialize_bool(self, _value: bool) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_i8(self, _value: i8) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_i16(self, _value: i16) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_i32(self, _value: i32) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_i64(self, _value: i64) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_u8(self, _value: u8) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_u16(self, _value: u16) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_u32(self, _value: u32) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_u64(self, _value: u64) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_f32(self, _value: f32) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_f64(self, _value: f64) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_bytes(self, _value: &[u8]) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_none(self) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, _value: &T) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_unit(self) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<KeyRepr> {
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
