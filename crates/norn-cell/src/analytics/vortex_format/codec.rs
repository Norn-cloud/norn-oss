//! Adaptive columnar compression codecs (Plain, RLE, Dictionary, `BitPacked`)
//! for `VTXF` Vortex column chunks.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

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

pub(super) fn decode_column_chunk_bounded(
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

fn pack_validity_bitmap(is_valid: &[bool]) -> Vec<u8> {
    let mut bitmap = vec![0_u8; is_valid.len().div_ceil(8)];
    for (idx, &valid) in is_valid.iter().enumerate() {
        if valid {
            let byte_idx = idx.div_euclid(8);
            let bit_idx = idx.rem_euclid(8);
            if let Some(slot) = bitmap.get_mut(byte_idx) {
                *slot |= 1_u8.wrapping_shl(u32::try_from(bit_idx).unwrap_or(0));
            }
        }
    }
    bitmap
}

fn unpack_validity_bitmap(slice: &[u8], row_count: usize) -> Result<Vec<bool>, VortexError> {
    if slice.len() < row_count.div_ceil(8) {
        return Err(VortexError::CorruptContainer(
            "truncated null validity bitmap".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(row_count);
    for idx in 0..row_count {
        let byte = slice.get(idx.div_euclid(8)).copied().unwrap_or(0);
        let mask = 1_u8.wrapping_shl(u32::try_from(idx.rem_euclid(8)).unwrap_or(0));
        out.push((byte & mask) != 0);
    }
    Ok(out)
}

fn pack_bits_u64(values: &[u64], bit_width: u8) -> Vec<u8> {
    if values.is_empty() || bit_width == 0 {
        return Vec::new();
    }
    let width = usize::from(bit_width);
    let mut out = vec![0_u8; values.len().saturating_mul(width).div_ceil(8)];
    let mut cursor = 0_usize;
    for &value in values {
        for bit in 0..width {
            if (value.wrapping_shr(u32::try_from(bit).unwrap_or(0)) & 1) != 0
                && let Some(slot) = out.get_mut(cursor.div_euclid(8))
            {
                *slot |= 1_u8.wrapping_shl(u32::try_from(cursor.rem_euclid(8)).unwrap_or(0));
            }
            cursor = cursor.saturating_add(1);
        }
    }
    out
}

fn unpack_bits_u64(slice: &[u8], count: usize, bit_width: u8) -> Result<Vec<u64>, VortexError> {
    if bit_width > 64 {
        return Err(VortexError::CorruptContainer(
            "bit-packed width exceeds 64 bits".to_owned(),
        ));
    }
    if count == 0 || bit_width == 0 {
        return Ok(vec![0_u64; count]);
    }
    let width = usize::from(bit_width);
    let total_bits = count
        .checked_mul(width)
        .ok_or_else(|| VortexError::CorruptContainer("bit count overflow".to_owned()))?;
    if slice.len() < total_bits.div_ceil(8) {
        return Err(VortexError::CorruptContainer(
            "truncated bit-packed payload".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(count);
    let mut cursor = 0_usize;
    for _ in 0..count {
        let mut value = 0_u64;
        for bit in 0..width {
            let byte = slice.get(cursor.div_euclid(8)).copied().unwrap_or(0);
            let mask = 1_u8.wrapping_shl(u32::try_from(cursor.rem_euclid(8)).unwrap_or(0));
            if (byte & mask) != 0 {
                value |= 1_u64.wrapping_shl(u32::try_from(bit).unwrap_or(0));
            }
            cursor = cursor.saturating_add(1);
        }
        out.push(value);
    }
    Ok(out)
}

fn bits_needed_u64(max_value: u64) -> u8 {
    if max_value == 0 {
        0
    } else {
        u8::try_from(64_u32.saturating_sub(max_value.leading_zeros())).unwrap_or(64)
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

fn encode_utf8_values(
    values: &[&String],
    out: &mut Vec<u8>,
) -> Result<VortexEncoding, VortexError> {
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
    if !values.is_empty() && unique.len().saturating_mul(2) <= values.len() {
        write_u32_le(out, unique.len())?;
        for entry in &unique {
            write_u32_le(out, entry.len())?;
            out.extend_from_slice(entry.as_bytes());
        }
        let bit_width = bits_needed_u64(u64::try_from(unique.len().saturating_sub(1)).unwrap_or(0));
        out.push(bit_width);
        let codes: Vec<u64> = values
            .iter()
            .map(|val| dict.get(val.as_str()).copied().unwrap_or(0))
            .collect();
        out.extend_from_slice(&pack_bits_u64(&codes, bit_width));
        return Ok(VortexEncoding::Dictionary);
    }
    for val in values {
        write_u32_le(out, val.len())?;
        out.extend_from_slice(val.as_bytes());
    }
    Ok(VortexEncoding::Plain)
}

fn encode_i128_values(values: &[i128], out: &mut Vec<u8>) -> Result<VortexEncoding, VortexError> {
    let runs = collect_runs(values);
    if !values.is_empty() && runs.len().saturating_mul(2) <= values.len() {
        write_u32_le(out, runs.len())?;
        for (val, count) in runs {
            out.extend_from_slice(&val.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
        }
        return Ok(VortexEncoding::Rle);
    }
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
    if !values.is_empty() && unique.len().saturating_mul(2) <= values.len() {
        write_u32_le(out, unique.len())?;
        for &entry in &unique {
            out.extend_from_slice(&entry.to_le_bytes());
        }
        let bit_width = bits_needed_u64(u64::try_from(unique.len().saturating_sub(1)).unwrap_or(0));
        out.push(bit_width);
        let codes: Vec<u64> = values
            .iter()
            .map(|v| dict.get(v).copied().unwrap_or(0))
            .collect();
        out.extend_from_slice(&pack_bits_u64(&codes, bit_width));
        return Ok(VortexEncoding::Dictionary);
    }
    for &val in values {
        out.extend_from_slice(&val.to_le_bytes());
    }
    Ok(VortexEncoding::Plain)
}

fn encode_bool_values(values: &[bool], out: &mut Vec<u8>) -> Result<VortexEncoding, VortexError> {
    let runs = collect_runs(values);
    if !values.is_empty() && runs.len().saturating_mul(5) < values.len().div_ceil(8) {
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
    let runs = collect_runs(values);
    if !values.is_empty() && runs.len().saturating_mul(2) <= values.len() {
        write_u32_le(out, runs.len())?;
        for (val, count) in runs {
            out.extend_from_slice(&val.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
        }
        return Ok(VortexEncoding::Rle);
    }
    if let (Some(&min_v), Some(&max_v)) = (values.iter().min(), values.iter().max()) {
        let bit_width = bits_needed_u64(max_v.abs_diff(min_v));
        if bit_width < 64 {
            out.extend_from_slice(&min_v.to_le_bytes());
            out.push(bit_width);
            let deltas: Vec<u64> = values.iter().map(|&v| v.abs_diff(min_v)).collect();
            out.extend_from_slice(&pack_bits_u64(&deltas, bit_width));
            return Ok(VortexEncoding::BitPacked);
        }
    }
    for &val in values {
        out.extend_from_slice(&val.to_le_bytes());
    }
    Ok(VortexEncoding::Plain)
}

fn encode_u64_values(values: &[u64], out: &mut Vec<u8>) -> Result<VortexEncoding, VortexError> {
    let runs = collect_runs(values);
    if !values.is_empty() && runs.len().saturating_mul(2) <= values.len() {
        write_u32_le(out, runs.len())?;
        for (val, count) in runs {
            out.extend_from_slice(&val.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
        }
        return Ok(VortexEncoding::Rle);
    }
    if let (Some(&min_v), Some(&max_v)) = (values.iter().min(), values.iter().max()) {
        let bit_width = bits_needed_u64(max_v.saturating_sub(min_v));
        if bit_width < 64 {
            out.extend_from_slice(&min_v.to_le_bytes());
            out.push(bit_width);
            let deltas: Vec<u64> = values.iter().map(|&v| v.saturating_sub(min_v)).collect();
            out.extend_from_slice(&pack_bits_u64(&deltas, bit_width));
            return Ok(VortexEncoding::BitPacked);
        }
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
    let mut out = Vec::with_capacity(count);
    for _ in 0..run_count {
        let value = read_item(cursor)?;
        let len = usize::try_from(cursor.read_u32()?)
            .map_err(|_err| VortexError::CorruptContainer("run length".to_owned()))?;
        if len > count.saturating_sub(out.len()) {
            return Err(VortexError::CorruptContainer(
                "run exceeds row count".to_owned(),
            ));
        }
        for _ in 0..len {
            out.push(value);
        }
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

fn decode_utf8_values(
    cursor: &mut Cursor<'_>,
    encoding: VortexEncoding,
    count: usize,
    mut bytes: usize,
) -> Result<Vec<String>, VortexError> {
    let mut charge = |value: &String| {
        bytes = bytes.checked_sub(value.len()).ok_or_else(|| {
            VortexError::CorruptContainer("decoded text exceeds the scan budget".to_owned())
        })?;
        Ok(())
    };
    match encoding {
        VortexEncoding::Plain => (0..count)
            .map(|_| {
                let value = read_utf8(cursor)?;
                charge(&value)?;
                Ok(value)
            })
            .collect(),
        VortexEncoding::Dictionary => decode_dict(cursor, count, read_utf8, charge),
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
        VortexEncoding::BitPacked => Err(VortexError::CorruptContainer(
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
        VortexEncoding::Dictionary | VortexEncoding::BitPacked => Err(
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
        VortexEncoding::Dictionary => Err(VortexError::CorruptContainer(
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
        VortexEncoding::Dictionary => Err(VortexError::CorruptContainer(
            "unsupported encoding for UInt64 column".to_owned(),
        )),
    }
}
