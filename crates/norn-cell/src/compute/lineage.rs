#![doc = " Keyed HMAC-SHA-256 lineage and receipt handles."]

use transparency_sha2::{Digest, Sha256};

#[doc = " Public handle for a receipt hash, domain-separated from lineage handles."]
#[must_use]
pub fn keyed_receipt_handle(key: &[u8], receipt_hash: &str) -> String {
    keyed_lineage_handle(key, &format!("norn.receipt/1:{receipt_hash}"))
}

#[doc = " Public HMAC-SHA-256 handle for a lineage reference (lowercase hex)."]
#[must_use]
pub fn keyed_lineage_handle(key: &[u8], lineage_ref: &str) -> String {
    let hashed;
    let source: &[u8] = if key.len() > 64 {
        hashed = Sha256::digest(key);
        &hashed
    } else {
        key
    };
    let mut block = [0_u8; 64];
    for (slot, byte) in block.iter_mut().zip(source) {
        *slot = *byte;
    }
    let pad = |byte: u8| block.map(|k| k ^ byte);
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(lineage_ref.as_bytes())
        .finalize();
    let outer = Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize();
    let mut handle = String::with_capacity(64);
    for byte in outer {
        for nibble in [byte >> 4, byte & 0x0f] {
            if let Some(digit) = char::from_digit(u32::from(nibble), 16) {
                handle.push(digit);
            }
        }
    }
    handle
}
