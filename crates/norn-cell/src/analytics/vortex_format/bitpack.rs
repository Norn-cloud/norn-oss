//! Low-level bitmap, bit-packing, and `i128` Frame-of-Reference arithmetic
//! helpers for `VTXF` Vortex column chunks.

use super::VortexError;

pub(super) fn pack_validity_bitmap(is_valid: &[bool]) -> Vec<u8> {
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

pub(super) fn unpack_validity_bitmap(
    slice: &[u8],
    row_count: usize,
) -> Result<Vec<bool>, VortexError> {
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

pub(super) fn pack_bits_u64(values: &[u64], bit_width: u8) -> Vec<u8> {
    if values.is_empty() || bit_width == 0 {
        return Vec::new();
    }
    let width = u32::from(bit_width);
    let total_bits = values.len().saturating_mul(usize::from(bit_width));
    let mut out = vec![0_u8; total_bits.div_ceil(8)];
    let mut cursor = 0_usize;
    for &value in values {
        let mut remaining = width;
        let mut shifted = value;
        while remaining > 0 {
            let byte_idx = cursor.div_euclid(8);
            let bit_off = u32::try_from(cursor.rem_euclid(8)).unwrap_or(0);
            let take = remaining.min(8_u32.saturating_sub(bit_off));
            let mask = if take == 8 {
                u8::MAX
            } else {
                1_u8.wrapping_shl(take).wrapping_sub(1)
            };
            let bits = u8::try_from(shifted & u64::from(mask)).unwrap_or(0);
            if let Some(slot) = out.get_mut(byte_idx) {
                *slot |= bits.wrapping_shl(bit_off);
            }
            shifted = shifted.wrapping_shr(take);
            remaining = remaining.saturating_sub(take);
            cursor = cursor.saturating_add(usize::try_from(take).unwrap_or(0));
        }
    }
    out
}

pub(super) fn unpack_bits_u64(
    slice: &[u8],
    count: usize,
    bit_width: u8,
) -> Result<Vec<u64>, VortexError> {
    if bit_width > 64 {
        return Err(VortexError::CorruptContainer(
            "bit-packed width exceeds 64 bits".to_owned(),
        ));
    }
    if count == 0 || bit_width == 0 {
        return Ok(vec![0_u64; count]);
    }
    let width = u32::from(bit_width);
    let total_bits = count
        .checked_mul(usize::from(bit_width))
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
        let mut filled = 0_u32;
        while filled < width {
            let byte_idx = cursor.div_euclid(8);
            let bit_off = u32::try_from(cursor.rem_euclid(8)).unwrap_or(0);
            let take = width
                .saturating_sub(filled)
                .min(8_u32.saturating_sub(bit_off));
            let mask = if take == 8 {
                u8::MAX
            } else {
                1_u8.wrapping_shl(take).wrapping_sub(1)
            };
            let byte = slice.get(byte_idx).copied().unwrap_or(0);
            let bits = byte.wrapping_shr(bit_off) & mask;
            value |= u64::from(bits).wrapping_shl(filled);
            filled = filled.saturating_add(take);
            cursor = cursor.saturating_add(usize::try_from(take).unwrap_or(0));
        }
        out.push(value);
    }
    Ok(out)
}

pub(super) fn pack_bits_u128(values: &[u128], bit_width: u8) -> Vec<u8> {
    if values.is_empty() || bit_width == 0 {
        return Vec::new();
    }
    let width = u32::from(bit_width);
    let total_bits = values.len().saturating_mul(usize::from(bit_width));
    let mut out = vec![0_u8; total_bits.div_ceil(8)];
    let mut cursor = 0_usize;
    for &value in values {
        let mut remaining = width;
        let mut shifted = value;
        while remaining > 0 {
            let byte_idx = cursor.div_euclid(8);
            let bit_off = u32::try_from(cursor.rem_euclid(8)).unwrap_or(0);
            let take = remaining.min(8_u32.saturating_sub(bit_off));
            let mask = if take == 8 {
                u8::MAX
            } else {
                1_u8.wrapping_shl(take).wrapping_sub(1)
            };
            let bits = u8::try_from(shifted & u128::from(mask)).unwrap_or(0);
            if let Some(slot) = out.get_mut(byte_idx) {
                *slot |= bits.wrapping_shl(bit_off);
            }
            shifted = shifted.wrapping_shr(take);
            remaining = remaining.saturating_sub(take);
            cursor = cursor.saturating_add(usize::try_from(take).unwrap_or(0));
        }
    }
    out
}

pub(super) fn unpack_bits_u128(
    slice: &[u8],
    count: usize,
    bit_width: u8,
) -> Result<Vec<u128>, VortexError> {
    if bit_width > 128 {
        return Err(VortexError::CorruptContainer(
            "bit-packed width exceeds 128 bits".to_owned(),
        ));
    }
    if count == 0 || bit_width == 0 {
        return Ok(vec![0_u128; count]);
    }
    let width = u32::from(bit_width);
    let total_bits = count
        .checked_mul(usize::from(bit_width))
        .ok_or_else(|| VortexError::CorruptContainer("bit count overflow".to_owned()))?;
    if slice.len() < total_bits.div_ceil(8) {
        return Err(VortexError::CorruptContainer(
            "truncated bit-packed payload".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(count);
    let mut cursor = 0_usize;
    for _ in 0..count {
        let mut value = 0_u128;
        let mut filled = 0_u32;
        while filled < width {
            let byte_idx = cursor.div_euclid(8);
            let bit_off = u32::try_from(cursor.rem_euclid(8)).unwrap_or(0);
            let take = width
                .saturating_sub(filled)
                .min(8_u32.saturating_sub(bit_off));
            let mask = if take == 8 {
                u8::MAX
            } else {
                1_u8.wrapping_shl(take).wrapping_sub(1)
            };
            let byte = slice.get(byte_idx).copied().unwrap_or(0);
            let bits = byte.wrapping_shr(bit_off) & mask;
            value |= u128::from(bits).wrapping_shl(filled);
            filled = filled.saturating_add(take);
            cursor = cursor.saturating_add(usize::try_from(take).unwrap_or(0));
        }
        out.push(value);
    }
    Ok(out)
}

pub(super) fn bits_needed_u64(max_value: u64) -> u8 {
    if max_value == 0 {
        0
    } else {
        u8::try_from(64_u32.saturating_sub(max_value.leading_zeros())).unwrap_or(64)
    }
}

pub(super) fn bits_needed_u128(max_value: u128) -> u8 {
    if max_value == 0 {
        0
    } else {
        u8::try_from(128_u32.saturating_sub(max_value.leading_zeros())).unwrap_or(128)
    }
}

pub(super) fn add_i128_u128(base: i128, delta: u128) -> Result<i128, VortexError> {
    let overflow = || VortexError::CorruptContainer("bit-packed i128 overflow".to_owned());
    if let Ok(non_neg) = u128::try_from(base) {
        let sum = non_neg.checked_add(delta).ok_or_else(overflow)?;
        return i128::try_from(sum).map_err(|_err| overflow());
    }
    let neg_mag = base.unsigned_abs();
    if let Some(non_neg) = delta.checked_sub(neg_mag) {
        return i128::try_from(non_neg).map_err(|_err| overflow());
    }
    let mag = neg_mag.checked_sub(delta).ok_or_else(overflow)?;
    if mag == i128::MIN.unsigned_abs() {
        Ok(i128::MIN)
    } else {
        i128::try_from(mag)
            .ok()
            .and_then(i128::checked_neg)
            .ok_or_else(overflow)
    }
}
