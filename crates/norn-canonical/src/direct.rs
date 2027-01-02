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

const MAX_RESERVE_HINT: usize = 256;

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

pub(crate) trait StreamSink: CanonicalSink {
    fn reserve_hint(&mut self, _additional: usize) {}
}

impl StreamSink for String {
    #[inline]
    fn reserve_hint(&mut self, additional: usize) {
        self.reserve(additional);
    }
}

impl StreamSink for Sha256Sink {}

impl StreamSink for ByteCounter {}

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
struct Span {
    start: u32,
    end: u32,
}

impl Span {
    #[inline]
    fn try_new(start: usize, end: usize) -> Result<Self> {
        let start = u32::try_from(start).map_err(|_error| Declined)?;
        let end = u32::try_from(end).map_err(|_error| Declined)?;
        Ok(Self { start, end })
    }

    #[inline]
    fn range(self) -> std::ops::Range<usize> {
        usize::try_from(self.start).unwrap_or(0)..usize::try_from(self.end).unwrap_or(0)
    }
}

#[derive(Clone, Copy)]
enum KeyRepr {
    Static(&'static str),
    Span(Span),
}

#[derive(Clone, Copy)]
enum ValRepr {
    Span(Span),
    Map(Span),
    Chunks(Span),
}

#[derive(Clone, Copy)]
enum Chunk {
    Span(Span),
    Map(Span),
}

#[derive(Clone, Copy)]
struct MapEntry {
    key: KeyRepr,
    val: ValRepr,
}

#[derive(Default)]
struct StreamState {
    depth: usize,
    number_bytes: usize,
    span_start: usize,
    arena: String,
    entry_stack: Vec<MapEntry>,
    final_entries: Vec<MapEntry>,
    chunk_stack: Vec<Chunk>,
    final_chunks: Vec<Chunk>,
}

impl StreamState {
    #[inline]
    fn flush_pending_span(&mut self) -> Result<()> {
        let end = self.arena.len();
        if end > self.span_start {
            self.chunk_stack
                .push(Chunk::Span(Span::try_new(self.span_start, end)?));
            self.span_start = end;
        }
        Ok(())
    }

    fn clear_buffers(&mut self) {
        self.span_start = 0;
        self.arena.clear();
        self.entry_stack.clear();
        self.final_entries.clear();
        self.chunk_stack.clear();
        self.final_chunks.clear();
    }
}

trait StreamTarget {
    const IS_ARENA: bool;
    fn push_char(&mut self, arena: &mut String, ch: char);
    fn push_str(&mut self, arena: &mut String, text: &str);
    fn write_str_val<const EXACT: bool>(&mut self, arena: &mut String, value: &str);
    fn finish_map(&mut self, state: &mut StreamState, entry_base: usize) -> Result<()>;
}

struct DirectSink<'a, S: StreamSink>(&'a mut S);

impl<S: StreamSink> StreamTarget for DirectSink<'_, S> {
    const IS_ARENA: bool = false;

    #[inline]
    fn push_char(&mut self, _arena: &mut String, ch: char) {
        self.0.push_char(ch);
    }

    #[inline]
    fn push_str(&mut self, _arena: &mut String, text: &str) {
        self.0.push_str(text);
    }

    #[inline]
    fn write_str_val<const EXACT: bool>(&mut self, _arena: &mut String, value: &str) {
        if EXACT {
            write_string_raw(value, self.0);
        } else {
            write_string(value, self.0);
        }
    }

    fn finish_map(&mut self, state: &mut StreamState, entry_base: usize) -> Result<()> {
        let total_entries = state
            .final_entries
            .len()
            .saturating_add(state.entry_stack.len().saturating_sub(entry_base));
        self.0.reserve_hint(
            state
                .arena
                .len()
                .saturating_add(total_entries.saturating_mul(16)),
        );
        if let Some(entries) = state.entry_stack.get(entry_base..) {
            write_entries_to_sink(entries, state, self.0);
        }
        state.clear_buffers();
        Ok(())
    }
}

struct ArenaTarget;

impl StreamTarget for ArenaTarget {
    const IS_ARENA: bool = true;

    #[inline]
    fn push_char(&mut self, arena: &mut String, ch: char) {
        arena.push_char(ch);
    }

    #[inline]
    fn push_str(&mut self, arena: &mut String, text: &str) {
        arena.push_str(text);
    }

    #[inline]
    fn write_str_val<const EXACT: bool>(&mut self, arena: &mut String, value: &str) {
        if EXACT {
            write_string_raw(value, arena);
        } else {
            write_string(value, arena);
        }
    }

    fn finish_map(&mut self, state: &mut StreamState, entry_base: usize) -> Result<()> {
        let start = state.final_entries.len();
        if let Some(entries) = state.entry_stack.get(entry_base..) {
            state.final_entries.extend_from_slice(entries);
        }
        state.entry_stack.truncate(entry_base);
        let end = state.final_entries.len();
        state
            .chunk_stack
            .push(Chunk::Map(Span::try_new(start, end)?));
        state.span_start = state.arena.len();
        Ok(())
    }
}

#[inline]
fn key_slice(arena: &str, key: KeyRepr) -> &str {
    match key {
        KeyRepr::Static(text) => text,
        KeyRepr::Span(span) => arena.get(span.range()).unwrap_or(""),
    }
}

#[inline]
fn push_key_str<const EXACT: bool>(arena: &mut String, text: &str) -> Result<KeyRepr> {
    let start = arena.len();
    if EXACT {
        arena.push_str(text);
    } else {
        let normalized = nfc_borrowed(text);
        arena.push_str(&normalized);
    }
    Ok(KeyRepr::Span(Span::try_new(start, arena.len())?))
}

#[inline]
fn push_static_key<const EXACT: bool>(arena: &mut String, key: &'static str) -> Result<KeyRepr> {
    if EXACT || is_nfc(key) {
        Ok(KeyRepr::Static(key))
    } else {
        push_key_str::<EXACT>(arena, key)
    }
}

fn write_entries_to_sink<S: CanonicalSink>(
    entries: &[MapEntry],
    state: &StreamState,
    sink: &mut S,
) {
    sink.push_char('{');
    let arena = state.arena.as_str();
    for (idx, entry) in entries.iter().enumerate() {
        if idx != 0 {
            sink.push_char(',');
        }
        write_string_raw(key_slice(arena, entry.key), sink);
        sink.push_char(':');
        write_val_to_sink(entry.val, state, sink);
    }
    sink.push_char('}');
}

fn write_val_to_sink<S: CanonicalSink>(val: ValRepr, state: &StreamState, sink: &mut S) {
    match val {
        ValRepr::Span(span) => {
            if let Some(slice) = state.arena.get(span.range()) {
                sink.push_str(slice);
            }
        }
        ValRepr::Map(span) => {
            if let Some(entries) = state.final_entries.get(span.range()) {
                write_entries_to_sink(entries, state, sink);
            }
        }
        ValRepr::Chunks(span) => {
            if let Some(chunks) = state.final_chunks.get(span.range()) {
                for chunk in chunks {
                    match *chunk {
                        Chunk::Span(span) => {
                            if let Some(slice) = state.arena.get(span.range()) {
                                sink.push_str(slice);
                            }
                        }
                        Chunk::Map(span) => {
                            if let Some(entries) = state.final_entries.get(span.range()) {
                                write_entries_to_sink(entries, state, sink);
                            }
                        }
                    }
                }
            }
        }
    }
}

fn sort_and_check_entries(state: &mut StreamState, entry_base: usize) -> Result<()> {
    let Some(entries) = state.entry_stack.get_mut(entry_base..) else {
        return Err(Declined);
    };
    let arena = state.arena.as_str();
    let strictly_sorted = entries.windows(2).all(|pair| {
        matches!(pair, [left, right] if key_slice(arena, left.key) < key_slice(arena, right.key))
    });
    if !strictly_sorted {
        entries.sort_unstable_by(|left, right| {
            key_slice(arena, left.key).cmp(key_slice(arena, right.key))
        });
        if entries.windows(2).any(|pair| {
            matches!(pair, [left, right] if key_slice(arena, left.key) == key_slice(arena, right.key))
        }) {
            return Err(Declined);
        }
    }
    Ok(())
}

fn serialize_arena_value<const EXACT: bool, V: Serialize + ?Sized>(
    state: &mut StreamState,
    value: &V,
) -> Result<ValRepr> {
    let chunk_base = state.chunk_stack.len();
    state.span_start = state.arena.len();
    let mut arena_target = ArenaTarget;
    value.serialize(StreamingSerializer::<ArenaTarget, EXACT> {
        target: &mut arena_target,
        state,
    })?;
    let trailing_start = state.span_start;
    let trailing_end = state.arena.len();
    let pushed = state.chunk_stack.len().saturating_sub(chunk_base);
    if pushed == 0 {
        return Ok(ValRepr::Span(Span::try_new(trailing_start, trailing_end)?));
    }
    if pushed == 1
        && trailing_start == trailing_end
        && let Some(&Chunk::Map(span)) = state.chunk_stack.get(chunk_base)
    {
        state.chunk_stack.truncate(chunk_base);
        return Ok(ValRepr::Map(span));
    }
    if trailing_end > trailing_start {
        state
            .chunk_stack
            .push(Chunk::Span(Span::try_new(trailing_start, trailing_end)?));
    }
    let final_start = state.final_chunks.len();
    if let Some(slice) = state.chunk_stack.get(chunk_base..) {
        state.final_chunks.extend_from_slice(slice);
    }
    state.chunk_stack.truncate(chunk_base);
    let final_end = state.final_chunks.len();
    Ok(ValRepr::Chunks(Span::try_new(final_start, final_end)?))
}

pub(crate) fn stream_into<S: StreamSink, T: Serialize + ?Sized>(value: &T, sink: &mut S) -> bool {
    let mut state = StreamState::default();
    let mut target = DirectSink(sink);
    value
        .serialize(StreamingSerializer::<DirectSink<'_, S>, false> {
            target: &mut target,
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

pub(crate) fn stream_exact_to_vec<T: Serialize + ?Sized>(value: &T) -> Option<Vec<u8>> {
    let mut output = String::new();
    let mut state = StreamState::default();
    let mut target = DirectSink(&mut output);
    if value
        .serialize(StreamingSerializer::<DirectSink<'_, String>, true> {
            target: &mut target,
            state: &mut state,
        })
        .is_ok()
    {
        Some(output.into_bytes())
    } else {
        None
    }
}

struct StreamingSerializer<'a, T: StreamTarget, const EXACT: bool> {
    target: &'a mut T,
    state: &'a mut StreamState,
}

impl<T: StreamTarget, const EXACT: bool> StreamingSerializer<'_, T, EXACT> {
    fn write_float<F: Serialize>(self, value: &F) -> Result<()> {
        let text = serde_json::to_string(value).map_err(|_error| Declined)?;
        if EXACT || text == "null" {
            self.target.push_str(&mut self.state.arena, &text);
        } else {
            let normalized = normalize_number_cow(&text, 0, &mut self.state.number_bytes)
                .map_err(|_error| Declined)?;
            self.target.push_str(&mut self.state.arena, &normalized);
        }
        Ok(())
    }
}

impl<'a, T: StreamTarget, const EXACT: bool> ser::Serializer for StreamingSerializer<'a, T, EXACT> {
    type Ok = ();
    type Error = Declined;
    type SerializeSeq = StreamSeq<'a, T, EXACT>;
    type SerializeTuple = StreamSeq<'a, T, EXACT>;
    type SerializeTupleStruct = StreamSeq<'a, T, EXACT>;
    type SerializeTupleVariant = StreamSeq<'a, T, EXACT>;
    type SerializeMap = StreamMap<'a, T, EXACT>;
    type SerializeStruct = StreamMap<'a, T, EXACT>;
    type SerializeStructVariant = StreamMap<'a, T, EXACT>;

    fn serialize_bool(self, value: bool) -> Result<()> {
        self.target
            .push_str(&mut self.state.arena, if value { "true" } else { "false" });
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
        self.target
            .push_str(&mut self.state.arena, format_i128(value, &mut buf));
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
        self.target
            .push_str(&mut self.state.arena, format_u128(value, &mut buf));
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
        self.target
            .write_str_val::<EXACT>(&mut self.state.arena, value.encode_utf8(&mut buf));
        Ok(())
    }

    fn serialize_str(self, value: &str) -> Result<()> {
        self.target
            .write_str_val::<EXACT>(&mut self.state.arena, value);
        Ok(())
    }

    fn serialize_bytes(self, _value: &[u8]) -> Result<()> {
        Err(Declined)
    }

    fn serialize_none(self) -> Result<()> {
        self.target.push_str(&mut self.state.arena, "null");
        Ok(())
    }

    fn serialize_some<V: Serialize + ?Sized>(self, value: &V) -> Result<()> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<()> {
        self.target.push_str(&mut self.state.arena, "null");
        Ok(())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<()> {
        self.target.push_str(&mut self.state.arena, "null");
        Ok(())
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<()> {
        self.target
            .write_str_val::<EXACT>(&mut self.state.arena, variant);
        Ok(())
    }

    fn serialize_newtype_struct<V: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &V,
    ) -> Result<()> {
        if name.starts_with("$serde_json::") {
            return Err(Declined);
        }
        value.serialize(self)
    }

    fn serialize_newtype_variant<V: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &V,
    ) -> Result<()> {
        let prev_depth = self.state.depth;
        let next_depth = prev_depth.checked_add(1).ok_or(Declined)?;
        if next_depth > MAX_DEPTH {
            return Err(Declined);
        }
        self.target.push_char(&mut self.state.arena, '{');
        self.target
            .write_str_val::<EXACT>(&mut self.state.arena, variant);
        self.target.push_char(&mut self.state.arena, ':');
        self.state.depth = next_depth;
        let result = value.serialize(StreamingSerializer::<T, EXACT> {
            target: self.target,
            state: self.state,
        });
        self.state.depth = prev_depth;
        result?;
        self.target.push_char(&mut self.state.arena, '}');
        Ok(())
    }

    fn serialize_seq(self, _len: Option<usize>) -> Result<StreamSeq<'a, T, EXACT>> {
        let prev_depth = self.state.depth;
        let next_depth = prev_depth.checked_add(1).ok_or(Declined)?;
        if next_depth > MAX_DEPTH {
            return Err(Declined);
        }
        self.state.depth = next_depth;
        self.target.push_char(&mut self.state.arena, '[');
        Ok(StreamSeq {
            target: self.target,
            state: self.state,
            first: true,
            wrap: SeqWrap::Plain,
            prev_depth,
        })
    }

    fn serialize_tuple(self, len: usize) -> Result<StreamSeq<'a, T, EXACT>> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<StreamSeq<'a, T, EXACT>> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<StreamSeq<'a, T, EXACT>> {
        let prev_depth = self.state.depth;
        let next_depth = prev_depth.checked_add(2).ok_or(Declined)?;
        if next_depth > MAX_DEPTH {
            return Err(Declined);
        }
        self.state.depth = next_depth;
        self.target.push_char(&mut self.state.arena, '{');
        self.target
            .write_str_val::<EXACT>(&mut self.state.arena, variant);
        self.target.push_str(&mut self.state.arena, ":[");
        Ok(StreamSeq {
            target: self.target,
            state: self.state,
            first: true,
            wrap: SeqWrap::TupleVariant,
            prev_depth,
        })
    }

    fn serialize_map(self, len: Option<usize>) -> Result<StreamMap<'a, T, EXACT>> {
        let prev_depth = self.state.depth;
        let next_depth = prev_depth.checked_add(1).ok_or(Declined)?;
        if next_depth > MAX_DEPTH {
            return Err(Declined);
        }
        if T::IS_ARENA {
            self.state.flush_pending_span()?;
        }
        self.state.depth = next_depth;
        if let Some(hint) = len {
            self.state.entry_stack.reserve(hint.min(MAX_RESERVE_HINT));
        }
        let entry_base = self.state.entry_stack.len();
        Ok(StreamMap {
            target: self.target,
            state: self.state,
            entry_base,
            pending_key: None,
            kind: MapKind::Plain,
            prev_depth,
        })
    }

    fn serialize_struct(self, name: &'static str, len: usize) -> Result<StreamMap<'a, T, EXACT>> {
        if name == RAW_VALUE {
            return Ok(StreamMap {
                target: self.target,
                state: self.state,
                entry_base: 0,
                pending_key: None,
                kind: MapKind::RawPending,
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
    ) -> Result<StreamMap<'a, T, EXACT>> {
        let prev_depth = self.state.depth;
        let next_depth = prev_depth.checked_add(2).ok_or(Declined)?;
        if next_depth > MAX_DEPTH {
            return Err(Declined);
        }
        self.target.push_char(&mut self.state.arena, '{');
        self.target
            .write_str_val::<EXACT>(&mut self.state.arena, variant);
        self.target.push_char(&mut self.state.arena, ':');
        if T::IS_ARENA {
            self.state.flush_pending_span()?;
        }
        self.state.depth = next_depth;
        self.state.entry_stack.reserve(len.min(MAX_RESERVE_HINT));
        let entry_base = self.state.entry_stack.len();
        Ok(StreamMap {
            target: self.target,
            state: self.state,
            entry_base,
            pending_key: None,
            kind: MapKind::StructVariant,
            prev_depth,
        })
    }
}

enum SeqWrap {
    Plain,
    TupleVariant,
}

struct StreamSeq<'a, T: StreamTarget, const EXACT: bool> {
    target: &'a mut T,
    state: &'a mut StreamState,
    first: bool,
    wrap: SeqWrap,
    prev_depth: usize,
}

impl<T: StreamTarget, const EXACT: bool> StreamSeq<'_, T, EXACT> {
    fn push<V: Serialize + ?Sized>(&mut self, value: &V) -> Result<()> {
        if !self.first {
            self.target.push_char(&mut self.state.arena, ',');
        }
        self.first = false;
        value.serialize(StreamingSerializer::<T, EXACT> {
            target: self.target,
            state: self.state,
        })
    }

    fn finish(self) {
        self.target.push_char(&mut self.state.arena, ']');
        if matches!(self.wrap, SeqWrap::TupleVariant) {
            self.target.push_char(&mut self.state.arena, '}');
        }
        self.state.depth = self.prev_depth;
    }
}

impl<T: StreamTarget, const EXACT: bool> ser::SerializeSeq for StreamSeq<'_, T, EXACT> {
    type Ok = ();
    type Error = Declined;

    fn serialize_element<V: Serialize + ?Sized>(&mut self, value: &V) -> Result<()> {
        self.push(value)
    }

    fn end(self) -> Result<()> {
        self.finish();
        Ok(())
    }
}

impl<T: StreamTarget, const EXACT: bool> ser::SerializeTuple for StreamSeq<'_, T, EXACT> {
    type Ok = ();
    type Error = Declined;

    fn serialize_element<V: Serialize + ?Sized>(&mut self, value: &V) -> Result<()> {
        self.push(value)
    }

    fn end(self) -> Result<()> {
        self.finish();
        Ok(())
    }
}

impl<T: StreamTarget, const EXACT: bool> ser::SerializeTupleStruct for StreamSeq<'_, T, EXACT> {
    type Ok = ();
    type Error = Declined;

    fn serialize_field<V: Serialize + ?Sized>(&mut self, value: &V) -> Result<()> {
        self.push(value)
    }

    fn end(self) -> Result<()> {
        self.finish();
        Ok(())
    }
}

impl<T: StreamTarget, const EXACT: bool> ser::SerializeTupleVariant for StreamSeq<'_, T, EXACT> {
    type Ok = ();
    type Error = Declined;

    fn serialize_field<V: Serialize + ?Sized>(&mut self, value: &V) -> Result<()> {
        self.push(value)
    }

    fn end(self) -> Result<()> {
        self.finish();
        Ok(())
    }
}

enum MapKind {
    Plain,
    StructVariant,
    RawPending,
    RawWritten,
}

struct StreamMap<'a, T: StreamTarget, const EXACT: bool> {
    target: &'a mut T,
    state: &'a mut StreamState,
    entry_base: usize,
    pending_key: Option<KeyRepr>,
    kind: MapKind,
    prev_depth: usize,
}

impl<T: StreamTarget, const EXACT: bool> StreamMap<'_, T, EXACT> {
    fn finish_map(self) -> Result<()> {
        let close_outer = match self.kind {
            MapKind::Plain => false,
            MapKind::StructVariant => true,
            MapKind::RawPending | MapKind::RawWritten => return Err(Declined),
        };
        if self.pending_key.is_some() {
            return Err(Declined);
        }
        sort_and_check_entries(self.state, self.entry_base)?;
        self.target.finish_map(self.state, self.entry_base)?;
        if close_outer {
            self.target.push_char(&mut self.state.arena, '}');
        }
        self.state.depth = self.prev_depth;
        Ok(())
    }
}

impl<T: StreamTarget, const EXACT: bool> ser::SerializeMap for StreamMap<'_, T, EXACT> {
    type Ok = ();
    type Error = Declined;

    fn serialize_key<K: Serialize + ?Sized>(&mut self, key: &K) -> Result<()> {
        if !matches!(self.kind, MapKind::Plain | MapKind::StructVariant)
            || self.pending_key.is_some()
        {
            return Err(Declined);
        }
        let repr = key.serialize(StreamKeySerializer::<EXACT> {
            arena: &mut self.state.arena,
        })?;
        self.pending_key = Some(repr);
        Ok(())
    }

    fn serialize_value<V: Serialize + ?Sized>(&mut self, value: &V) -> Result<()> {
        let key = self.pending_key.take().ok_or(Declined)?;
        let val = serialize_arena_value::<EXACT, _>(self.state, value)?;
        self.state.entry_stack.push(MapEntry { key, val });
        Ok(())
    }

    fn end(self) -> Result<()> {
        self.finish_map()
    }
}

impl<T: StreamTarget, const EXACT: bool> ser::SerializeStruct for StreamMap<'_, T, EXACT> {
    type Ok = ();
    type Error = Declined;

    fn serialize_field<V: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &V,
    ) -> Result<()> {
        match self.kind {
            MapKind::RawPending => {
                if key != RAW_VALUE {
                    return Err(Declined);
                }
                value.serialize(RawValueSerializer::<T, EXACT> {
                    target: self.target,
                    state: self.state,
                })?;
                self.kind = MapKind::RawWritten;
                Ok(())
            }
            MapKind::RawWritten => Err(Declined),
            MapKind::Plain | MapKind::StructVariant => {
                let key_repr = push_static_key::<EXACT>(&mut self.state.arena, key)?;
                let val = serialize_arena_value::<EXACT, _>(self.state, value)?;
                self.state.entry_stack.push(MapEntry { key: key_repr, val });
                Ok(())
            }
        }
    }

    fn end(self) -> Result<()> {
        match self.kind {
            MapKind::RawWritten => Ok(()),
            MapKind::RawPending => Err(Declined),
            MapKind::Plain | MapKind::StructVariant => self.finish_map(),
        }
    }
}

impl<T: StreamTarget, const EXACT: bool> ser::SerializeStructVariant for StreamMap<'_, T, EXACT> {
    type Ok = ();
    type Error = Declined;

    fn serialize_field<V: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &V,
    ) -> Result<()> {
        let key_repr = push_static_key::<EXACT>(&mut self.state.arena, key)?;
        let val = serialize_arena_value::<EXACT, _>(self.state, value)?;
        self.state.entry_stack.push(MapEntry { key: key_repr, val });
        Ok(())
    }

    fn end(self) -> Result<()> {
        self.finish_map()
    }
}

struct RawValueSerializer<'a, T: StreamTarget, const EXACT: bool> {
    target: &'a mut T,
    state: &'a mut StreamState,
}

impl<T: StreamTarget, const EXACT: bool> ser::Serializer for RawValueSerializer<'_, T, EXACT> {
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
        if matches!(
            text.trim_ascii_start().as_bytes().first(),
            Some(b'{' | b'[')
        ) {
            return Err(Declined);
        }
        if is_canonical_number(text) {
            if !EXACT {
                charge_number_bytes(text, 0, text.len(), &mut self.state.number_bytes)
                    .map_err(|_error| Declined)?;
            }
            self.target.push_str(&mut self.state.arena, text);
            return Ok(());
        }
        let parsed = parse_json_tokens(text.as_bytes()).map_err(|_error| Declined)?;
        match parsed {
            JsonValue::Null => self.target.push_str(&mut self.state.arena, "null"),
            JsonValue::Bool(flag) => {
                self.target
                    .push_str(&mut self.state.arena, if flag { "true" } else { "false" });
            }
            JsonValue::Number(num) => {
                if EXACT {
                    self.target.push_str(&mut self.state.arena, &num);
                } else {
                    let normalized = normalize_number_cow(&num, 0, &mut self.state.number_bytes)
                        .map_err(|_error| Declined)?;
                    self.target.push_str(&mut self.state.arena, &normalized);
                }
            }
            JsonValue::String(s) => {
                self.target
                    .write_str_val::<EXACT>(&mut self.state.arena, &s);
            }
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
    fn serialize_some<V: Serialize + ?Sized>(self, _value: &V) -> Result<()> {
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
    fn serialize_newtype_struct<V: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _value: &V,
    ) -> Result<()> {
        Err(Declined)
    }
    fn serialize_newtype_variant<V: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _value: &V,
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

struct StreamKeySerializer<'a, const EXACT: bool> {
    arena: &'a mut String,
}

impl<const EXACT: bool> ser::Serializer for StreamKeySerializer<'_, EXACT> {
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
        push_key_str::<EXACT>(self.arena, value)
    }

    fn serialize_char(self, value: char) -> Result<KeyRepr> {
        let mut encoded = [0_u8; 4];
        push_key_str::<EXACT>(self.arena, value.encode_utf8(&mut encoded))
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<KeyRepr> {
        push_static_key::<EXACT>(self.arena, variant)
    }

    fn serialize_newtype_struct<V: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &V,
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
    fn serialize_some<V: Serialize + ?Sized>(self, _value: &V) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_unit(self) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<KeyRepr> {
        Err(Declined)
    }
    fn serialize_newtype_variant<V: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _value: &V,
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
