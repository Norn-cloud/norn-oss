const HEX_DIGITS: [u8; 16] = *b"0123456789abcdef";

#[must_use]
pub fn encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().saturating_mul(2));
    append(&mut text, bytes);
    text
}

pub fn append(text: &mut String, bytes: &[u8]) {
    text.reserve(bytes.len().saturating_mul(2));
    let mut buf = [0_u8; 64];
    for chunk in bytes.chunks(32) {
        let out_len = chunk.len().saturating_mul(2);
        if let Some(dst) = buf.get_mut(..out_len) {
            let (pairs, _) = dst.as_chunks_mut::<2>();
            for ([hi, lo], &byte) in pairs.iter_mut().zip(chunk) {
                *hi = HEX_DIGITS
                    .get(usize::from(byte >> 4))
                    .copied()
                    .unwrap_or(b'0');
                *lo = HEX_DIGITS
                    .get(usize::from(byte & 0x0f))
                    .copied()
                    .unwrap_or(b'0');
            }
            if let Ok(part) = std::str::from_utf8(dst) {
                text.push_str(part);
            }
        }
    }
}

#[must_use]
pub fn decode<const N: usize>(text: &str) -> Option<[u8; N]> {
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if pairs.len() != N || !rest.is_empty() {
        return None;
    }
    let mut bytes = [0; N];
    for (byte, &[high, low]) in bytes.iter_mut().zip(pairs) {
        *byte = (nibble(high)? << 4) | nibble(low)?;
    }
    Some(bytes)
}

fn nibble(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit.saturating_sub(b'0')),
        b'a'..=b'f' => Some(digit.saturating_sub(b'a').saturating_add(10)),
        _ => None,
    }
}
