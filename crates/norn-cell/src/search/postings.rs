use super::types::SearchError;

pub(crate) const BLOCK_LEN: usize = 128;
pub(crate) const MAX_TF: u32 = 1 << 24;

const MAX_WIDTH: u8 = 32;
const WORD: usize = size_of::<u64>();
const PACKED_MAX: usize = BLOCK_LEN * size_of::<u32>();

pub(crate) type Block = [u32; BLOCK_LEN];

fn invalid(what: &str) -> SearchError {
    SearchError::InvalidSegment(format!("posting block: {what}"))
}

fn width_of(largest: u32) -> u8 {
    u8::try_from(u32::BITS.saturating_sub(largest.leading_zeros())).unwrap_or(MAX_WIDTH)
}

fn packed_len(count: usize, width: u8) -> usize {
    count.saturating_mul(usize::from(width)).div_ceil(8)
}

fn pack(values: impl Iterator<Item = u32>, width: u8, out: &mut Vec<u8>) {
    let mut held = 0_u64;
    let mut bits = 0_u32;
    for value in values {
        held |= u64::from(value).wrapping_shl(bits);
        bits = bits.saturating_add(u32::from(width));
        while bits >= 8 {
            out.extend(held.to_le_bytes().first());
            held = held.wrapping_shr(8);
            bits = bits.saturating_sub(8);
        }
    }
    if bits > 0 {
        out.extend(held.to_le_bytes().first());
    }
}

fn unpack(bytes: &[u8], width: u8, out: &mut [u32]) -> Result<(), SearchError> {
    if bytes.len() != packed_len(out.len(), width) {
        return Err(invalid("wrong length"));
    }
    let mut padded = [0_u8; PACKED_MAX + WORD];
    padded
        .get_mut(..bytes.len())
        .ok_or_else(|| invalid("too long"))?
        .copy_from_slice(bytes);
    let mask = 1_u64.wrapping_shl(u32::from(width)).wrapping_sub(1);
    let mut largest = 0;
    let mut bit = 0_usize;
    for slot in out.iter_mut() {
        let word = padded
            .get(bit / 8..)
            .and_then(<[u8]>::first_chunk::<WORD>)
            .ok_or_else(|| invalid("too long"))?;
        let value = u64::from_le_bytes(*word) >> (bit % 8) & mask;
        *slot = u32::try_from(value).map_err(|_err| invalid("value too large"))?;
        largest |= *slot;
        bit = bit.saturating_add(usize::from(width));
    }
    if width_of(largest) != width {
        return Err(invalid("width is not the smallest"));
    }
    let spare = bit % 8;
    if spare != 0 && bytes.last().is_some_and(|last| last >> spare != 0) {
        return Err(invalid("unused bits are set"));
    }
    Ok(())
}

fn slots(out: &mut Block, count: usize) -> Result<&mut [u32], SearchError> {
    out.get_mut(..count)
        .filter(|slots| !slots.is_empty())
        .ok_or_else(|| invalid("wrong count"))
}

fn split_width(bytes: &[u8], limit: u8) -> Result<(u8, &[u8]), SearchError> {
    let (width, packed) = bytes.split_first().ok_or_else(|| invalid("no width"))?;
    if *width > limit {
        return Err(invalid("width too large"));
    }
    Ok((*width, packed))
}

fn push_packed(values: &[u32], out: &mut Vec<u8>) {
    let width = width_of(values.iter().fold(0, |all, value| all | value));
    out.push(width);
    pack(values.iter().copied(), width, out);
}

pub(crate) fn encode_ordinals(ordinals: &[u32], out: &mut Vec<u8>) -> Result<(), SearchError> {
    let (Some(first), true) = (ordinals.first(), ordinals.len() <= BLOCK_LEN) else {
        return Err(invalid("wrong count"));
    };
    let gaps = ordinals
        .iter()
        .zip(ordinals.iter().skip(1))
        .map(|(before, after)| after.checked_sub(*before)?.checked_sub(1))
        .collect::<Option<Vec<u32>>>()
        .ok_or_else(|| invalid("ordinals are not increasing"))?;
    out.extend_from_slice(&first.to_le_bytes());
    push_packed(&gaps, out);
    Ok(())
}

pub(crate) fn decode_ordinals<'a>(
    bytes: &[u8],
    count: usize,
    doc_count: u32,
    out: &'a mut Block,
) -> Result<&'a [u32], SearchError> {
    let ordinals = slots(out, count)?;
    let (first, rest) = bytes
        .split_first_chunk()
        .ok_or_else(|| invalid("no first ordinal"))?;
    let (width, packed) = split_width(rest, MAX_WIDTH)?;
    let (head, gaps) = ordinals
        .split_first_mut()
        .ok_or_else(|| invalid("wrong count"))?;
    unpack(packed, width, gaps)?;
    *head = u32::from_le_bytes(*first);
    let mut last = *head;
    for slot in gaps {
        last = last
            .checked_add(*slot)
            .and_then(|sum| sum.checked_add(1))
            .ok_or_else(|| invalid("ordinal overflow"))?;
        *slot = last;
    }
    if last >= doc_count {
        return Err(invalid("ordinal outside the segment"));
    }
    Ok(ordinals)
}

pub(crate) fn ordinals_len(bytes: &[u8], count: usize) -> Option<usize> {
    let width = bytes.get(size_of::<u32>())?;
    packed_len(count.checked_sub(1)?, *width).checked_add(size_of::<u32>().saturating_add(1))
}

pub(crate) fn encode_frequencies(
    frequencies: &[u32],
    out: &mut Vec<u8>,
) -> Result<(), SearchError> {
    if frequencies.is_empty() || frequencies.len() > BLOCK_LEN {
        return Err(invalid("wrong count"));
    }
    let stored = frequencies
        .iter()
        .map(|tf| tf.checked_sub(1).filter(|_| *tf <= MAX_TF))
        .collect::<Option<Vec<u32>>>()
        .ok_or_else(|| invalid("term frequency out of range"))?;
    push_packed(&stored, out);
    Ok(())
}

pub(crate) fn decode_frequencies<'a>(
    bytes: &[u8],
    count: usize,
    out: &'a mut Block,
) -> Result<&'a [u32], SearchError> {
    let frequencies = slots(out, count)?;
    let (width, packed) = split_width(bytes, width_of(MAX_TF.saturating_sub(1)))?;
    unpack(packed, width, frequencies)?;
    for slot in frequencies.iter_mut() {
        *slot = slot.saturating_add(1);
    }
    Ok(frequencies)
}

#[cfg(test)]
mod tests {
    use hegel::generators as gs;

    use super::{
        BLOCK_LEN, MAX_TF, decode_frequencies, decode_ordinals, encode_frequencies, encode_ordinals,
    };
    use crate::hegel_support::{TestCase, cases};

    fn ordinals(tc: &TestCase, count: usize) -> Vec<u32> {
        let reach = tc.draw(gs::sampled_from(vec![1_u32, 2, 300, 33_000_000]));
        let mut next = tc.draw(gs::integers::<u32>().min_value(0).max_value(reach));
        (0..count)
            .map(|_| {
                let here = next;
                let gap = tc.draw(gs::integers::<u32>().min_value(1).max_value(reach));
                next = next.saturating_add(gap);
                here
            })
            .collect()
    }

    #[hegel::test(cases(200))]
    fn a_posting_block_has_one_encoding(tc: TestCase) {
        let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(BLOCK_LEN));
        let ordinals = ordinals(&tc, count);
        let largest = tc.draw(gs::sampled_from(vec![1, 2, 9, MAX_TF]));
        let frequencies: Vec<u32> = (0..count)
            .map(|_| tc.draw(gs::integers::<u32>().min_value(1).max_value(largest)))
            .collect();
        let docs = ordinals.last().unwrap().saturating_add(1);
        let (mut places, mut counts) = (Vec::new(), Vec::new());
        encode_ordinals(&ordinals, &mut places).unwrap();
        encode_frequencies(&frequencies, &mut counts).unwrap();
        let mut out = [0; BLOCK_LEN];
        assert_eq!(
            decode_ordinals(&places, count, docs, &mut out).unwrap(),
            ordinals
        );
        assert!(decode_ordinals(&places, count, docs.saturating_sub(1), &mut out).is_err());
        assert_eq!(
            decode_frequencies(&counts, count, &mut out).unwrap(),
            frequencies
        );

        let flip = |bytes: &[u8]| {
            let mut bytes = bytes.to_vec();
            let at = tc.draw(
                gs::integers::<usize>()
                    .min_value(0)
                    .max_value(bytes.len().saturating_sub(1)),
            );
            bytes[at] ^= 1 << tc.draw(gs::integers::<u32>().min_value(0).max_value(7));
            bytes
        };
        let changed = flip(&places);
        if let Ok(read) = decode_ordinals(&changed, count, u32::MAX, &mut out) {
            assert!(read.windows(2).all(|pair| pair[0] < pair[1]));
            let mut again = Vec::new();
            encode_ordinals(read, &mut again).unwrap();
            assert_eq!(again, changed);
        }
        let changed = flip(&counts);
        if let Ok(read) = decode_frequencies(&changed, count, &mut out) {
            assert!(read.iter().all(|tf| (1..=MAX_TF).contains(tf)));
            let mut again = Vec::new();
            encode_frequencies(read, &mut again).unwrap();
            assert_eq!(again, changed);
        }
        for bytes in [&places, &counts] {
            let mut longer = bytes.clone();
            longer.push(0);
            assert!(
                decode_ordinals(&longer, count, u32::MAX, &mut out).is_err() || bytes == &counts
            );
            assert!(decode_frequencies(&longer, count, &mut out).is_err() || bytes == &places);
        }
        for refused in [vec![], vec![0], vec![MAX_TF.saturating_add(1)]] {
            assert!(encode_frequencies(&refused, &mut Vec::new()).is_err());
        }
        for refused in [vec![], vec![3, 3], vec![4, 3]] {
            assert!(encode_ordinals(&refused, &mut Vec::new()).is_err());
        }
    }
}
