//! Adaptive columnar compression codecs (Plain, RLE, Dictionary, `BitPacked`,
//! Prefix) for `VTXF` Vortex column chunks.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use super::bitpack::{
    add_i128_u128, bits_needed_u64, bits_needed_u128, pack_bits_u64, pack_bits_u128,
    pack_validity_bitmap, unpack_bits_u64, unpack_bits_u128, unpack_validity_bitmap,
};
use super::{VortexColumnData, VortexColumnType, VortexEncoding, VortexError};

pub(super) fn encode_column_chunk(
    col: &VortexColumnData,
) -> Result<(VortexEncoding, u64, Vec<u8>), VortexError> {
    let mut payload = Vec::new();
    match col {
        VortexColumnData::Utf8(values) => {
            let (null_count, present) = split_nulls(values, &mut payload)?;
            let encoding = encode_utf8_values(&present, &mut payload)?;
            Ok((encoding, null_count, payload))
        }
        VortexColumnData::Decimal128 { values, .. } => {
            let (null_count, present) = split_nulls_copy(values, &mut payload)?;
            let encoding = encode_i128_values(&present, &mut payload)?;
            Ok((encoding, null_count, payload))
        }
        VortexColumnData::Boolean(values) => {
            let (null_count, present) = split_nulls_copy(values, &mut payload)?;
            let encoding = encode_bool_values(&present, &mut payload)?;
            Ok((encoding, null_count, payload))
        }
        VortexColumnData::Int64(values) => {
            let (null_count, present) = split_nulls_copy(values, &mut payload)?;
            let encoding = encode_i64_values(&present, &mut payload)?;
            Ok((encoding, null_count, payload))
        }
        VortexColumnData::UInt64(values) => {
            let (null_count, present) = split_nulls_copy(values, &mut payload)?;
            let encoding = encode_u64_values(&present, &mut payload)?;
            Ok((encoding, null_count, payload))
        }
        VortexColumnData::Int32(values) => {
            let (null_count, present) = split_nulls_copy(values, &mut payload)?;
            let widened: Vec<i64> = present.iter().map(|&v| i64::from(v)).collect();
            let encoding = encode_i64_values(&widened, &mut payload)?;
            Ok((encoding, null_count, payload))
        }
    }
}

pub(super) fn decode_column_chunk(
    slice: &[u8],
    column_type: &VortexColumnType,
    encoding: VortexEncoding,
    row_count: usize,
    null_count: u64,
) -> Result<VortexColumnData, VortexError> {
    decode_column_chunk_bounded(
        slice,
        column_type,
        encoding,
        row_count,
        null_count,
        usize::MAX,
    )
}

#[doc(hidden)]
pub fn decode_column_chunk_bounded(
    slice: &[u8],
    column_type: &VortexColumnType,
    encoding: VortexEncoding,
    row_count: usize,
    null_count: u64,
    text_budget: usize,
) -> Result<VortexColumnData, VortexError> {
    let mut cursor = Cursor::new(slice);
    let validity = if null_count > 0 {
        let bitmap = cursor.take(row_count.div_ceil(8))?;
        Some(unpack_validity_bitmap(bitmap, row_count)?)
    } else {
        None
    };
    let present_count = match &validity {
        Some(bits) => bits.iter().filter(|&&v| v).count(),
        None => row_count,
    };
    let actual_nulls = u64::try_from(row_count.saturating_sub(present_count))
        .map_err(|_err| VortexError::CorruptContainer("null count overflow".to_owned()))?;
    if actual_nulls != null_count {
        return Err(VortexError::CorruptContainer(
            "validity bitmap null count mismatch".to_owned(),
        ));
    }

    match column_type {
        VortexColumnType::Utf8 => {
            let present = decode_utf8_values(&mut cursor, encoding, present_count, text_budget)?;
            Ok(VortexColumnData::Utf8(merge_nulls(
                validity.as_deref(),
                present,
                row_count,
            )?))
        }
        VortexColumnType::Decimal128 { precision, scale } => {
            let present = decode_i128_values(&mut cursor, encoding, present_count)?;
            Ok(VortexColumnData::Decimal128 {
                precision: *precision,
                scale: *scale,
                values: merge_nulls(validity.as_deref(), present, row_count)?,
            })
        }
        VortexColumnType::Boolean => {
            let present = decode_bool_values(&mut cursor, encoding, present_count)?;
            Ok(VortexColumnData::Boolean(merge_nulls(
                validity.as_deref(),
                present,
                row_count,
            )?))
        }
        VortexColumnType::Int64 => {
            let present = decode_i64_values(&mut cursor, encoding, present_count)?;
            Ok(VortexColumnData::Int64(merge_nulls(
                validity.as_deref(),
                present,
                row_count,
            )?))
        }
        VortexColumnType::UInt64 => {
            let present = decode_u64_values(&mut cursor, encoding, present_count)?;
            Ok(VortexColumnData::UInt64(merge_nulls(
                validity.as_deref(),
                present,
                row_count,
            )?))
        }
        VortexColumnType::Int32 => {
            let present = decode_i64_values(&mut cursor, encoding, present_count)?;
            let narrowed: Vec<i32> = present
                .into_iter()
                .map(|v| {
                    i32::try_from(v).map_err(|_err| {
                        VortexError::CorruptContainer("i32 value out of range".to_owned())
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(VortexColumnData::Int32(merge_nulls(
                validity.as_deref(),
                narrowed,
                row_count,
            )?))
        }
    }
}

fn write_varint(out: &mut Vec<u8>, value: usize) -> Result<(), VortexError> {
    let mut remaining = u64::try_from(value)
        .map_err(|_err| VortexError::CorruptContainer("varint length overflow".to_owned()))?;
    loop {
        let low = u8::try_from(remaining & 0x7F).unwrap_or(0);
        remaining = remaining.wrapping_shr(7);
        if remaining == 0 {
            out.push(low);
            return Ok(());
        }
        out.push(low | 0x80);
    }
}

fn read_varint(cursor: &mut Cursor<'_>) -> Result<usize, VortexError> {
    let mut result = 0_u64;
    let mut shift = 0_u32;
    loop {
        let byte = cursor.read_u8()?;
        if shift >= 64 || (shift == 63 && (byte & 0x7F) > 1) {
            return Err(VortexError::CorruptContainer("varint overflow".to_owned()));
        }
        result |= u64::from(byte & 0x7F).wrapping_shl(shift);
        if (byte & 0x80) == 0 {
            return usize::try_from(result).map_err(|_err| {
                VortexError::CorruptContainer("varint length overflow".to_owned())
            });
        }
        shift = shift.saturating_add(7);
    }
}

fn split_nulls<'a, T>(
    values: &'a [Option<T>],
    out: &mut Vec<u8>,
) -> Result<(u64, Vec<&'a T>), VortexError> {
    let mut valid = Vec::with_capacity(values.len());
    let mut present = Vec::with_capacity(values.len());
    let mut nulls = 0_u64;
    for item in values {
        if let Some(v) = item {
            valid.push(true);
            present.push(v);
        } else {
            valid.push(false);
            nulls = nulls.saturating_add(1);
        }
    }
    if nulls > 0 {
        out.extend_from_slice(&pack_validity_bitmap(&valid));
    }
    let _fits = usize::try_from(nulls)
        .map_err(|_err| VortexError::CorruptContainer("null count overflow".to_owned()))?;
    Ok((nulls, present))
}

fn split_nulls_copy<T: Copy>(
    values: &[Option<T>],
    out: &mut Vec<u8>,
) -> Result<(u64, Vec<T>), VortexError> {
    let (nulls, refs) = split_nulls(values, out)?;
    Ok((nulls, refs.into_iter().copied().collect()))
}

fn write_u32_le(out: &mut Vec<u8>, value: usize) -> Result<(), VortexError> {
    let val = u32::try_from(value)
        .map_err(|_err| VortexError::CorruptContainer("u32 length overflow".to_owned()))?;
    out.extend_from_slice(&val.to_le_bytes());
    Ok(())
}

fn collect_runs<T: Copy + Eq>(values: &[T]) -> Vec<(T, u32)> {
    let mut runs: Vec<(T, u32)> = Vec::new();
    for &value in values {
        if let Some(last) = runs.last_mut()
            && last.0 == value
            && last.1 < u32::MAX
        {
            last.1 = last.1.saturating_add(1);
            continue;
        }
        runs.push((value, 1));
    }
    runs
}

fn common_prefix_len(left: &[u8], right: &[u8]) -> usize {
    left.iter()
        .zip(right.iter())
        .take_while(|(a, b)| a == b)
        .count()
}

fn common_suffix_len(values: &[&String]) -> usize {
    let Some(first) = values.first().map(|value| value.as_bytes()) else {
        return 0;
    };
    let mut suffix = first.len();
    for value in values.iter().skip(1) {
        let bytes = value.as_bytes();
        suffix = first
            .iter()
            .rev()
            .zip(bytes.iter().rev())
            .take(suffix)
            .take_while(|(a, b)| a == b)
            .count();
        if suffix == 0 {
            break;
        }
    }
    suffix
}

fn encode_prefix_utf8(values: &[&String]) -> Result<Vec<u8>, VortexError> {
    let suffix_len = common_suffix_len(values);
    let suffix = values
        .first()
        .and_then(|first| {
            let bytes = first.as_bytes();
            bytes.get(bytes.len().saturating_sub(suffix_len)..)
        })
        .unwrap_or_default();
    let mut encoded = Vec::new();
    write_varint(&mut encoded, suffix.len())?;
    encoded.extend_from_slice(suffix);
    let mut prev: &[u8] = &[];
    for value in values {
        let bytes = value.as_bytes();
        let body = bytes
            .get(..bytes.len().saturating_sub(suffix_len))
            .unwrap_or_default();
        let shared = common_prefix_len(prev, body);
        let rest = body.get(shared..).unwrap_or_default();
        write_varint(&mut encoded, shared)?;
        write_varint(&mut encoded, rest.len())?;
        encoded.extend_from_slice(rest);
        prev = body;
    }
    Ok(encoded)
}

fn encode_utf8_values(
    values: &[&String],
    out: &mut Vec<u8>,
) -> Result<VortexEncoding, VortexError> {
    if values.is_empty() {
        return Ok(VortexEncoding::Plain);
    }
    let plain_bytes = values.iter().fold(0_usize, |acc, val| {
        acc.saturating_add(4).saturating_add(val.len())
    });
    let mut dict: BTreeMap<&str, u64> = BTreeMap::new();
    let mut unique: Vec<&str> = Vec::new();
    for val in values {
        let key = val.as_str();
        if let Entry::Vacant(entry) = dict.entry(key) {
            let id = u64::try_from(unique.len())
                .map_err(|_err| VortexError::CorruptContainer("dictionary overflow".to_owned()))?;
            entry.insert(id);
            unique.push(key);
        }
    }
    let dict_candidate = if unique.len().saturating_mul(2) <= values.len() {
        let bit_width = bits_needed_u64(u64::try_from(unique.len().saturating_sub(1)).unwrap_or(0));
        let dict_entries_bytes = unique.iter().fold(0_usize, |acc, entry| {
            acc.saturating_add(4).saturating_add(entry.len())
        });
        let packed_bytes = values
            .len()
            .saturating_mul(usize::from(bit_width))
            .div_ceil(8);
        let dict_bytes = 5_usize
            .saturating_add(dict_entries_bytes)
            .saturating_add(packed_bytes);
        Some((dict_bytes, bit_width))
    } else {
        None
    };
    let prefix_payload = encode_prefix_utf8(values)?;
    if let Some((dict_bytes, bit_width)) = dict_candidate
        && dict_bytes <= prefix_payload.len()
        && dict_bytes < plain_bytes
    {
        write_u32_le(out, unique.len())?;
        for entry in &unique {
            write_u32_le(out, entry.len())?;
            out.extend_from_slice(entry.as_bytes());
        }
        out.push(bit_width);
        let codes: Vec<u64> = values
            .iter()
            .map(|val| dict.get(val.as_str()).copied().unwrap_or(0))
            .collect();
        out.extend_from_slice(&pack_bits_u64(&codes, bit_width));
        return Ok(VortexEncoding::Dictionary);
    }
    if prefix_payload.len() < plain_bytes {
        out.extend_from_slice(&prefix_payload);
        return Ok(VortexEncoding::Prefix);
    }
    for val in values {
        write_u32_le(out, val.len())?;
        out.extend_from_slice(val.as_bytes());
    }
    Ok(VortexEncoding::Plain)
}

fn build_i128_dict(values: &[i128]) -> Result<(BTreeMap<i128, u64>, Vec<i128>), VortexError> {
    let mut dict: BTreeMap<i128, u64> = BTreeMap::new();
    let mut unique: Vec<i128> = Vec::new();
    for &val in values {
        if let Entry::Vacant(entry) = dict.entry(val) {
            let id = u64::try_from(unique.len())
                .map_err(|_err| VortexError::CorruptContainer("dictionary overflow".to_owned()))?;
            entry.insert(id);
            unique.push(val);
        }
    }
    Ok((dict, unique))
}

fn write_i128_dict(
    values: &[i128],
    dict: &BTreeMap<i128, u64>,
    unique: &[i128],
    bit_width: u8,
    out: &mut Vec<u8>,
) -> Result<(), VortexError> {
    write_u32_le(out, unique.len())?;
    for &entry in unique {
        out.extend_from_slice(&entry.to_le_bytes());
    }
    out.push(bit_width);
    let codes: Vec<u64> = values
        .iter()
        .map(|v| dict.get(v).copied().unwrap_or(0))
        .collect();
    out.extend_from_slice(&pack_bits_u64(&codes, bit_width));
    Ok(())
}

fn encode_i128_values(values: &[i128], out: &mut Vec<u8>) -> Result<VortexEncoding, VortexError> {
    let Some((&min_v, &max_v)) = values.iter().min().zip(values.iter().max()) else {
        return Ok(VortexEncoding::Plain);
    };
    let plain_bytes = values.len().saturating_mul(16);
    let runs = collect_runs(values);
    let rle_bytes = 4_usize.saturating_add(runs.len().saturating_mul(20));
    let bp_width = bits_needed_u128(max_v.abs_diff(min_v));
    let bp_bytes = 17_usize.saturating_add(
        values
            .len()
            .saturating_mul(usize::from(bp_width))
            .div_ceil(8),
    );

    let (dict, unique) = build_i128_dict(values)?;
    let dict_candidate = (unique.len().saturating_mul(2) <= values.len()).then(|| {
        let bit_width = bits_needed_u64(u64::try_from(unique.len().saturating_sub(1)).unwrap_or(0));
        let dict_bytes = 5_usize
            .saturating_add(unique.len().saturating_mul(16))
            .saturating_add(
                values
                    .len()
                    .saturating_mul(usize::from(bit_width))
                    .div_ceil(8),
            );
        (dict_bytes, bit_width)
    });

    let mut best_encoding = VortexEncoding::Plain;
    let mut best_bytes = plain_bytes;
    if rle_bytes < best_bytes {
        best_encoding = VortexEncoding::Rle;
        best_bytes = rle_bytes;
    }
    if let Some((dict_bytes, _)) = dict_candidate
        && dict_bytes < best_bytes
    {
        best_encoding = VortexEncoding::Dictionary;
        best_bytes = dict_bytes;
    }
    if bp_bytes < best_bytes {
        best_encoding = VortexEncoding::BitPacked;
    }

    match best_encoding {
        VortexEncoding::Rle => {
            write_u32_le(out, runs.len())?;
            for (val, count) in runs {
                out.extend_from_slice(&val.to_le_bytes());
                out.extend_from_slice(&count.to_le_bytes());
            }
            Ok(VortexEncoding::Rle)
        }
        VortexEncoding::Dictionary => {
            let bit_width = dict_candidate.map_or(0, |(_, bw)| bw);
            write_i128_dict(values, &dict, &unique, bit_width, out)?;
            Ok(VortexEncoding::Dictionary)
        }
        VortexEncoding::BitPacked => {
            out.extend_from_slice(&min_v.to_le_bytes());
            out.push(bp_width);
            let deltas: Vec<u128> = values.iter().map(|&v| v.abs_diff(min_v)).collect();
            out.extend_from_slice(&pack_bits_u128(&deltas, bp_width));
            Ok(VortexEncoding::BitPacked)
        }
        VortexEncoding::Plain | VortexEncoding::Prefix => {
            for &val in values {
                out.extend_from_slice(&val.to_le_bytes());
            }
            Ok(VortexEncoding::Plain)
        }
    }
}

fn encode_bool_values(values: &[bool], out: &mut Vec<u8>) -> Result<VortexEncoding, VortexError> {
    let runs = collect_runs(values);
    let rle_bytes = 4_usize.saturating_add(runs.len().saturating_mul(5));
    if !values.is_empty() && rle_bytes < values.len().div_ceil(8) {
        write_u32_le(out, runs.len())?;
        for (val, count) in runs {
            out.push(u8::from(val));
            out.extend_from_slice(&count.to_le_bytes());
        }
        return Ok(VortexEncoding::Rle);
    }
    out.extend_from_slice(&pack_validity_bitmap(values));
    Ok(VortexEncoding::Plain)
}

fn encode_i64_values(values: &[i64], out: &mut Vec<u8>) -> Result<VortexEncoding, VortexError> {
    if values.is_empty() {
        return Ok(VortexEncoding::Plain);
    }
    let plain_bytes = values.len().saturating_mul(8);
    let runs = collect_runs(values);
    let rle_bytes = 4_usize.saturating_add(runs.len().saturating_mul(12));
    let bitpacked = values
        .iter()
        .min()
        .zip(values.iter().max())
        .and_then(|(&min_v, &max_v)| {
            let bit_width = bits_needed_u64(max_v.abs_diff(min_v));
            (bit_width < 64).then(|| {
                let bp_bytes = 9_usize.saturating_add(
                    values
                        .len()
                        .saturating_mul(usize::from(bit_width))
                        .div_ceil(8),
                );
                (bp_bytes, min_v, bit_width)
            })
        });
    if let Some((bp_bytes, min_v, bit_width)) = bitpacked
        && bp_bytes <= rle_bytes
        && bp_bytes < plain_bytes
    {
        out.extend_from_slice(&min_v.to_le_bytes());
        out.push(bit_width);
        let deltas: Vec<u64> = values.iter().map(|&v| v.abs_diff(min_v)).collect();
        out.extend_from_slice(&pack_bits_u64(&deltas, bit_width));
        return Ok(VortexEncoding::BitPacked);
    }
    if rle_bytes < plain_bytes {
        write_u32_le(out, runs.len())?;
        for (val, count) in runs {
            out.extend_from_slice(&val.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
        }
        return Ok(VortexEncoding::Rle);
    }
    for &val in values {
        out.extend_from_slice(&val.to_le_bytes());
    }
    Ok(VortexEncoding::Plain)
}

fn encode_u64_values(values: &[u64], out: &mut Vec<u8>) -> Result<VortexEncoding, VortexError> {
    if values.is_empty() {
        return Ok(VortexEncoding::Plain);
    }
    let plain_bytes = values.len().saturating_mul(8);
    let runs = collect_runs(values);
    let rle_bytes = 4_usize.saturating_add(runs.len().saturating_mul(12));
    let bitpacked = values
        .iter()
        .min()
        .zip(values.iter().max())
        .and_then(|(&min_v, &max_v)| {
            let bit_width = bits_needed_u64(max_v.saturating_sub(min_v));
            (bit_width < 64).then(|| {
                let bp_bytes = 9_usize.saturating_add(
                    values
                        .len()
                        .saturating_mul(usize::from(bit_width))
                        .div_ceil(8),
                );
                (bp_bytes, min_v, bit_width)
            })
        });
    if let Some((bp_bytes, min_v, bit_width)) = bitpacked
        && bp_bytes <= rle_bytes
        && bp_bytes < plain_bytes
    {
        out.extend_from_slice(&min_v.to_le_bytes());
        out.push(bit_width);
        let deltas: Vec<u64> = values.iter().map(|&v| v.saturating_sub(min_v)).collect();
        out.extend_from_slice(&pack_bits_u64(&deltas, bit_width));
        return Ok(VortexEncoding::BitPacked);
    }
    if rle_bytes < plain_bytes {
        write_u32_le(out, runs.len())?;
        for (val, count) in runs {
            out.extend_from_slice(&val.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
        }
        return Ok(VortexEncoding::Rle);
    }
    for &val in values {
        out.extend_from_slice(&val.to_le_bytes());
    }
    Ok(VortexEncoding::Plain)
}

struct Cursor<'a> {
    slice: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    const fn new(slice: &'a [u8]) -> Self {
        Self { slice, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], VortexError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| VortexError::CorruptContainer("cursor overflow".to_owned()))?;
        let out = self
            .slice
            .get(self.pos..end)
            .ok_or_else(|| VortexError::CorruptContainer("unexpected end of chunk".to_owned()))?;
        self.pos = end;
        Ok(out)
    }

    fn read_u8(&mut self) -> Result<u8, VortexError> {
        self.take(1)?
            .first()
            .copied()
            .ok_or_else(|| VortexError::CorruptContainer("missing u8".to_owned()))
    }

    fn read_u32(&mut self) -> Result<u32, VortexError> {
        let bytes: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_err| VortexError::CorruptContainer("missing u32".to_owned()))?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn read_i64(&mut self) -> Result<i64, VortexError> {
        let bytes: [u8; 8] = self
            .take(8)?
            .try_into()
            .map_err(|_err| VortexError::CorruptContainer("missing i64".to_owned()))?;
        Ok(i64::from_le_bytes(bytes))
    }

    fn read_u64(&mut self) -> Result<u64, VortexError> {
        let bytes: [u8; 8] = self
            .take(8)?
            .try_into()
            .map_err(|_err| VortexError::CorruptContainer("missing u64".to_owned()))?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn read_i128(&mut self) -> Result<i128, VortexError> {
        let bytes: [u8; 16] = self
            .take(16)?
            .try_into()
            .map_err(|_err| VortexError::CorruptContainer("missing i128".to_owned()))?;
        Ok(i128::from_le_bytes(bytes))
    }

    fn remaining(&self) -> &'a [u8] {
        self.slice.get(self.pos..).unwrap_or_default()
    }
}

fn merge_nulls<T>(
    validity: Option<&[bool]>,
    present: Vec<T>,
    row_count: usize,
) -> Result<Vec<Option<T>>, VortexError> {
    match validity {
        None => {
            if present.len() != row_count {
                return Err(VortexError::CorruptContainer(
                    "decoded value count does not match row count".to_owned(),
                ));
            }
            Ok(present.into_iter().map(Some).collect())
        }
        Some(bits) => {
            let mut iter = present.into_iter();
            let mut out = Vec::with_capacity(row_count);
            for &is_valid in bits {
                if is_valid {
                    let next = iter.next().ok_or_else(|| {
                        VortexError::CorruptContainer("missing non-null decoded value".to_owned())
                    })?;
                    out.push(Some(next));
                } else {
                    out.push(None);
                }
            }
            if iter.next().is_some() {
                return Err(VortexError::CorruptContainer(
                    "extra non-null decoded values".to_owned(),
                ));
            }
            Ok(out)
        }
    }
}

fn decode_runs<'a, T: Copy>(
    cursor: &mut Cursor<'a>,
    count: usize,
    mut read_item: impl FnMut(&mut Cursor<'a>) -> Result<T, VortexError>,
) -> Result<Vec<T>, VortexError> {
    let run_count = usize::try_from(cursor.read_u32()?)
        .map_err(|_err| VortexError::CorruptContainer("run count overflow".to_owned()))?;
    if run_count > count {
        return Err(VortexError::CorruptContainer(
            "run count exceeds row count".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..run_count {
        let value = read_item(cursor)?;
        let len = usize::try_from(cursor.read_u32()?)
            .map_err(|_err| VortexError::CorruptContainer("run length".to_owned()))?;
        if len == 0 || len > count.saturating_sub(out.len()) {
            return Err(VortexError::CorruptContainer(
                "invalid run length".to_owned(),
            ));
        }
        for _ in 0..len {
            out.push(value);
        }
    }
    if out.len() != count {
        return Err(VortexError::CorruptContainer(
            "decoded run count does not match row count".to_owned(),
        ));
    }
    Ok(out)
}

fn decode_dict<'a, T: Clone>(
    cursor: &mut Cursor<'a>,
    count: usize,
    mut read_entry: impl FnMut(&mut Cursor<'a>) -> Result<T, VortexError>,
    mut charge: impl FnMut(&T) -> Result<(), VortexError>,
) -> Result<Vec<T>, VortexError> {
    let dict_len = usize::try_from(cursor.read_u32()?)
        .map_err(|_err| VortexError::CorruptContainer("dictionary length".to_owned()))?;
    if dict_len > count || dict_len > cursor.remaining().len() {
        return Err(VortexError::CorruptContainer(
            "invalid dictionary length".to_owned(),
        ));
    }
    let mut dict = Vec::with_capacity(dict_len);
    for _ in 0..dict_len {
        dict.push(read_entry(cursor)?);
    }
    let bit_width = cursor.read_u8()?;
    let codes = unpack_bits_u64(cursor.remaining(), count, bit_width)?;
    codes
        .into_iter()
        .map(|code| {
            let idx = usize::try_from(code)
                .map_err(|_err| VortexError::CorruptContainer("dictionary code".to_owned()))?;
            let value = dict.get(idx).ok_or_else(|| {
                VortexError::CorruptContainer("dictionary code out of bounds".to_owned())
            })?;
            charge(value)?;
            Ok(value.clone())
        })
        .collect()
}

fn read_utf8(cursor: &mut Cursor<'_>) -> Result<String, VortexError> {
    let len = usize::try_from(cursor.read_u32()?)
        .map_err(|_err| VortexError::CorruptContainer("string length overflow".to_owned()))?;
    let bytes = cursor.take(len)?;
    String::from_utf8(bytes.to_vec())
        .map_err(|err| VortexError::CorruptContainer(format!("invalid UTF-8: {err}")))
}

fn decode_prefix_utf8(
    cursor: &mut Cursor<'_>,
    count: usize,
    mut bytes: usize,
) -> Result<Vec<String>, VortexError> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let suffix_len = read_varint(cursor)?;
    let suffix = cursor.take(suffix_len)?;
    if count > cursor.remaining().len().div_euclid(2) {
        return Err(VortexError::CorruptContainer(
            "truncated prefix-encoded UTF-8 chunk".to_owned(),
        ));
    }
    let mut prev = Vec::new();
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let shared = read_varint(cursor)?;
        let rest_len = read_varint(cursor)?;
        if shared > prev.len() {
            return Err(VortexError::CorruptContainer(
                "prefix length exceeds previous string".to_owned(),
            ));
        }
        let rest = cursor.take(rest_len)?;
        let full_len = shared
            .checked_add(rest_len)
            .and_then(|len| len.checked_add(suffix.len()))
            .ok_or_else(|| VortexError::CorruptContainer("string length overflow".to_owned()))?;
        bytes = bytes.checked_sub(full_len).ok_or_else(|| {
            VortexError::CorruptContainer("decoded text exceeds the scan budget".to_owned())
        })?;
        prev.truncate(shared);
        prev.extend_from_slice(rest);
        let value = if suffix.is_empty() {
            std::str::from_utf8(&prev)
                .map_err(|err| VortexError::CorruptContainer(format!("invalid UTF-8: {err}")))?
                .to_owned()
        } else {
            let mut full = Vec::with_capacity(full_len);
            full.extend_from_slice(&prev);
            full.extend_from_slice(suffix);
            String::from_utf8(full)
                .map_err(|err| VortexError::CorruptContainer(format!("invalid UTF-8: {err}")))?
        };
        out.push(value);
    }
    Ok(out)
}

fn decode_utf8_values(
    cursor: &mut Cursor<'_>,
    encoding: VortexEncoding,
    count: usize,
    mut bytes: usize,
) -> Result<Vec<String>, VortexError> {
    match encoding {
        VortexEncoding::Plain => (0..count)
            .map(|_| {
                let value = read_utf8(cursor)?;
                bytes = bytes.checked_sub(value.len()).ok_or_else(|| {
                    VortexError::CorruptContainer("decoded text exceeds the scan budget".to_owned())
                })?;
                Ok(value)
            })
            .collect(),
        VortexEncoding::Dictionary => decode_dict(cursor, count, read_utf8, |value| {
            bytes = bytes.checked_sub(value.len()).ok_or_else(|| {
                VortexError::CorruptContainer("decoded text exceeds the scan budget".to_owned())
            })?;
            Ok(())
        }),
        VortexEncoding::Prefix => decode_prefix_utf8(cursor, count, bytes),
        VortexEncoding::Rle | VortexEncoding::BitPacked => Err(VortexError::CorruptContainer(
            "unsupported encoding for UTF-8 column".to_owned(),
        )),
    }
}

fn decode_i128_values(
    cursor: &mut Cursor<'_>,
    encoding: VortexEncoding,
    count: usize,
) -> Result<Vec<i128>, VortexError> {
    match encoding {
        VortexEncoding::Plain => (0..count).map(|_| cursor.read_i128()).collect(),
        VortexEncoding::Rle => decode_runs(cursor, count, Cursor::read_i128),
        VortexEncoding::Dictionary => decode_dict(cursor, count, Cursor::read_i128, |_| Ok(())),
        VortexEncoding::BitPacked => {
            let min_v = cursor.read_i128()?;
            let bit_width = cursor.read_u8()?;
            let deltas = unpack_bits_u128(cursor.remaining(), count, bit_width)?;
            deltas
                .into_iter()
                .map(|delta| add_i128_u128(min_v, delta))
                .collect()
        }
        VortexEncoding::Prefix => Err(VortexError::CorruptContainer(
            "unsupported encoding for Decimal128 column".to_owned(),
        )),
    }
}

fn decode_bool_values(
    cursor: &mut Cursor<'_>,
    encoding: VortexEncoding,
    count: usize,
) -> Result<Vec<bool>, VortexError> {
    match encoding {
        VortexEncoding::Plain => {
            let bytes = cursor.take(count.div_ceil(8))?;
            unpack_validity_bitmap(bytes, count)
        }
        VortexEncoding::Rle => decode_runs(cursor, count, |cur| Ok(cur.read_u8()? != 0)),
        VortexEncoding::Dictionary | VortexEncoding::BitPacked | VortexEncoding::Prefix => Err(
            VortexError::CorruptContainer("unsupported encoding for Boolean column".to_owned()),
        ),
    }
}

fn decode_i64_values(
    cursor: &mut Cursor<'_>,
    encoding: VortexEncoding,
    count: usize,
) -> Result<Vec<i64>, VortexError> {
    match encoding {
        VortexEncoding::Plain => (0..count).map(|_| cursor.read_i64()).collect(),
        VortexEncoding::Rle => decode_runs(cursor, count, Cursor::read_i64),
        VortexEncoding::BitPacked => {
            let min_v = cursor.read_i64()?;
            let bit_width = cursor.read_u8()?;
            let deltas = unpack_bits_u64(cursor.remaining(), count, bit_width)?;
            deltas
                .into_iter()
                .map(|delta| {
                    let sum = i128::from(min_v)
                        .checked_add(i128::from(delta))
                        .ok_or_else(|| {
                            VortexError::CorruptContainer("bit-packed i64 overflow".to_owned())
                        })?;
                    i64::try_from(sum).map_err(|_err| {
                        VortexError::CorruptContainer("bit-packed i64 out of range".to_owned())
                    })
                })
                .collect()
        }
        VortexEncoding::Dictionary | VortexEncoding::Prefix => Err(VortexError::CorruptContainer(
            "unsupported encoding for Int64 column".to_owned(),
        )),
    }
}

fn decode_u64_values(
    cursor: &mut Cursor<'_>,
    encoding: VortexEncoding,
    count: usize,
) -> Result<Vec<u64>, VortexError> {
    match encoding {
        VortexEncoding::Plain => (0..count).map(|_| cursor.read_u64()).collect(),
        VortexEncoding::Rle => decode_runs(cursor, count, Cursor::read_u64),
        VortexEncoding::BitPacked => {
            let min_v = cursor.read_u64()?;
            let bit_width = cursor.read_u8()?;
            let deltas = unpack_bits_u64(cursor.remaining(), count, bit_width)?;
            deltas
                .into_iter()
                .map(|delta| {
                    min_v.checked_add(delta).ok_or_else(|| {
                        VortexError::CorruptContainer("bit-packed u64 overflow".to_owned())
                    })
                })
                .collect()
        }
        VortexEncoding::Dictionary | VortexEncoding::Prefix => Err(VortexError::CorruptContainer(
            "unsupported encoding for UInt64 column".to_owned(),
        )),
    }
}
