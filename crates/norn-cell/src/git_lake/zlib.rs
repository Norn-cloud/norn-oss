//! Pure-Rust RFC 1950 (`zlib`) and RFC 1951 (`DEFLATE`) codec for Git pack streams.
//!
//! Supports inflating all three RFC 1951 block types (stored, fixed Huffman, and
//! dynamic Huffman) with exact consumed-byte reporting, Adler-32 verification, and
//! decompression-bomb output limits, plus emitting RFC 1950/1951 stored-block streams.

use super::GitLakeError;

const ADLER_MOD: u32 = 65_521;
const MAX_HUFFMAN_BITS: usize = 15;
const MAX_STORED_BLOCK_LEN: usize = 65_535;

const CODE_LEN_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];

const LENGTH_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];

const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12_289, 16_385, 24_577,
];

const DIST_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn zlib_err(message: impl Into<String>) -> GitLakeError {
    GitLakeError::Zlib(message.into())
}

/// Compute the RFC 1950 Adler-32 checksum over `data`.
#[must_use]
pub fn adler32(data: &[u8]) -> u32 {
    let mut sum1: u32 = 1;
    let mut sum2: u32 = 0;
    for &byte in data {
        sum1 = sum1.wrapping_add(u32::from(byte));
        if sum1 >= ADLER_MOD {
            sum1 = sum1.wrapping_sub(ADLER_MOD);
        }
        sum2 = sum2.wrapping_add(sum1);
        if sum2 >= ADLER_MOD {
            sum2 = sum2.wrapping_sub(ADLER_MOD);
        }
    }
    sum2.wrapping_shl(16) | sum1
}

/// Compress `input` into a valid RFC 1950 `zlib` stream using RFC 1951 stored blocks.
#[must_use]
pub fn zlib_compress_stored(input: &[u8]) -> Vec<u8> {
    let block_count = if input.is_empty() {
        1
    } else {
        input.len().div_ceil(MAX_STORED_BLOCK_LEN)
    };
    let overhead = block_count.saturating_mul(5).saturating_add(6);
    let mut out = Vec::with_capacity(input.len().saturating_add(overhead));

    // RFC 1950 header: CM=8 (DEFLATE), CINFO=7 (32 KiB window), FCHECK=1 (0x7801 % 31 == 0).
    out.extend_from_slice(&[0x78, 0x01]);

    if input.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
    } else {
        let mut chunks = input.chunks(MAX_STORED_BLOCK_LEN).peekable();
        while let Some(chunk) = chunks.next() {
            let is_final = chunks.peek().is_none();
            out.push(u8::from(is_final));
            let block_len = u16::try_from(chunk.len()).unwrap_or(u16::MAX);
            let len_complement = !block_len;
            out.extend_from_slice(&block_len.to_le_bytes());
            out.extend_from_slice(&len_complement.to_le_bytes());
            out.extend_from_slice(chunk);
        }
    }

    out.extend_from_slice(&adler32(input).to_be_bytes());
    out
}

/// Inflate a single RFC 1950 `zlib` stream from the prefix of `input`.
///
/// Returns `(decompressed_bytes, bytes_consumed)` so concatenated `PACK` v2 object
/// streams can be parsed without an external compressed-length prefix.
pub fn zlib_decompress_prefix(
    input: &[u8],
    max_output: usize,
) -> Result<(Vec<u8>, usize), GitLakeError> {
    let Some((&cmf, &flg)) = input.first().zip(input.get(1)) else {
        return Err(zlib_err("truncated zlib header"));
    };
    validate_zlib_header(cmf, flg)?;

    let mut reader = BitReader::new(input, 2);
    let mut output = Vec::new();
    let mut is_final = false;

    while !is_final {
        is_final = reader.read_bits(1)? == 1;
        let block_type = reader.read_bits(2)?;
        match block_type {
            0 => inflate_stored_block(&mut reader, &mut output, max_output)?,
            1 => inflate_fixed_block(&mut reader, &mut output, max_output)?,
            2 => inflate_dynamic_block(&mut reader, &mut output, max_output)?,
            _ => return Err(zlib_err("reserved deflate block type 3")),
        }
    }

    reader.align_to_byte()?;
    let expected_adler = reader.read_u32_be()?;
    let actual_adler = adler32(&output);
    if actual_adler != expected_adler {
        return Err(zlib_err(format!(
            "adler32 checksum mismatch: expected {expected_adler:08x}, got {actual_adler:08x}"
        )));
    }

    Ok((output, reader.byte_pos))
}

fn validate_zlib_header(cmf: u8, flg: u8) -> Result<(), GitLakeError> {
    let method = cmf & 0x0f;
    if method != 8 {
        return Err(zlib_err(format!(
            "unsupported zlib compression method {method}"
        )));
    }
    let window_info = cmf.wrapping_shr(4) & 0x0f;
    if window_info > 7 {
        return Err(zlib_err(format!("invalid zlib window info {window_info}")));
    }
    let header_word = u16::from(cmf).wrapping_shl(8) | u16::from(flg);
    if header_word.checked_rem(31) != Some(0) {
        return Err(zlib_err("invalid zlib header fcheck"));
    }
    if (flg & 0x20) != 0 {
        return Err(zlib_err("preset zlib dictionary is not supported"));
    }
    Ok(())
}

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_buf: u64,
    bit_count: u32,
}

impl<'a> BitReader<'a> {
    const fn new(data: &'a [u8], start: usize) -> Self {
        Self {
            data,
            byte_pos: start,
            bit_buf: 0,
            bit_count: 0,
        }
    }

    fn ensure_bits(&mut self, needed: u32) -> Result<(), GitLakeError> {
        while self.bit_count < needed {
            let byte = *self
                .data
                .get(self.byte_pos)
                .ok_or_else(|| zlib_err("unexpected EOF in deflate stream"))?;
            self.byte_pos = self
                .byte_pos
                .checked_add(1)
                .ok_or_else(|| zlib_err("deflate input offset overflow"))?;
            let shifted = u64::from(byte)
                .checked_shl(self.bit_count)
                .ok_or_else(|| zlib_err("bit buffer shift overflow"))?;
            self.bit_buf |= shifted;
            self.bit_count = self
                .bit_count
                .checked_add(8)
                .ok_or_else(|| zlib_err("bit count overflow"))?;
        }
        Ok(())
    }

    fn read_bits(&mut self, count: u32) -> Result<u32, GitLakeError> {
        if count == 0 {
            return Ok(0);
        }
        if count > 32 {
            return Err(zlib_err("bit read width exceeds 32"));
        }
        self.ensure_bits(count)?;
        let mask = 1_u64
            .checked_shl(count)
            .and_then(|val| val.checked_sub(1))
            .ok_or_else(|| zlib_err("bit mask overflow"))?;
        let value = u32::try_from(self.bit_buf & mask)
            .map_err(|_err| zlib_err("bit value conversion failed"))?;
        self.bit_buf = self.bit_buf.checked_shr(count).unwrap_or(0);
        self.bit_count = self
            .bit_count
            .checked_sub(count)
            .ok_or_else(|| zlib_err("bit count underflow"))?;
        Ok(value)
    }

    fn align_to_byte(&mut self) -> Result<(), GitLakeError> {
        let partial_bits = self.bit_count & 7;
        if partial_bits > 0 {
            self.bit_buf = self.bit_buf.wrapping_shr(partial_bits);
            self.bit_count = self.bit_count.wrapping_sub(partial_bits);
        }
        let whole_buffered = usize::try_from(self.bit_count.wrapping_shr(3))
            .map_err(|_err| zlib_err("buffered byte count overflow"))?;
        self.byte_pos = self
            .byte_pos
            .checked_sub(whole_buffered)
            .ok_or_else(|| zlib_err("buffered byte rewind underflow"))?;
        self.bit_buf = 0;
        self.bit_count = 0;
        Ok(())
    }

    fn read_exact_slice(&mut self, len: usize) -> Result<&'a [u8], GitLakeError> {
        let end = self
            .byte_pos
            .checked_add(len)
            .ok_or_else(|| zlib_err("slice end overflow"))?;
        let slice = self
            .data
            .get(self.byte_pos..end)
            .ok_or_else(|| zlib_err("unexpected EOF reading byte slice"))?;
        self.byte_pos = end;
        Ok(slice)
    }

    fn read_u16_le(&mut self) -> Result<u16, GitLakeError> {
        let raw = self.read_exact_slice(2)?;
        let [lo, hi] = *raw else {
            return Err(zlib_err("truncated u16"));
        };
        Ok(u16::from_le_bytes([lo, hi]))
    }

    fn read_u32_be(&mut self) -> Result<u32, GitLakeError> {
        let raw = self.read_exact_slice(4)?;
        let [b0, b1, b2, b3] = *raw else {
            return Err(zlib_err("truncated adler32 trailer"));
        };
        Ok(u32::from_be_bytes([b0, b1, b2, b3]))
    }
}

struct HuffmanTable {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffmanTable {
    fn from_lengths(lengths: &[u8]) -> Result<Self, GitLakeError> {
        let mut counts = [0_u16; 16];
        for &bit_len in lengths {
            let idx = usize::from(bit_len);
            if idx > MAX_HUFFMAN_BITS {
                return Err(zlib_err("huffman code length exceeds 15"));
            }
            if idx > 0
                && let Some(slot) = counts.get_mut(idx)
            {
                *slot = slot
                    .checked_add(1)
                    .ok_or_else(|| zlib_err("huffman count overflow"))?;
            }
        }

        let mut offsets = [0_usize; 16];
        let mut total = 0_usize;
        let mut remaining_codes = 1_i32;
        for bits in 1..=MAX_HUFFMAN_BITS {
            let cnt = counts.get(bits).copied().unwrap_or(0);
            if let Some(slot) = offsets.get_mut(bits) {
                *slot = total;
            }
            total = total
                .checked_add(usize::from(cnt))
                .ok_or_else(|| zlib_err("huffman symbol count overflow"))?;
            remaining_codes = remaining_codes
                .checked_mul(2)
                .and_then(|val| val.checked_sub(i32::from(cnt)))
                .ok_or_else(|| zlib_err("huffman tree balance overflow"))?;
            if remaining_codes < 0 {
                return Err(zlib_err("oversubscribed huffman tree"));
            }
        }

        let mut symbols = vec![0_u16; total];
        for (symbol, &bit_len) in lengths.iter().enumerate() {
            let idx = usize::from(bit_len);
            if idx == 0 {
                continue;
            }
            let pos = offsets
                .get(idx)
                .copied()
                .ok_or_else(|| zlib_err("invalid huffman bit length"))?;
            if let Some(slot) = symbols.get_mut(pos) {
                *slot = u16::try_from(symbol)
                    .map_err(|_err| zlib_err("huffman symbol index overflow"))?;
            }
            if let Some(off_slot) = offsets.get_mut(idx) {
                *off_slot = pos
                    .checked_add(1)
                    .ok_or_else(|| zlib_err("huffman offset overflow"))?;
            }
        }

        Ok(Self { counts, symbols })
    }

    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, GitLakeError> {
        if self.symbols.is_empty() {
            return Err(zlib_err("attempt to decode from empty huffman table"));
        }
        let mut code = 0_u32;
        let mut first = 0_u32;
        let mut index = 0_usize;

        for &cnt_u16 in self.counts.iter().skip(1) {
            let bit = reader.read_bits(1)?;
            code = code.wrapping_shl(1) | bit;
            let cnt = u32::from(cnt_u16);
            if code < first.wrapping_add(cnt) {
                let delta = usize::try_from(code.wrapping_sub(first))
                    .map_err(|_err| zlib_err("huffman delta overflow"))?;
                let sym_pos = index
                    .checked_add(delta)
                    .ok_or_else(|| zlib_err("huffman lookup overflow"))?;
                return self
                    .symbols
                    .get(sym_pos)
                    .copied()
                    .ok_or_else(|| zlib_err("huffman symbol out of range"));
            }
            index = index
                .checked_add(usize::from(cnt_u16))
                .ok_or_else(|| zlib_err("huffman index overflow"))?;
            first = first.wrapping_add(cnt).wrapping_shl(1);
        }

        Err(zlib_err("invalid huffman code in deflate stream"))
    }
}

fn inflate_stored_block(
    reader: &mut BitReader<'_>,
    output: &mut Vec<u8>,
    max_output: usize,
) -> Result<(), GitLakeError> {
    reader.align_to_byte()?;
    let block_len = reader.read_u16_le()?;
    let len_complement = reader.read_u16_le()?;
    if block_len != !len_complement {
        return Err(zlib_err("stored deflate block length complement mismatch"));
    }
    let byte_len = usize::from(block_len);
    let next_len = output
        .len()
        .checked_add(byte_len)
        .ok_or_else(|| zlib_err("deflate output size overflow"))?;
    if next_len > max_output {
        return Err(zlib_err(format!(
            "decompressed size {next_len} exceeds limit {max_output}"
        )));
    }
    let raw = reader.read_exact_slice(byte_len)?;
    output.extend_from_slice(raw);
    Ok(())
}

fn inflate_fixed_block(
    reader: &mut BitReader<'_>,
    output: &mut Vec<u8>,
    max_output: usize,
) -> Result<(), GitLakeError> {
    let mut lit_lengths = [0_u8; 288];
    for (idx, slot) in lit_lengths.iter_mut().enumerate() {
        *slot = if idx <= 143 {
            8
        } else if idx <= 255 {
            9
        } else if idx <= 279 {
            7
        } else {
            8
        };
    }
    let dist_lengths = [5_u8; 32];
    let lit_table = HuffmanTable::from_lengths(&lit_lengths)?;
    let dist_table = HuffmanTable::from_lengths(&dist_lengths)?;
    decode_huffman_block(reader, &lit_table, &dist_table, output, max_output)
}

fn inflate_dynamic_block(
    reader: &mut BitReader<'_>,
    output: &mut Vec<u8>,
    max_output: usize,
) -> Result<(), GitLakeError> {
    let (lit_table, dist_table) = read_dynamic_trees(reader)?;
    decode_huffman_block(reader, &lit_table, &dist_table, output, max_output)
}

fn read_dynamic_trees(
    reader: &mut BitReader<'_>,
) -> Result<(HuffmanTable, HuffmanTable), GitLakeError> {
    let hlit = usize::try_from(reader.read_bits(5)?)
        .ok()
        .and_then(|v| v.checked_add(257))
        .ok_or_else(|| zlib_err("invalid HLIT"))?;
    let hdist = usize::try_from(reader.read_bits(5)?)
        .ok()
        .and_then(|v| v.checked_add(1))
        .ok_or_else(|| zlib_err("invalid HDIST"))?;
    let hclen = usize::try_from(reader.read_bits(4)?)
        .ok()
        .and_then(|v| v.checked_add(4))
        .ok_or_else(|| zlib_err("invalid HCLEN"))?;
    if hlit > 286 || hdist > 32 || hclen > 19 {
        return Err(zlib_err("dynamic huffman header counts out of range"));
    }

    let mut cl_lengths = [0_u8; 19];
    for &order_idx in CODE_LEN_ORDER.iter().take(hclen) {
        let bits = u8::try_from(reader.read_bits(3)?)
            .map_err(|_err| zlib_err("invalid code length entry"))?;
        if let Some(slot) = cl_lengths.get_mut(order_idx) {
            *slot = bits;
        }
    }
    let cl_table = HuffmanTable::from_lengths(&cl_lengths)?;

    let total_codes = hlit
        .checked_add(hdist)
        .ok_or_else(|| zlib_err("dynamic huffman total length overflow"))?;
    let lengths = decode_code_lengths(reader, &cl_table, total_codes)?;
    let Some((lit_lengths, dist_lengths)) = lengths.split_at_checked(hlit) else {
        return Err(zlib_err("dynamic huffman table split failed"));
    };
    if lit_lengths.get(256).copied().unwrap_or(0) == 0 {
        return Err(zlib_err(
            "dynamic huffman block missing end-of-block symbol",
        ));
    }

    Ok((
        HuffmanTable::from_lengths(lit_lengths)?,
        HuffmanTable::from_lengths(dist_lengths)?,
    ))
}

fn decode_code_lengths(
    reader: &mut BitReader<'_>,
    cl_table: &HuffmanTable,
    total_codes: usize,
) -> Result<Vec<u8>, GitLakeError> {
    let mut lengths = Vec::with_capacity(total_codes);
    while lengths.len() < total_codes {
        let sym = cl_table.decode(reader)?;
        match sym {
            0..=15 => {
                lengths.push(u8::try_from(sym).map_err(|_err| zlib_err("invalid code len"))?);
            }
            16 => {
                let prev = *lengths
                    .last()
                    .ok_or_else(|| zlib_err("repeat symbol 16 with no previous length"))?;
                let repeat = usize::try_from(reader.read_bits(2)?)
                    .ok()
                    .and_then(|v| v.checked_add(3))
                    .ok_or_else(|| zlib_err("repeat count overflow"))?;
                push_repeated(&mut lengths, prev, repeat, total_codes)?;
            }
            17 => {
                let repeat = usize::try_from(reader.read_bits(3)?)
                    .ok()
                    .and_then(|v| v.checked_add(3))
                    .ok_or_else(|| zlib_err("zero-repeat count overflow"))?;
                push_repeated(&mut lengths, 0, repeat, total_codes)?;
            }
            18 => {
                let repeat = usize::try_from(reader.read_bits(7)?)
                    .ok()
                    .and_then(|v| v.checked_add(11))
                    .ok_or_else(|| zlib_err("long zero-repeat count overflow"))?;
                push_repeated(&mut lengths, 0, repeat, total_codes)?;
            }
            _ => return Err(zlib_err("invalid dynamic code-length symbol")),
        }
    }
    Ok(lengths)
}

fn push_repeated(
    lengths: &mut Vec<u8>,
    value: u8,
    repeat: usize,
    limit: usize,
) -> Result<(), GitLakeError> {
    let next_len = lengths
        .len()
        .checked_add(repeat)
        .ok_or_else(|| zlib_err("code length buffer overflow"))?;
    if next_len > limit {
        return Err(zlib_err("dynamic huffman code lengths exceed header count"));
    }
    lengths.resize(next_len, value);
    Ok(())
}

fn decode_huffman_block(
    reader: &mut BitReader<'_>,
    lit_table: &HuffmanTable,
    dist_table: &HuffmanTable,
    output: &mut Vec<u8>,
    max_output: usize,
) -> Result<(), GitLakeError> {
    loop {
        let symbol = lit_table.decode(reader)?;
        match symbol {
            0..=255 => {
                if output.len() >= max_output {
                    return Err(zlib_err(format!(
                        "decompressed output exceeds limit {max_output}"
                    )));
                }
                let byte = u8::try_from(symbol).map_err(|_err| zlib_err("literal out of range"))?;
                output.push(byte);
            }
            256 => return Ok(()),
            _ => {
                let len_idx = usize::from(symbol)
                    .checked_sub(257)
                    .ok_or_else(|| zlib_err("invalid length symbol"))?;
                let (&base_len, &extra_bits) = LENGTH_BASE
                    .get(len_idx)
                    .zip(LENGTH_EXTRA.get(len_idx))
                    .ok_or_else(|| zlib_err("length symbol out of RFC 1951 range"))?;
                let extra = reader.read_bits(extra_bits)?;
                let copy_len = usize::from(base_len)
                    .checked_add(
                        usize::try_from(extra).map_err(|_err| zlib_err("extra len overflow"))?,
                    )
                    .ok_or_else(|| zlib_err("match length overflow"))?;

                let dist_sym = usize::from(dist_table.decode(reader)?);
                let (&base_dist, &dist_extra_bits) = DIST_BASE
                    .get(dist_sym)
                    .zip(DIST_EXTRA.get(dist_sym))
                    .ok_or_else(|| zlib_err("distance symbol out of RFC 1951 range"))?;
                let dist_extra = reader.read_bits(dist_extra_bits)?;
                let distance = usize::from(base_dist)
                    .checked_add(
                        usize::try_from(dist_extra)
                            .map_err(|_err| zlib_err("extra dist overflow"))?,
                    )
                    .ok_or_else(|| zlib_err("match distance overflow"))?;

                copy_back_reference(output, distance, copy_len, max_output)?;
            }
        }
    }
}

fn copy_back_reference(
    output: &mut Vec<u8>,
    distance: usize,
    copy_len: usize,
    max_output: usize,
) -> Result<(), GitLakeError> {
    if distance == 0 || distance > output.len() {
        return Err(zlib_err("deflate back-reference precedes output start"));
    }
    let target_len = output
        .len()
        .checked_add(copy_len)
        .ok_or_else(|| zlib_err("deflate output length overflow"))?;
    if target_len > max_output {
        return Err(zlib_err(format!(
            "decompressed size {target_len} exceeds limit {max_output}"
        )));
    }
    output.reserve(copy_len);
    for _ in 0..copy_len {
        let src_idx = output
            .len()
            .checked_sub(distance)
            .ok_or_else(|| zlib_err("back-reference offset underflow"))?;
        let byte = *output
            .get(src_idx)
            .ok_or_else(|| zlib_err("back-reference byte missing"))?;
        output.push(byte);
    }
    Ok(())
}
