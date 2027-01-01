use transparency_sha2::{Digest as _, Sha256};

#[cfg(not(target_arch = "wasm32"))]
pub mod manifest;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    hex::encode(digest)
}

#[cfg(not(target_arch = "wasm32"))]
pub use manifest::{
    BLOCK_SIDECAR_HEADER_BYTES, BLOCK_SIDECAR_MAGIC, BLOCK_SIDECAR_VERSION, BinaryBlockDigests,
    BlockDigestIndex, BlockDigestSidecar, BlockDigestSource, BoundScalar, BoundsPredicate,
    ColumnBounds, ColumnRange, LAKE_MANIFEST_FORMAT, LAKE_MANIFEST_FORMAT_V1,
    LAKE_MANIFEST_FORMAT_V2, LakeStoreError, MANIFEST_FILENAME, MAX_BLOCK_SIZE, MAX_SIDECAR_BYTES,
    MIN_BLOCK_SIZE, ReaderPinGuard, ReaderPinRegistry, SegmentDescriptor, SegmentKind,
    SegmentLayout, SegmentManifest, SegmentProvenance, SegmentTier, SnapshotPin,
    StreamingBlockHasher, StreamingSha256, VerifiedBlockSidecar, VerifiedBounds,
    is_valid_sha256_hex, validate_block_size, validate_relative_path, validate_sha256_hex,
};
