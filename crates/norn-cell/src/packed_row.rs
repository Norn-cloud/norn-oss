use std::collections::BTreeMap;

use norn_ir::{Decimal, RuntimeObject, RuntimeValue};
use transparency_sha2::{Digest as _, Sha256};

use crate::packed_row_core::{
    PackedEntry, lookup_prop, remove_prop, upsert_prop, witness_packed_row_roundtrip,
};

const INTERNER_SEED_DOMAIN: &[u8] = b"norn.cell.packed-row.interner.seed/1\0";
const INTERNER_STEP_DOMAIN: &[u8] = b"norn.cell.packed-row.interner.step/1\0";

const TAG_SHIFT: u32 = 61_u32;
const PAYLOAD_MASK: u64 = 0x1fff_ffff_ffff_ffff_u64;
const SPAN_LEN_BITS: u32 = 31_u32;
const MAX_INLINE_OFFSET: u32 = 0x3fff_ffff_u32;
const MAX_INLINE_LEN: u32 = 0x7fff_ffff_u32;
const INLINE_INT_MIN: i64 = -1_152_921_504_606_846_976_i64;
const INLINE_INT_MAX: i64 = 1_152_921_504_606_846_975_i64;

const TAG_NULL: u64 = 0_u64;
const TAG_BOOL: u64 = 1_u64;
const TAG_INLINE_INT: u64 = 2_u64;
const TAG_TEXT_SPAN: u64 = 3_u64;
const TAG_DECIMAL_SPAN: u64 = 4_u64;
const TAG_OVERFLOW: u64 = 5_u64;
const TAG_NEW_SENTINEL: u64 = 7_u64;

#[must_use]
pub fn verify_packed_row_core_witness() -> bool {
    witness_packed_row_roundtrip()
}

fn seed_prefix_digest(namespace: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(INTERNER_SEED_DOMAIN);
    let len_bytes = u64::try_from(namespace.len())
        .unwrap_or(u64::MAX)
        .to_le_bytes();
    hasher.update(len_bytes);
    hasher.update(namespace.as_bytes());
    hasher.finalize().into()
}

fn step_prefix_digest(prev: &[u8; 32], normalized_name: &str) -> Result<[u8; 32], PackedRowError> {
    let name_len =
        u32::try_from(normalized_name.len()).map_err(|_err| PackedRowError::InternerOverflow)?;
    let mut hasher = Sha256::new();
    hasher.update(INTERNER_STEP_DOMAIN);
    hasher.update(prev);
    hasher.update(name_len.to_le_bytes());
    hasher.update(normalized_name.as_bytes());
    Ok(hasher.finalize().into())
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PackedRowError {
    #[error("packed row interner prefix digest or watermark mismatch")]
    InternerMismatch,
    #[error("property interner exceeded u32 capacity")]
    InternerOverflow,
    #[error("packed row string arena exceeded u32 capacity")]
    ArenaOverflow,
    #[error("unknown interned property id {prop_id}")]
    UnknownPropertyId { prop_id: u32 },
    #[error("duplicate NFC-normalized property key: {key}")]
    DuplicateNormalizedKey { key: String },
    #[error("corrupt string arena span ({offset}, {len})")]
    CorruptSpan { offset: u32, len: u32 },
    #[error("corrupt canonical decimal in packed arena: {text}")]
    CorruptDecimal { text: String },
    #[error("corrupt packed value tag {tag}")]
    CorruptTag { tag: u64 },
}

#[doc = r"```compile_fail,E0451
use norn_cell::packed_row::PropertyInterner;
fn forge() -> PropertyInterner {
    PropertyInterner {
        prefix_digests: Vec::new(),
        names: Vec::new(),
        ids: std::collections::BTreeMap::new(),
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_cell::packed_row::PropertyInterner;
fn tamper(mut interner: PropertyInterner) {
    interner.prefix_digests.clear();
}
```"]
#[doc = r"```compile_fail,E0277
use norn_cell::packed_row::PropertyInterner;
fn require_clone<T: Clone>() {}
fn diverge() {
    require_clone::<PropertyInterner>();
}
```"]
#[derive(Debug, PartialEq, Eq)]
pub struct PropertyInterner {
    prefix_digests: Vec<[u8; 32]>,
    names: Vec<String>,
    ids: BTreeMap<String, u32>,
}

impl PropertyInterner {
    #[must_use]
    pub fn new(namespace: &str) -> Self {
        Self {
            prefix_digests: vec![seed_prefix_digest(namespace)],
            names: Vec::new(),
            ids: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn watermark(&self) -> u32 {
        u32::try_from(self.names.len()).unwrap_or(u32::MAX)
    }

    #[must_use]
    pub fn current_prefix_digest(&self) -> [u8; 32] {
        self.prefix_digests.last().copied().unwrap_or([0_u8; 32])
    }

    #[must_use]
    pub fn prefix_digest_at(&self, watermark: u32) -> Option<[u8; 32]> {
        let idx = usize::try_from(watermark).ok()?;
        self.prefix_digests.get(idx).copied()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.names.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn intern(&mut self, name: &str) -> Result<u32, PackedRowError> {
        if let Some(&id) = self.ids.get(name) {
            return Ok(id);
        }
        let normalized = if name.is_ascii() {
            name.to_owned()
        } else {
            norn_ir::canonical::nfc(name)
        };
        if let Some(&id) = self.ids.get(&normalized) {
            return Ok(id);
        }
        let id =
            u32::try_from(self.names.len()).map_err(|_err| PackedRowError::InternerOverflow)?;
        if id == u32::MAX {
            return Err(PackedRowError::InternerOverflow);
        }
        let prev = self
            .prefix_digests
            .last()
            .ok_or(PackedRowError::InternerOverflow)?;
        let next_digest = step_prefix_digest(prev, &normalized)?;
        self.prefix_digests.push(next_digest);
        self.names.push(normalized.clone());
        self.ids.insert(normalized, id);
        Ok(id)
    }

    #[must_use]
    pub fn lookup_id(&self, name: &str) -> Option<u32> {
        if let Some(&id) = self.ids.get(name) {
            return Some(id);
        }
        if name.is_ascii() {
            return None;
        }
        let normalized = norn_ir::canonical::nfc(name);
        self.ids.get(&normalized).copied()
    }

    #[must_use]
    pub fn resolve_name(&self, id: u32) -> Option<&str> {
        let idx = usize::try_from(id).ok()?;
        self.names.get(idx).map(String::as_str)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackedValue {
    Null,
    Bool(bool),
    Int(i64),
    DecimalSpan { offset: u32, len: u32 },
    TextSpan { offset: u32, len: u32 },
    Nested(Box<RuntimeValue>),
}

fn push_arena_str(arena: &mut String, text: &str) -> Result<(u32, u32), PackedRowError> {
    let offset = u32::try_from(arena.len()).map_err(|_err| PackedRowError::ArenaOverflow)?;
    let len = u32::try_from(text.len()).map_err(|_err| PackedRowError::ArenaOverflow)?;
    offset
        .checked_add(len)
        .ok_or(PackedRowError::ArenaOverflow)?;
    arena.push_str(text);
    Ok((offset, len))
}

fn read_arena_str(arena: &str, offset: u32, len: u32) -> Result<&str, PackedRowError> {
    let start =
        usize::try_from(offset).map_err(|_err| PackedRowError::CorruptSpan { offset, len })?;
    let span_len =
        usize::try_from(len).map_err(|_err| PackedRowError::CorruptSpan { offset, len })?;
    let end = start
        .checked_add(span_len)
        .ok_or(PackedRowError::CorruptSpan { offset, len })?;
    arena
        .get(start..end)
        .ok_or(PackedRowError::CorruptSpan { offset, len })
}

fn encode_overflow(
    value: PackedValue,
    overflow: &mut Vec<PackedValue>,
) -> Result<u64, PackedRowError> {
    let idx = u64::try_from(overflow.len()).map_err(|_err| PackedRowError::ArenaOverflow)?;
    if idx > PAYLOAD_MASK {
        return Err(PackedRowError::ArenaOverflow);
    }
    overflow.push(value);
    Ok((TAG_OVERFLOW << TAG_SHIFT) | idx)
}

fn encode_span_or_overflow(
    tag: u64,
    offset: u32,
    len: u32,
    overflow: &mut Vec<PackedValue>,
) -> Result<u64, PackedRowError> {
    if offset <= MAX_INLINE_OFFSET && len <= MAX_INLINE_LEN {
        let payload = (u64::from(offset) << SPAN_LEN_BITS) | u64::from(len);
        return Ok((tag << TAG_SHIFT) | payload);
    }
    let packed = if tag == TAG_DECIMAL_SPAN {
        PackedValue::DecimalSpan { offset, len }
    } else {
        PackedValue::TextSpan { offset, len }
    };
    encode_overflow(packed, overflow)
}

fn encode_int_or_overflow(
    number: i64,
    overflow: &mut Vec<PackedValue>,
) -> Result<u64, PackedRowError> {
    if (INLINE_INT_MIN..=INLINE_INT_MAX).contains(&number) {
        let shifted = i128::from(number)
            .checked_sub(i128::from(INLINE_INT_MIN))
            .ok_or(PackedRowError::ArenaOverflow)?;
        let payload = u64::try_from(shifted).map_err(|_err| PackedRowError::ArenaOverflow)?;
        return Ok((TAG_INLINE_INT << TAG_SHIFT) | payload);
    }
    encode_overflow(PackedValue::Int(number), overflow)
}

fn pack_runtime_tag(
    value: &RuntimeValue,
    arena: &mut String,
    overflow: &mut Vec<PackedValue>,
) -> Result<u64, PackedRowError> {
    match value {
        RuntimeValue::Null => Ok(TAG_NULL << TAG_SHIFT),
        RuntimeValue::Bool(flag) => Ok((TAG_BOOL << TAG_SHIFT) | u64::from(*flag)),
        RuntimeValue::Number(decimal) => {
            if decimal.scale() == 0_u32
                && let Ok(int_val) = i64::try_from(decimal.mantissa())
            {
                return encode_int_or_overflow(int_val, overflow);
            }
            let mut buf = [0_u8; 40];
            let text = decimal.format_to_buf(&mut buf);
            let (offset, len) = push_arena_str(arena, text)?;
            encode_span_or_overflow(TAG_DECIMAL_SPAN, offset, len, overflow)
        }
        RuntimeValue::String(text) => {
            let (offset, len) = push_arena_str(arena, text)?;
            encode_span_or_overflow(TAG_TEXT_SPAN, offset, len, overflow)
        }
        RuntimeValue::Array(_) | RuntimeValue::Object(_) => {
            encode_overflow(PackedValue::Nested(Box::new(value.clone())), overflow)
        }
    }
}

fn decode_span_payload(payload: u64) -> Result<(u32, u32), PackedRowError> {
    let offset = u32::try_from(payload >> SPAN_LEN_BITS)
        .map_err(|_err| PackedRowError::CorruptTag { tag: payload })?;
    let len = u32::try_from(payload & u64::from(MAX_INLINE_LEN))
        .map_err(|_err| PackedRowError::CorruptTag { tag: payload })?;
    Ok((offset, len))
}

fn unpack_overflow(packed: &PackedValue, arena: &str) -> Result<RuntimeValue, PackedRowError> {
    match packed {
        PackedValue::Null => Ok(RuntimeValue::Null),
        PackedValue::Bool(flag) => Ok(RuntimeValue::Bool(*flag)),
        PackedValue::Int(number) => Ok(RuntimeValue::Number(Decimal::from(*number))),
        PackedValue::DecimalSpan { offset, len } => {
            let text = read_arena_str(arena, *offset, *len)?;
            let decimal = Decimal::parse(text).map_err(|_err| PackedRowError::CorruptDecimal {
                text: text.to_owned(),
            })?;
            Ok(RuntimeValue::Number(decimal))
        }
        PackedValue::TextSpan { offset, len } => Ok(RuntimeValue::String(
            read_arena_str(arena, *offset, *len)?.to_owned(),
        )),
        PackedValue::Nested(boxed) => Ok((**boxed).clone()),
    }
}

fn unpack_tag(
    val_tag: u64,
    arena: &str,
    overflow: &[PackedValue],
) -> Result<RuntimeValue, PackedRowError> {
    let tag = val_tag >> TAG_SHIFT;
    let payload = val_tag & PAYLOAD_MASK;
    match tag {
        TAG_NULL => Ok(RuntimeValue::Null),
        TAG_BOOL => Ok(RuntimeValue::Bool(payload != 0_u64)),
        TAG_INLINE_INT => {
            let raw = i128::from(payload)
                .checked_add(i128::from(INLINE_INT_MIN))
                .ok_or(PackedRowError::CorruptTag { tag: val_tag })?;
            let number =
                i64::try_from(raw).map_err(|_err| PackedRowError::CorruptTag { tag: val_tag })?;
            Ok(RuntimeValue::Number(Decimal::from(number)))
        }
        TAG_TEXT_SPAN => {
            let (offset, len) = decode_span_payload(payload)?;
            Ok(RuntimeValue::String(
                read_arena_str(arena, offset, len)?.to_owned(),
            ))
        }
        TAG_DECIMAL_SPAN => {
            let (offset, len) = decode_span_payload(payload)?;
            let text = read_arena_str(arena, offset, len)?;
            let decimal = Decimal::parse(text).map_err(|_err| PackedRowError::CorruptDecimal {
                text: text.to_owned(),
            })?;
            Ok(RuntimeValue::Number(decimal))
        }
        TAG_OVERFLOW => {
            let idx = usize::try_from(payload)
                .map_err(|_err| PackedRowError::CorruptTag { tag: val_tag })?;
            let packed = overflow
                .get(idx)
                .ok_or(PackedRowError::CorruptTag { tag: val_tag })?;
            unpack_overflow(packed, arena)
        }
        _ => Err(PackedRowError::CorruptTag { tag: val_tag }),
    }
}

fn repack_tag(
    val_tag: u64,
    old_arena: &str,
    old_overflow: &[PackedValue],
    new_arena: &mut String,
    new_overflow: &mut Vec<PackedValue>,
) -> Result<u64, PackedRowError> {
    let tag = val_tag >> TAG_SHIFT;
    let payload = val_tag & PAYLOAD_MASK;
    match tag {
        TAG_NULL | TAG_BOOL | TAG_INLINE_INT => Ok(val_tag),
        TAG_TEXT_SPAN | TAG_DECIMAL_SPAN => {
            let (offset, len) = decode_span_payload(payload)?;
            let text = read_arena_str(old_arena, offset, len)?;
            let (next_offset, next_len) = push_arena_str(new_arena, text)?;
            encode_span_or_overflow(tag, next_offset, next_len, new_overflow)
        }
        TAG_OVERFLOW => {
            let idx = usize::try_from(payload)
                .map_err(|_err| PackedRowError::CorruptTag { tag: val_tag })?;
            let packed = old_overflow
                .get(idx)
                .ok_or(PackedRowError::CorruptTag { tag: val_tag })?;
            match packed {
                PackedValue::Null => Ok(TAG_NULL << TAG_SHIFT),
                PackedValue::Bool(flag) => Ok((TAG_BOOL << TAG_SHIFT) | u64::from(*flag)),
                PackedValue::Int(number) => encode_int_or_overflow(*number, new_overflow),
                PackedValue::DecimalSpan { offset, len } => {
                    let text = read_arena_str(old_arena, *offset, *len)?;
                    let (next_offset, next_len) = push_arena_str(new_arena, text)?;
                    encode_span_or_overflow(TAG_DECIMAL_SPAN, next_offset, next_len, new_overflow)
                }
                PackedValue::TextSpan { offset, len } => {
                    let text = read_arena_str(old_arena, *offset, *len)?;
                    let (next_offset, next_len) = push_arena_str(new_arena, text)?;
                    encode_span_or_overflow(TAG_TEXT_SPAN, next_offset, next_len, new_overflow)
                }
                PackedValue::Nested(boxed) => {
                    encode_overflow(PackedValue::Nested(boxed.clone()), new_overflow)
                }
            }
        }
        _ => Err(PackedRowError::CorruptTag { tag: val_tag }),
    }
}

#[doc = r"```compile_fail,E0451
use norn_cell::packed_row::PackedRow;
fn forge() -> PackedRow {
    PackedRow {
        interner_watermark: 0,
        interner_prefix: [0; 32],
        core_keys: Vec::new().into_boxed_slice(),
        overflow: Vec::new().into_boxed_slice(),
        string_arena: String::new(),
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_cell::packed_row::PackedRow;
fn tamper(mut row: PackedRow) {
    row.interner_watermark = 99;
}
```"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackedRow {
    interner_watermark: u32,
    interner_prefix: [u8; 32],
    core_keys: Box<[PackedEntry]>,
    overflow: Box<[PackedValue]>,
    string_arena: String,
}

impl PackedRow {
    #[must_use]
    pub fn empty(interner: &PropertyInterner) -> Self {
        Self {
            interner_watermark: interner.watermark(),
            interner_prefix: interner.current_prefix_digest(),
            core_keys: Vec::new().into_boxed_slice(),
            overflow: Vec::new().into_boxed_slice(),
            string_arena: String::new(),
        }
    }

    fn check_interner(&self, interner: &PropertyInterner) -> Result<(), PackedRowError> {
        if interner.prefix_digest_at(self.interner_watermark) != Some(self.interner_prefix) {
            return Err(PackedRowError::InternerMismatch);
        }
        Ok(())
    }

    pub fn from_object(
        interner: &mut PropertyInterner,
        object: &RuntimeObject,
    ) -> Result<Self, PackedRowError> {
        let mut raw_values: Vec<&RuntimeValue> = Vec::with_capacity(object.len());
        let mut core_entries: Vec<PackedEntry> = Vec::with_capacity(object.len());
        for (key, value) in object {
            let prop_id = interner.intern(key)?;
            if lookup_prop(&core_entries, prop_id).is_some() {
                return Err(PackedRowError::DuplicateNormalizedKey {
                    key: norn_ir::canonical::nfc(key),
                });
            }
            let raw_idx =
                u64::try_from(raw_values.len()).map_err(|_err| PackedRowError::ArenaOverflow)?;
            raw_values.push(value);
            core_entries = upsert_prop(&core_entries, prop_id, raw_idx);
        }
        let watermark = interner.watermark();
        let mut string_arena = String::new();
        let mut overflow: Vec<PackedValue> = Vec::new();
        let mut core_keys: Vec<PackedEntry> = Vec::with_capacity(core_entries.len());
        for entry in core_entries {
            if entry.prop_id >= watermark {
                return Err(PackedRowError::UnknownPropertyId {
                    prop_id: entry.prop_id,
                });
            }
            let idx =
                usize::try_from(entry.val_tag).map_err(|_err| PackedRowError::ArenaOverflow)?;
            let value = raw_values
                .get(idx)
                .copied()
                .ok_or(PackedRowError::UnknownPropertyId {
                    prop_id: entry.prop_id,
                })?;
            let val_tag = pack_runtime_tag(value, &mut string_arena, &mut overflow)?;
            core_keys.push(PackedEntry {
                prop_id: entry.prop_id,
                val_tag,
            });
        }
        string_arena.shrink_to_fit();
        Ok(Self {
            interner_watermark: watermark,
            interner_prefix: interner.current_prefix_digest(),
            core_keys: core_keys.into_boxed_slice(),
            overflow: overflow.into_boxed_slice(),
            string_arena,
        })
    }

    pub fn to_object(&self, interner: &PropertyInterner) -> Result<RuntimeObject, PackedRowError> {
        self.check_interner(interner)?;
        let mut object = BTreeMap::new();
        for entry in &*self.core_keys {
            if entry.prop_id >= self.interner_watermark {
                return Err(PackedRowError::UnknownPropertyId {
                    prop_id: entry.prop_id,
                });
            }
            let name =
                interner
                    .resolve_name(entry.prop_id)
                    .ok_or(PackedRowError::UnknownPropertyId {
                        prop_id: entry.prop_id,
                    })?;
            let value = unpack_tag(entry.val_tag, &self.string_arena, &self.overflow)?;
            object.insert(name.to_owned(), value);
        }
        Ok(object)
    }

    pub fn eq_in_interner(
        &self,
        other: &Self,
        interner: &PropertyInterner,
    ) -> Result<bool, PackedRowError> {
        self.check_interner(interner)?;
        other.check_interner(interner)?;
        if self.core_keys.len() != other.core_keys.len() {
            return Ok(false);
        }
        for (left, right) in self.core_keys.iter().zip(other.core_keys.iter()) {
            if left.prop_id != right.prop_id {
                return Ok(false);
            }
            let left_val = unpack_tag(left.val_tag, &self.string_arena, &self.overflow)?;
            let right_val = unpack_tag(right.val_tag, &other.string_arena, &other.overflow)?;
            if left_val != right_val {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn get(
        &self,
        interner: &PropertyInterner,
        name: &str,
    ) -> Result<Option<RuntimeValue>, PackedRowError> {
        self.check_interner(interner)?;
        let Some(prop_id) = interner.lookup_id(name) else {
            return Ok(None);
        };
        let Some(val_tag) = lookup_prop(&self.core_keys, prop_id) else {
            return Ok(None);
        };
        Ok(Some(unpack_tag(
            val_tag,
            &self.string_arena,
            &self.overflow,
        )?))
    }

    pub fn get_by_id(
        &self,
        interner: &PropertyInterner,
        prop_id: u32,
    ) -> Result<Option<RuntimeValue>, PackedRowError> {
        self.check_interner(interner)?;
        let Some(val_tag) = lookup_prop(&self.core_keys, prop_id) else {
            return Ok(None);
        };
        Ok(Some(unpack_tag(
            val_tag,
            &self.string_arena,
            &self.overflow,
        )?))
    }

    pub fn get_str(
        &self,
        interner: &PropertyInterner,
        name: &str,
    ) -> Result<Option<&str>, PackedRowError> {
        self.check_interner(interner)?;
        let Some(prop_id) = interner.lookup_id(name) else {
            return Ok(None);
        };
        let Some(val_tag) = lookup_prop(&self.core_keys, prop_id) else {
            return Ok(None);
        };
        let tag = val_tag >> TAG_SHIFT;
        let payload = val_tag & PAYLOAD_MASK;
        match tag {
            TAG_TEXT_SPAN => {
                let (offset, len) = decode_span_payload(payload)?;
                Ok(Some(read_arena_str(&self.string_arena, offset, len)?))
            }
            TAG_OVERFLOW => {
                let idx = usize::try_from(payload)
                    .map_err(|_err| PackedRowError::CorruptTag { tag: val_tag })?;
                let packed = self
                    .overflow
                    .get(idx)
                    .ok_or(PackedRowError::CorruptTag { tag: val_tag })?;
                match packed {
                    PackedValue::TextSpan { offset, len } => {
                        Ok(Some(read_arena_str(&self.string_arena, *offset, *len)?))
                    }
                    PackedValue::Null
                    | PackedValue::Bool(_)
                    | PackedValue::Int(_)
                    | PackedValue::DecimalSpan { .. }
                    | PackedValue::Nested(_) => Ok(None),
                }
            }
            TAG_NULL | TAG_BOOL | TAG_INLINE_INT | TAG_DECIMAL_SPAN => Ok(None),
            _ => Err(PackedRowError::CorruptTag { tag: val_tag }),
        }
    }

    pub fn upsert(
        &self,
        interner: &mut PropertyInterner,
        name: &str,
        value: &RuntimeValue,
    ) -> Result<Self, PackedRowError> {
        self.check_interner(interner)?;
        let prop_id = interner.intern(name)?;
        let sentinel = TAG_NEW_SENTINEL << TAG_SHIFT;
        let next_core = upsert_prop(&self.core_keys, prop_id, sentinel);
        let watermark = interner.watermark();
        let mut next_arena = String::new();
        let mut next_overflow: Vec<PackedValue> = Vec::new();
        let mut next_keys: Vec<PackedEntry> = Vec::with_capacity(next_core.len());
        for entry in next_core {
            if entry.prop_id >= watermark {
                return Err(PackedRowError::UnknownPropertyId {
                    prop_id: entry.prop_id,
                });
            }
            let val_tag = if entry.val_tag == sentinel {
                pack_runtime_tag(value, &mut next_arena, &mut next_overflow)?
            } else {
                repack_tag(
                    entry.val_tag,
                    &self.string_arena,
                    &self.overflow,
                    &mut next_arena,
                    &mut next_overflow,
                )?
            };
            next_keys.push(PackedEntry {
                prop_id: entry.prop_id,
                val_tag,
            });
        }
        next_arena.shrink_to_fit();
        Ok(Self {
            interner_watermark: watermark,
            interner_prefix: interner.current_prefix_digest(),
            core_keys: next_keys.into_boxed_slice(),
            overflow: next_overflow.into_boxed_slice(),
            string_arena: next_arena,
        })
    }

    pub fn remove(&self, interner: &PropertyInterner, name: &str) -> Result<Self, PackedRowError> {
        self.check_interner(interner)?;
        let Some(prop_id) = interner.lookup_id(name) else {
            return Ok(self.clone());
        };
        let next_core = remove_prop(&self.core_keys, prop_id);
        let mut next_arena = String::new();
        let mut next_overflow: Vec<PackedValue> = Vec::new();
        let mut next_keys: Vec<PackedEntry> = Vec::with_capacity(next_core.len());
        for entry in next_core {
            if entry.prop_id >= self.interner_watermark {
                return Err(PackedRowError::UnknownPropertyId {
                    prop_id: entry.prop_id,
                });
            }
            let val_tag = repack_tag(
                entry.val_tag,
                &self.string_arena,
                &self.overflow,
                &mut next_arena,
                &mut next_overflow,
            )?;
            next_keys.push(PackedEntry {
                prop_id: entry.prop_id,
                val_tag,
            });
        }
        next_arena.shrink_to_fit();
        Ok(Self {
            interner_watermark: self.interner_watermark,
            interner_prefix: self.interner_prefix,
            core_keys: next_keys.into_boxed_slice(),
            overflow: next_overflow.into_boxed_slice(),
            string_arena: next_arena,
        })
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.core_keys.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.core_keys.is_empty()
    }

    #[must_use]
    pub const fn arena_bytes(&self) -> usize {
        self.string_arena.len()
    }

    #[must_use]
    pub const fn interner_watermark(&self) -> u32 {
        self.interner_watermark
    }

    #[must_use]
    pub const fn interner_prefix(&self) -> [u8; 32] {
        self.interner_prefix
    }

    #[must_use]
    pub fn heap_allocation_count(&self) -> usize {
        let mut count = usize::from(!self.core_keys.is_empty())
            .saturating_add(usize::from(!self.overflow.is_empty()))
            .saturating_add(usize::from(!self.string_arena.is_empty()));
        for value in &*self.overflow {
            if matches!(value, PackedValue::Nested(_)) {
                count = count.saturating_add(1_usize);
            }
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_object() -> RuntimeObject {
        let mut nested_obj = BTreeMap::new();
        nested_obj.insert("tier".to_owned(), RuntimeValue::String("gold".to_owned()));
        nested_obj.insert(
            "seats".to_owned(),
            RuntimeValue::Number(Decimal::from(42_i64)),
        );

        let mut obj = BTreeMap::new();
        obj.insert("id".to_owned(), RuntimeValue::String("inv-0001".to_owned()));
        obj.insert("active".to_owned(), RuntimeValue::Bool(true));
        obj.insert("deleted_at".to_owned(), RuntimeValue::Null);
        obj.insert(
            "count".to_owned(),
            RuntimeValue::Number(Decimal::from(7_i64)),
        );
        obj.insert(
            "negative".to_owned(),
            RuntimeValue::Number(Decimal::from(-987_654_321_i64)),
        );
        obj.insert(
            "max_i64".to_owned(),
            RuntimeValue::Number(Decimal::from(i64::MAX)),
        );
        obj.insert(
            "min_i64".to_owned(),
            RuntimeValue::Number(Decimal::from(i64::MIN)),
        );
        obj.insert(
            "amount".to_owned(),
            RuntimeValue::Number(Decimal::parse("12345.6789").expect("valid decimal")),
        );
        obj.insert(
            "big_amount".to_owned(),
            RuntimeValue::Number(
                Decimal::parse("99999999999999999999.1234").expect("valid big decimal"),
            ),
        );
        obj.insert(
            "cafe\u{0301}".to_owned(),
            RuntimeValue::String("espresso".to_owned()),
        );
        obj.insert(
            "tags".to_owned(),
            RuntimeValue::Array(vec![
                RuntimeValue::String("priority".to_owned()),
                RuntimeValue::Number(Decimal::from(1_i64)),
            ]),
        );
        obj.insert("meta".to_owned(), RuntimeValue::Object(nested_obj));
        obj
    }

    #[test]
    fn roundtrip_object_with_nfc_keys_decimals_strings_and_nested() {
        let mut interner = PropertyInterner::new("pack.billing/v1");
        let original = sample_object();
        let row = PackedRow::from_object(&mut interner, &original).expect("pack object");
        assert_eq!(row.len(), original.len());

        assert_eq!(
            row.get_str(&interner, "caf\u{00e9}")
                .expect("lookup nfc key"),
            Some("espresso")
        );
        assert_eq!(
            row.get_str(&interner, "cafe\u{0301}")
                .expect("lookup nfd key"),
            Some("espresso")
        );
        assert_eq!(
            row.get(&interner, "negative").expect("lookup negative int"),
            Some(RuntimeValue::Number(Decimal::from(-987_654_321_i64)))
        );
        assert_eq!(
            row.get(&interner, "max_i64").expect("lookup max_i64"),
            Some(RuntimeValue::Number(Decimal::from(i64::MAX)))
        );
        assert_eq!(
            row.get(&interner, "min_i64").expect("lookup min_i64"),
            Some(RuntimeValue::Number(Decimal::from(i64::MIN)))
        );
        assert_eq!(
            row.get(&interner, "amount").expect("lookup decimal"),
            Some(RuntimeValue::Number(
                Decimal::parse("12345.6789").expect("valid decimal")
            ))
        );
        assert_eq!(
            row.get(&interner, "big_amount")
                .expect("lookup big decimal"),
            Some(RuntimeValue::Number(
                Decimal::parse("99999999999999999999.1234").expect("valid big decimal")
            ))
        );
        assert_eq!(row.get(&interner, "missing").expect("lookup missing"), None);

        let unpacked = row.to_object(&interner).expect("unpack object");
        let original_canonical = RuntimeValue::Object(original)
            .canonical_json()
            .expect("canonical original");
        let unpacked_canonical = RuntimeValue::Object(unpacked)
            .canonical_json()
            .expect("canonical unpacked");
        assert_eq!(original_canonical, unpacked_canonical);
    }

    #[test]
    fn duplicate_nfc_keys_fail_closed() {
        let mut interner = PropertyInterner::new("pack.nfc/v1");
        let mut obj = BTreeMap::new();
        obj.insert(
            "cafe\u{0301}".to_owned(),
            RuntimeValue::String("a".to_owned()),
        );
        obj.insert(
            "caf\u{00e9}".to_owned(),
            RuntimeValue::String("b".to_owned()),
        );

        let err = PackedRow::from_object(&mut interner, &obj)
            .expect_err("duplicate NFC keys must fail closed");
        assert_eq!(
            err,
            PackedRowError::DuplicateNormalizedKey {
                key: "caf\u{00e9}".to_owned(),
            }
        );
    }

    #[test]
    fn upsert_and_remove_preserve_exact_map_equivalence_and_compact_arena() {
        let mut interner = PropertyInterner::new("pack.orders/v1");
        let mut expected = BTreeMap::new();
        expected.insert(
            "note".to_owned(),
            RuntimeValue::String("a very long initial memo that occupies arena bytes".to_owned()),
        );
        expected.insert("qty".to_owned(), RuntimeValue::Number(Decimal::from(3_i64)));

        let row0 = PackedRow::from_object(&mut interner, &expected).expect("pack");
        let initial_arena = row0.arena_bytes();

        let row1 = row0
            .upsert(
                &mut interner,
                "note",
                &RuntimeValue::String("ok".to_owned()),
            )
            .expect("overwrite note");
        expected.insert("note".to_owned(), RuntimeValue::String("ok".to_owned()));
        assert!(row1.arena_bytes() < initial_arena);
        assert_eq!(row1.to_object(&interner).expect("to_object"), expected);

        let row2 = row1
            .upsert(&mut interner, "approved", &RuntimeValue::Bool(true))
            .expect("insert approved");
        expected.insert("approved".to_owned(), RuntimeValue::Bool(true));
        assert_eq!(row2.to_object(&interner).expect("to_object"), expected);
        assert!(
            row0.to_object(&interner).is_ok(),
            "older watermark remains valid after monotonic interner append"
        );

        let row3 = row2.remove(&interner, "qty").expect("remove qty");
        expected.remove("qty");
        assert_eq!(row3.to_object(&interner).expect("to_object"), expected);
        assert_eq!(row3.get(&interner, "qty").expect("removed qty"), None);

        let row3_rebuilt = PackedRow::from_object(&mut interner, &expected).expect("repack");
        assert!(
            row3.eq_in_interner(&row3_rebuilt, &interner)
                .expect("logical equality across valid watermarks")
        );
    }

    #[test]
    fn same_namespace_opposite_order_interners_fail_closed() {
        let mut interner_a = PropertyInterner::new("pack.hr/v1");
        interner_a.intern("salary").expect("intern salary");
        interner_a.intern("public_age").expect("intern public_age");

        let mut interner_b = PropertyInterner::new("pack.hr/v1");
        interner_b.intern("public_age").expect("intern public_age");
        interner_b.intern("salary").expect("intern salary");

        let mut obj = BTreeMap::new();
        obj.insert(
            "salary".to_owned(),
            RuntimeValue::Number(Decimal::from(9_i64)),
        );
        obj.insert(
            "public_age".to_owned(),
            RuntimeValue::Number(Decimal::from(3_i64)),
        );
        let row_a = PackedRow::from_object(&mut interner_a, &obj).expect("pack with a");
        let row_b = PackedRow::from_object(&mut interner_b, &obj).expect("pack with b");

        assert_ne!(row_a, row_b);
        assert_eq!(
            row_a.get(&interner_b, "public_age"),
            Err(PackedRowError::InternerMismatch)
        );
        assert_eq!(
            row_a.get_by_id(&interner_b, 0_u32),
            Err(PackedRowError::InternerMismatch)
        );
        assert_eq!(
            row_a.to_object(&interner_b),
            Err(PackedRowError::InternerMismatch)
        );
        assert_eq!(
            row_a.upsert(&mut interner_b, "salary", &RuntimeValue::Null),
            Err(PackedRowError::InternerMismatch)
        );
        assert_eq!(
            row_a.remove(&interner_b, "salary"),
            Err(PackedRowError::InternerMismatch)
        );
        assert_eq!(
            row_a.eq_in_interner(&row_b, &interner_b),
            Err(PackedRowError::InternerMismatch)
        );
    }

    #[test]
    fn cross_namespace_interner_mismatch_fails_closed() {
        let mut billing = PropertyInterner::new("pack.billing/v1");
        let mut hr = PropertyInterner::new("pack.hr/v1");
        let mut obj = BTreeMap::new();
        obj.insert("status".to_owned(), RuntimeValue::String("paid".to_owned()));
        let row = PackedRow::from_object(&mut billing, &obj).expect("pack");
        let status_id = billing.lookup_id("status").expect("status id");

        assert_eq!(
            row.get(&hr, "status"),
            Err(PackedRowError::InternerMismatch)
        );
        assert_eq!(
            row.get_by_id(&hr, status_id),
            Err(PackedRowError::InternerMismatch)
        );
        assert_eq!(
            row.get_str(&hr, "status"),
            Err(PackedRowError::InternerMismatch)
        );
        assert_eq!(row.to_object(&hr), Err(PackedRowError::InternerMismatch));
        assert_eq!(
            row.upsert(&mut hr, "status", &RuntimeValue::Bool(false)),
            Err(PackedRowError::InternerMismatch)
        );
        assert_eq!(
            row.remove(&hr, "status"),
            Err(PackedRowError::InternerMismatch)
        );
    }

    #[test]
    fn flat_row_uses_at_most_two_heap_allocations() {
        let mut interner = PropertyInterner::new("pack.ledger/v1");
        let mut obj = BTreeMap::new();
        for idx in 0_usize..16_usize {
            let key = format!("field_{idx:02}");
            let value = if idx.checked_rem(4_usize).unwrap_or(0_usize) == 0_usize {
                RuntimeValue::Number(Decimal::from(i64::try_from(idx).expect("fits i64")))
            } else if idx.checked_rem(4_usize).unwrap_or(0_usize) == 1_usize {
                RuntimeValue::Bool(true)
            } else {
                RuntimeValue::String(format!("payload-value-{idx:02}"))
            };
            obj.insert(key, value);
        }
        let row = PackedRow::from_object(&mut interner, &obj).expect("pack 16 fields");
        assert_eq!(row.len(), 16_usize);
        assert_eq!(row.heap_allocation_count(), 2_usize);
        assert_eq!(row.to_object(&interner).expect("roundtrip"), obj);
    }

    #[test]
    fn core_witness_executes_cleanly() {
        assert!(verify_packed_row_core_witness());
    }
}
