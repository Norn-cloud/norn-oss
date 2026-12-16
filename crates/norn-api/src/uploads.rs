#![doc = " Content hashing and HMAC helpers retained for privacy pseudonyms, cache, and seal verification."]

use sha2::{Digest as _, Sha256};

#[doc = " Lower-case hexadecimal encoding of `bytes`."]
#[must_use]
pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        use std::fmt::Write as _;
        let _written = write!(out, "{byte:02x}");
    }
    out
}

#[doc = " Lower-case hexadecimal SHA-256 digest of `bytes`."]
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

#[doc = " RFC 2104 HMAC-SHA256 over `data` keyed by `key`."]
#[must_use]
pub(crate) fn hmac(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k_block = [0_u8; BLOCK];
    if key.len() > BLOCK {
        let hashed = Sha256::digest(key);
        for (dst, &src) in k_block.iter_mut().zip(hashed.iter()) {
            *dst = src;
        }
    } else {
        for (dst, &src) in k_block.iter_mut().zip(key.iter()) {
            *dst = src;
        }
    }
    let mut ipad = [0x36_u8; BLOCK];
    let mut opad = [0x5c_u8; BLOCK];
    for (slot, &k) in ipad.iter_mut().zip(k_block.iter()) {
        *slot ^= k;
    }
    for (slot, &k) in opad.iter_mut().zip(k_block.iter()) {
        *slot ^= k;
    }
    let inner = Sha256::new()
        .chain_update(ipad)
        .chain_update(data)
        .finalize();
    Sha256::new()
        .chain_update(opad)
        .chain_update(inner)
        .finalize()
        .into()
}
