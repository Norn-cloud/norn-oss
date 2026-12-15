//! Checkpoint HMAC key and fence hook (called by `due_retry` and hosted adapters).

use crate::CellError;
use crate::engine::SqlEngine;

/// 32-byte host secret key for checkpoint authentication.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CheckpointKey([u8; 32]);

impl std::fmt::Debug for CheckpointKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("CheckpointKey(<redacted>)")
    }
}

impl CheckpointKey {
    /// A key of 32 secret bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// A key given as 64 hexadecimal digits.
    pub fn from_hex(text: &str) -> Result<Self, CellError> {
        let bytes = decode_hex_bytes(text.trim())
            .filter(|bytes| bytes.len() == 32)
            .ok_or_else(|| {
                CellError::Encoding("an open-checkpoint key is 64 hexadecimal digits".to_owned())
            })?;
        let mut key = [0_u8; 32];
        key.copy_from_slice(&bytes);
        Ok(Self(key))
    }
}

pub(crate) fn decode_hex_bytes(text: &str) -> Option<Vec<u8>> {
    hex::decode(text).ok()
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "called with `?` by SHA-256 pinned due_retry.rs"
)]
pub(crate) const fn check_fence<E: SqlEngine>(_conn: &E) -> Result<(), CellError> {
    Ok(())
}
