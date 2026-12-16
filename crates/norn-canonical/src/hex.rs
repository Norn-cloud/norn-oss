#![doc = " Lowercase hexadecimal for canonical byte strings."]

#[doc = " Encode bytes as two lowercase hexadecimal digits per byte."]
#[must_use]
pub fn encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().saturating_mul(2));
    append(&mut text, bytes);
    text
}

#[doc = " Append two lowercase hexadecimal digits per byte to existing text."]
pub fn append(text: &mut String, bytes: &[u8]) {
    for &byte in bytes {
        text.push(digit(byte >> 4));
        text.push(digit(byte & 0x0f));
    }
}

#[doc = " Decode exactly `N` bytes, refusing uppercase, non-hex and incorrect lengths."]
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

fn digit(value: u8) -> char {
    if value < 10 {
        char::from(b'0'.saturating_add(value))
    } else {
        char::from(b'a'.saturating_add(value.saturating_sub(10)))
    }
}

fn nibble(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit.saturating_sub(b'0')),
        b'a'..=b'f' => Some(digit.saturating_sub(b'a').saturating_add(10)),
        _ => None,
    }
}
