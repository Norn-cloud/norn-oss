use std::fmt::{Display, Formatter};

use serde::Serialize;
use serde::ser::{self, Impossible};
use sha2::{Digest, Sha256};

use crate::byte_len::{ByteCounter, CanonicalSink};
use crate::{
    JsonValue, charge_number_bytes, is_canonical_number, is_nfc, nfc_borrowed,
    normalize_number_cow, parse_json_tokens, write_string, write_string_raw,
};

pub(crate) const RAW_VALUE: &str = "$serde_json::private::RawValue";

const MAX_DEPTH: usize = 64;

const TEN_E19: u128 = 10_000_000_000_000_000_000;

const SMALL_INTS: &str = "\
0001020304050607080910111213141516171819\
2021222324252627282930313233343536373839\
4041424344454647484950515253545556575859\
6061626364656667686970717273747576777879\
8081828384858687888990919293949596979899";

#[inline]
fn small_u64_str(value: u64) -> Option<&'static str> {
    if value < 10 {
        let idx = usize::try_from(value).ok()?.wrapping_mul(2).wrapping_add(1);
        SMALL_INTS.get(idx..idx.wrapping_add(1))
    } else if value < 100 {
        let idx = usize::try_from(value).ok()?.wrapping_mul(2);
        SMALL_INTS.get(idx..idx.wrapping_add(2))
    } else {
        None
    }
}

#[inline]
fn write_u64_digits(mut value: u64, buf: &mut [u8], mut pos: usize) -> usize {
    let lut = SMALL_INTS.as_bytes();
    while value >= 10_000 {
        let q = value.checked_div(10_000).unwrap_or(0);
        let rem = value.wrapping_sub(q.wrapping_mul(10_000));
        value = q;
        let hi = rem.checked_div(100).unwrap_or(0);
        let lo = rem.wrapping_sub(hi.wrapping_mul(100));
        let lo_idx = usize::try_from(lo).unwrap_or(0).wrapping_mul(2);
        let hi_idx = usize::try_from(hi).unwrap_or(0).wrapping_mul(2);
        pos = pos.saturating_sub(4);
        if let (Some([d0, d1, d2, d3]), Some([h0, h1]), Some([l0, l1])) = (
            buf.get_mut(pos..pos.wrapping_add(4)),
            lut.get(hi_idx..hi_idx.wrapping_add(2)),
            lut.get(lo_idx..lo_idx.wrapping_add(2)),
        ) {
            *d0 = *h0;
            *d1 = *h1;
            *d2 = *l0;
            *d3 = *l1;
        }
    }
    if value >= 100 {
        let q = value.checked_div(100).unwrap_or(0);
        let lo = value.wrapping_sub(q.wrapping_mul(100));
        value = q;
        let lo_idx = usize::try_from(lo).unwrap_or(0).wrapping_mul(2);
        pos = pos.saturating_sub(2);
        if let (Some([d0, d1]), Some([l0, l1])) = (
            buf.get_mut(pos..pos.wrapping_add(2)),
            lut.get(lo_idx..lo_idx.wrapping_add(2)),
        ) {
            *d0 = *l0;
            *d1 = *l1;
        }
    }
    if value >= 10 {
        let idx = usize::try_from(value).unwrap_or(0).wrapping_mul(2);
        pos = pos.saturating_sub(2);
        if let (Some([d0, d1]), Some([l0, l1])) = (
            buf.get_mut(pos..pos.wrapping_add(2)),
            lut.get(idx..idx.wrapping_add(2)),
        ) {
            *d0 = *l0;
            *d1 = *l1;
        }
    } else {
        pos = pos.saturating_sub(1);
        if let Some(slot) = buf.get_mut(pos) {
            *slot = b'0'.wrapping_add(u8::try_from(value).unwrap_or(0));
        }
    }
    pos
}

#[inline]
fn write_u64_padded_19(value: u64, buf: &mut [u8], end: usize) -> usize {
    let target = end.saturating_sub(19);
    let mut pos = write_u64_digits(value, buf, end);
    if pos > target
        && let Some(pad) = buf.get_mut(target..pos)
    {
        pad.fill(b'0');
        pos = target;
    }
    pos
}

#[inline]
fn write_u128_digits(mut value: u128, buf: &mut [u8], mut pos: usize) -> usize {
    if value > u128::from(u64::MAX) {
        let q = value.checked_div(TEN_E19).unwrap_or(0);
        let rem = value.wrapping_sub(q.wrapping_mul(TEN_E19));
        pos = write_u64_padded_19(u64::try_from(rem).unwrap_or(0), buf, pos);
        value = q;
        if value > u128::from(u64::MAX) {
            let q2 = value.checked_div(TEN_E19).unwrap_or(0);
            let rem2 = value.wrapping_sub(q2.wrapping_mul(TEN_E19));
            pos = write_u64_padded_19(u64::try_from(rem2).unwrap_or(0), buf, pos);
            value = q2;
        }
    }
    write_u64_digits(u64::try_from(value).unwrap_or(0), buf, pos)
}

#[inline]
pub(crate) fn format_u64(value: u64, buf: &mut [u8; 20]) -> &str {
    if let Some(small) = small_u64_str(value) {
        return small;
    }
    let end = buf.len();
    let pos = write_u64_digits(value, buf, end);
    buf.get(pos..)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .unwrap_or("0")
}

#[inline]
pub(crate) fn format_i64(value: i64, buf: &mut [u8; 20]) -> &str {
    if value >= 0 {
        return format_u64(value.unsigned_abs(), buf);
    }
    let end = buf.len();
    let mut pos = write_u64_digits(value.unsigned_abs(), buf, end);
    pos = pos.saturating_sub(1);
    if let Some(slot) = buf.get_mut(pos) {
        *slot = b'-';
    }
    buf.get(pos..)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .unwrap_or("0")
}

pub(crate) fn format_u128(value: u128, buf: &mut [u8; 40]) -> &str {
    if let Ok(small) = u64::try_from(value)
        && let Some(text) = small_u64_str(small)
    {
        return text;
    }
    let end = buf.len();
    let pos = write_u128_digits(value, buf, end);
    buf.get(pos..)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .unwrap_or("0")
}

pub(crate) fn format_i128(value: i128, buf: &mut [u8; 40]) -> &str {
    if value >= 0 {
        return format_u128(value.unsigned_abs(), buf);
    }
    let end = buf.len();
    let mut pos = write_u128_digits(value.unsigned_abs(), buf, end);
    pos = pos.saturating_sub(1);
    if let Some(slot) = buf.get_mut(pos) {
        *slot = b'-';
    }
    buf.get(pos..)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .unwrap_or("0")
}

pub struct Sha256Sink {
    hasher: Sha256,
    buf: [u8; 512],
    len: usize,
}

impl Sha256Sink {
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
            let end = self.len.wrapping_add(bytes.len());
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

    #[must_use]
    pub fn finish(mut self) -> [u8; 32] {
        self.flush();
        self.hasher.finalize().into()
    }
}

impl CanonicalSink for Sha256Sink {
    #[inline]
    fn push_char(&mut self, ch: char) {
        if let Ok(byte) = u8::try_from(u32::from(ch))
            && byte < 0x80
        {
            if self.len == self.buf.len() {
                self.flush();
            }
            if let Some(slot) = self.buf.get_mut(self.len) {
                *slot = byte;
                self.len = self.len.wrapping_add(1);
            }
            return;
        }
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

pub(crate) trait DirectSink: CanonicalSink {
    #[inline]
    fn as_string_mut(&mut self) -> Option<&mut String> {
        None
    }

    #[inline]
    fn is_order_invariant(&self) -> bool {
        false
    }
}

impl DirectSink for String {
    #[inline]
    fn as_string_mut(&mut self) -> Option<&mut String> {
        Some(self)
    }
}

impl DirectSink for ByteCounter {
    #[inline]
    fn is_order_invariant(&self) -> bool {
        true
    }
}

impl DirectSink for Sha256Sink {}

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
        if buf.capacity() > 0 {
            buf.clear();
            self.buf_pool.push(buf);
        }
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
        if entries.capacity() > 0 {
            entries.clear();
            self.entry_pool.push(entries);
        }
    }
}

pub(crate) fn stream_into<S: DirectSink, T: Serialize + ?Sized>(value: &T, sink: &mut S) -> bool {
    let mut state = StreamState::default();
    value
        .serialize(StreamingSerializer {
            sink,
            state: &mut state,
        })
        .is_ok()
}

pub(crate) fn stream_to_vec<T: Serialize + ?Sized>(value: &T) -> Option<Vec<u8>> {
    let mut output = String::new();
    if stream_into(value, &mut output) {
        Some(output.into_bytes())
    } else {
        None
    }
}

struct StreamingSerializer<'a, S: DirectSink> {
    sink: &'a mut S,
    state: &'a mut StreamState,
}

impl<'a, S: DirectSink> StreamingSerializer<'a, S> {
    fn write_float_str(self, is_finite: bool, value: &(impl Serialize + ?Sized)) -> Result<()> {
        if !is_finite {
            self.sink.push_str("null");
            return Ok(());
        }
        let mut buf = [0_u8; 32];
        let mut cursor = std::io::Cursor::new(buf.as_mut_slice());
        crate::meter_json_verbatim(&mut cursor, value).map_err(|_error| Declined)?;
        let len = usize::try_from(cursor.position()).map_err(|_error| Declined)?;
        let text = buf
            .get(..len)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .ok_or(Declined)?;
        if text == "null" {
            self.sink.push_str("null");
        } else {
            let normalized = normalize_number_cow(text, 0, &mut self.state.number_bytes)
                .map_err(|_error| Declined)?;
            self.sink.push_str(&normalized);
        }
        Ok(())
    }

    fn open_map(
        self,
        variant: Option<&'static str>,
        len: Option<usize>,
    ) -> Result<StreamMap<'a, S>> {
        let step = if variant.is_some() { 2_usize } else { 1_usize };
        let prev_depth = self.state.depth;
        let next_depth = prev_depth.checked_add(step).ok_or(Declined)?;
        if next_depth > MAX_DEPTH {
            return Err(Declined);
        }
        self.state.depth = next_depth;
        let entries = self.state.pop_entries(len.unwrap_or(0));
        let (mode, val_buf) = if self.sink.is_order_invariant() {
            write_object_open(self.sink, variant);
            (
                MapMode::OrderInvariant {
                    strictly_sorted: true,
                    has_variant: variant.is_some(),
                },
                String::new(),
            )
        } else if let Some(out) = self.sink.as_string_mut() {
            write_object_open(out, variant);
            (
                MapMode::InPlace {
                    obj_open_len: out.len(),
                    in_order: true,
                    has_variant: variant.is_some(),
                },
                String::new(),
            )
        } else {
            let mut val_buf = self.state.pop_buf();
            write_object_open(&mut val_buf, variant);
            (
                MapMode::Buffered {
                    obj_open_len: val_buf.len(),
                    in_order: true,
                    has_variant: variant.is_some(),
                },
                val_buf,
            )
        };
        Ok(StreamMap {
            sink: self.sink,
            state: self.state,
            key_buf: String::new(),
            val_buf,
            entries,
            pending_key: None,
            mode,
            prev_depth,
        })
    }
}

#[inline]
fn write_object_open<S: CanonicalSink>(sink: &mut S, variant: Option<&'static str>) {
    if let Some(name) = variant {
        sink.push_char('{');
        write_string(name, sink);
        sink.push_str(":{");
    } else {
        sink.push_char('{');
    }
}

#[inline]
fn write_object_close<S: CanonicalSink>(sink: &mut S, has_variant: bool) {
    if has_variant {
        sink.push_str("}}");
    } else {
        sink.push_char('}');
    }
}

impl<'a, S: DirectSink> ser::Serializer for StreamingSerializer<'a, S> {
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
        self.serialize_i64(i64::from(value))
    }

    fn serialize_i16(self, value: i16) -> Result<()> {
        self.serialize_i64(i64::from(value))
    }

    fn serialize_i32(self, value: i32) -> Result<()> {
        self.serialize_i64(i64::from(value))
    }

    fn serialize_i64(self, value: i64) -> Result<()> {
        if value >= 0
            && let Some(small) = small_u64_str(value.unsigned_abs())
        {
            self.sink.push_str(small);
            return Ok(());
        }
        let mut buf = [0_u8; 20];
        self.sink.push_str(format_i64(value, &mut buf));
        Ok(())
    }

    fn serialize_i128(self, value: i128) -> Result<()> {
        let mut buf = [0_u8; 40];
        self.sink.push_str(format_i128(value, &mut buf));
        Ok(())
    }

    fn serialize_u8(self, value: u8) -> Result<()> {
        self.serialize_u64(u64::from(value))
    }

    fn serialize_u16(self, value: u16) -> Result<()> {
        self.serialize_u64(u64::from(value))
    }

    fn serialize_u32(self, value: u32) -> Result<()> {
        self.serialize_u64(u64::from(value))
    }

    fn serialize_u64(self, value: u64) -> Result<()> {
        if let Some(small) = small_u64_str(value) {
            self.sink.push_str(small);
            return Ok(());
        }
        let mut buf = [0_u8; 20];
        self.sink.push_str(format_u64(value, &mut buf));
        Ok(())
    }

    fn serialize_u128(self, value: u128) -> Result<()> {
        let mut buf = [0_u8; 40];
        self.sink.push_str(format_u128(value, &mut buf));
        Ok(())
    }

    fn serialize_f32(self, value: f32) -> Result<()> {
        self.write_float_str(value.is_finite(), &value)
    }

    fn serialize_f64(self, value: f64) -> Result<()> {
        self.write_float_str(value.is_finite(), &value)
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
        self.open_map(None, len)
    }

    fn serialize_struct(self, name: &'static str, len: usize) -> Result<StreamMap<'a, S>> {
        if name == RAW_VALUE {
            return Ok(StreamMap {
                sink: self.sink,
                state: self.state,
                key_buf: String::new(),
                val_buf: String::new(),
                entries: Vec::new(),
                pending_key: None,
                mode: MapMode::RawPending,
                prev_depth: 0,
            });
        }
        if name.starts_with("$serde_json::") {
            return Err(Declined);
        }
        self.open_map(None, Some(len))
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<StreamMap<'a, S>> {
        self.open_map(Some(variant), Some(len))
    }
}

struct StreamSeq<'a, S: DirectSink> {
    sink: &'a mut S,
    state: &'a mut StreamState,
    first: bool,
    wrapped: bool,
    prev_depth: usize,
}

impl<S: DirectSink> StreamSeq<'_, S> {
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

impl<S: DirectSink> ser::SerializeSeq for StreamSeq<'_, S> {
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

impl<S: DirectSink> ser::SerializeTuple for StreamSeq<'_, S> {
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

impl<S: DirectSink> ser::SerializeTupleStruct for StreamSeq<'_, S> {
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

impl<S: DirectSink> ser::SerializeTupleVariant for StreamSeq<'_, S> {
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

enum MapMode {
    RawPending,
    RawWritten,
    OrderInvariant {
        strictly_sorted: bool,
        has_variant: bool,
    },
    InPlace {
        obj_open_len: usize,
        in_order: bool,
        has_variant: bool,
    },
    Buffered {
        obj_open_len: usize,
        in_order: bool,
        has_variant: bool,
    },
}

struct StreamMap<'a, S: DirectSink> {
    sink: &'a mut S,
    state: &'a mut StreamState,
    key_buf: String,
    val_buf: String,
    entries: Vec<BufferedEntry>,
    pending_key: Option<KeyRepr>,
    mode: MapMode,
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
fn push_static_key(buf: &mut String, state: &mut StreamState, key: &'static str) -> KeyRepr {
    if is_nfc(key) {
        KeyRepr::Static(key)
    } else {
        if buf.capacity() == 0 {
            *buf = state.pop_buf();
        }
        push_key_str(buf, key)
    }
}

#[inline]
fn sort_and_check_unique(entries: &mut [BufferedEntry], key_buf: &str) -> Result<()> {
    entries.sort_unstable_by(|left, right| {
        key_slice(key_buf, left.key).cmp(key_slice(key_buf, right.key))
    });
    if entries
        .windows(2)
        .any(|pair| matches!(pair, [left, right] if key_slice(key_buf, left.key) == key_slice(key_buf, right.key)))
    {
        return Err(Declined);
    }
    Ok(())
}

impl<S: DirectSink> StreamMap<'_, S> {
    fn write_entry<T: Serialize + ?Sized>(&mut self, key: KeyRepr, value: &T) -> Result<()> {
        let is_first = self.entries.is_empty();
        match &mut self.mode {
            MapMode::RawPending | MapMode::RawWritten => Err(Declined),
            MapMode::OrderInvariant {
                strictly_sorted, ..
            } => {
                if *strictly_sorted
                    && let Some(prev) = self.entries.last()
                    && key_slice(&self.key_buf, prev.key) >= key_slice(&self.key_buf, key)
                {
                    *strictly_sorted = false;
                }
                if !is_first {
                    self.sink.push_char(',');
                }
                write_string_raw(key_slice(&self.key_buf, key), self.sink);
                self.sink.push_char(':');
                value.serialize(StreamingSerializer {
                    sink: self.sink,
                    state: self.state,
                })?;
                self.entries.push(BufferedEntry {
                    key,
                    val_start: 0,
                    val_end: 0,
                });
                Ok(())
            }
            MapMode::InPlace { in_order, .. } => {
                let Some(out) = self.sink.as_string_mut() else {
                    return Err(Declined);
                };
                if *in_order
                    && let Some(prev) = self.entries.last()
                    && key_slice(&self.key_buf, prev.key) >= key_slice(&self.key_buf, key)
                {
                    *in_order = false;
                }
                if *in_order {
                    if !is_first {
                        out.push(',');
                    }
                    write_string_raw(key_slice(&self.key_buf, key), out);
                    out.push(':');
                }
                let val_start = out.len();
                value.serialize(StreamingSerializer {
                    sink: out,
                    state: self.state,
                })?;
                let val_end = out.len();
                self.entries.push(BufferedEntry {
                    key,
                    val_start,
                    val_end,
                });
                Ok(())
            }
            MapMode::Buffered { in_order, .. } => {
                if *in_order
                    && let Some(prev) = self.entries.last()
                    && key_slice(&self.key_buf, prev.key) >= key_slice(&self.key_buf, key)
                {
                    *in_order = false;
                }
                if *in_order {
                    if !is_first {
                        self.val_buf.push(',');
                    }
                    write_string_raw(key_slice(&self.key_buf, key), &mut self.val_buf);
                    self.val_buf.push(':');
                }
                let val_start = self.val_buf.len();
                value.serialize(StreamingSerializer {
                    sink: &mut self.val_buf,
                    state: self.state,
                })?;
                let val_end = self.val_buf.len();
                self.entries.push(BufferedEntry {
                    key,
                    val_start,
                    val_end,
                });
                Ok(())
            }
        }
    }

    fn finish(mut self) -> Result<()> {
        if self.pending_key.is_some() {
            return Err(Declined);
        }
        match self.mode {
            MapMode::RawPending | MapMode::RawWritten => return Err(Declined),
            MapMode::OrderInvariant {
                strictly_sorted,
                has_variant,
            } => {
                if !strictly_sorted {
                    sort_and_check_unique(&mut self.entries, &self.key_buf)?;
                }
                write_object_close(self.sink, has_variant);
            }
            MapMode::InPlace {
                obj_open_len,
                in_order,
                has_variant,
            } => {
                let Some(out) = self.sink.as_string_mut() else {
                    return Err(Declined);
                };
                if !in_order {
                    sort_and_check_unique(&mut self.entries, &self.key_buf)?;
                    let mut scratch = self.state.pop_buf();
                    if let Some(tail) = out.get(obj_open_len..) {
                        scratch.push_str(tail);
                    }
                    out.truncate(obj_open_len);
                    for (idx, entry) in self.entries.iter().enumerate() {
                        if idx != 0 {
                            out.push(',');
                        }
                        write_string_raw(key_slice(&self.key_buf, entry.key), out);
                        out.push(':');
                        let rel_start = entry.val_start.saturating_sub(obj_open_len);
                        let rel_end = entry.val_end.saturating_sub(obj_open_len);
                        if let Some(val) = scratch.get(rel_start..rel_end) {
                            out.push_str(val);
                        }
                    }
                    self.state.push_buf(scratch);
                }
                write_object_close(out, has_variant);
            }
            MapMode::Buffered {
                obj_open_len,
                in_order,
                has_variant,
            } => {
                if in_order {
                    write_object_close(&mut self.val_buf, has_variant);
                    self.sink.push_str(&self.val_buf);
                } else {
                    sort_and_check_unique(&mut self.entries, &self.key_buf)?;
                    if let Some(prefix) = self.val_buf.get(..obj_open_len) {
                        self.sink.push_str(prefix);
                    }
                    for (idx, entry) in self.entries.iter().enumerate() {
                        if idx != 0 {
                            self.sink.push_char(',');
                        }
                        write_string_raw(key_slice(&self.key_buf, entry.key), self.sink);
                        self.sink.push_char(':');
                        if let Some(val) = self.val_buf.get(entry.val_start..entry.val_end) {
                            self.sink.push_str(val);
                        }
                    }
                    write_object_close(self.sink, has_variant);
                }
            }
        }
        self.state.depth = self.prev_depth;
        self.state.push_buf(self.key_buf);
        self.state.push_buf(self.val_buf);
        self.state.push_entries(self.entries);
        Ok(())
    }
}

impl<S: DirectSink> ser::SerializeMap for StreamMap<'_, S> {
    type Ok = ();
    type Error = Declined;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<()> {
        if self.pending_key.is_some() {
            return Err(Declined);
        }
        if self.key_buf.capacity() == 0 {
            self.key_buf = self.state.pop_buf();
        }
        let repr = key.serialize(StreamKeySerializer {
            buf: &mut self.key_buf,
        })?;
        self.pending_key = Some(repr);
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        let key = self.pending_key.take().ok_or(Declined)?;
        self.write_entry(key, value)
    }

    fn end(self) -> Result<()> {
        self.finish()
    }
}

impl<S: DirectSink> ser::SerializeStruct for StreamMap<'_, S> {
    type Ok = ();
    type Error = Declined;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        if matches!(self.mode, MapMode::RawPending | MapMode::RawWritten) {
            if key != RAW_VALUE || !matches!(self.mode, MapMode::RawPending) {
                return Err(Declined);
            }
            value.serialize(RawValueSerializer {
                sink: self.sink,
                state: self.state,
            })?;
            self.mode = MapMode::RawWritten;
            return Ok(());
        }
        let key_repr = push_static_key(&mut self.key_buf, self.state, key);
        self.write_entry(key_repr, value)
    }

    fn end(self) -> Result<()> {
        match self.mode {
            MapMode::RawWritten => Ok(()),
            MapMode::RawPending => Err(Declined),
            MapMode::OrderInvariant { .. } | MapMode::InPlace { .. } | MapMode::Buffered { .. } => {
                self.finish()
            }
        }
    }
}

impl<S: DirectSink> ser::SerializeStructVariant for StreamMap<'_, S> {
    type Ok = ();
    type Error = Declined;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        let key_repr = push_static_key(&mut self.key_buf, self.state, key);
        self.write_entry(key_repr, value)
    }

    fn end(self) -> Result<()> {
        self.finish()
    }
}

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
        if is_nfc(variant) {
            Ok(KeyRepr::Static(variant))
        } else {
            Ok(push_key_str(self.buf, variant))
        }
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
