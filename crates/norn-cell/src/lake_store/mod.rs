#![doc = " Shared disaggregated lake segment store, CAS manifest, and disposable block cache."]
#![doc = ""]
#![doc = " Pure manifest, block-digest, and reader-pin types live in [`manifest`] and compile"]
#![doc = " without the `native` feature (including `wasm32`). Object-storage compare-and-swap"]
#![doc = " publication and the read-through block cache are gated behind `#[cfg(feature = \"native\")]`."]

#[cfg(feature = "native")]
pub mod cache;
#[cfg(feature = "native")]
pub mod cas;
pub mod manifest;

#[cfg(all(test, feature = "native"))]
mod tests;

#[cfg(feature = "native")]
pub use cache::{AuthenticatedRangeStore, CacheStats, DisposableBlockCache};
#[cfg(feature = "native")]
pub use cas::{CasManifestStore, LoadedManifest};
pub use manifest::{
    BlockDigestIndex, LAKE_MANIFEST_FORMAT, LakeStoreError, MANIFEST_FILENAME, MAX_BLOCK_SIZE,
    MIN_BLOCK_SIZE, ReaderPinGuard, ReaderPinRegistry, SegmentDescriptor, SegmentKind,
    SegmentManifest, SnapshotPin, is_valid_sha256_hex, sha256_hex, validate_block_size,
    validate_relative_path, validate_sha256_hex,
};
