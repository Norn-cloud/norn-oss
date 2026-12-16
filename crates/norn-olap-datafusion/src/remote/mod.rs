#![doc = " Serverless remote object-storage analytics and elastic fan-out execution."]
#![doc = ""]
#![doc = " Provides:"]
#![doc = " - [`manifest`]: Canonical remote lake manifest (`norn.lake.manifest/1`), block"]
#![doc = "   SHA-256 indices, and compare-and-swap publication over `object_store`."]
#![doc = " - [`verified_store`]: Read-only [`AuthenticatedLakeStore`] enforcing manifest"]
#![doc = "   allowlists, per-query byte fetch budgets, disposable LRU range caching, and"]
#![doc = "   per-block SHA-256 verification."]
#![doc = " - [`executor`]: Bounded stateless `DataFusion` [`RemoteLakeExecutor`] with"]
#![doc = "   as-of latest-version deduplication before mutable-value filtering and a"]
#![doc = "   pluggable [`FormatAdapter`] boundary."]
#![doc = " - [`fanout`]: Bounded concurrent [`FanOutCoordinator`] and deterministic"]
#![doc = "   [`merge_partials`] with partition-ID retry deduplication and fail-closed"]
#![doc = "   partial failure handling."]

pub mod executor;
pub mod fanout;
pub mod manifest;
pub mod verified_store;

#[cfg(test)]
mod tests;

use std::fmt;

use transparency_sha2::{Digest as _, Sha256};

pub use executor::{
    AsOfQuerySpec, DEFAULT_MAX_BYTES_FETCHED, DEFAULT_MAX_CONCURRENCY, DEFAULT_MAX_ELAPSED_MS,
    DEFAULT_MEMORY_POOL_BYTES, DEFAULT_PARQUET_METADATA_HINT_BYTES, FormatAdapter,
    ParquetFormatAdapter, RemoteLakeExecutor, RemoteQueryBudget, RemoteQueryResult,
    build_as_of_sql,
};
pub use fanout::{
    AggValue, DecomposableAgg, FanOutAggQuery, FanOutCoordinator, MergedAggregate,
    PartialAggregate, PartitionTask, merge_partials, partition_segments,
};
pub use manifest::{
    DEFAULT_BLOCK_SIZE, LAKE_MANIFEST_FORMAT, LoadedManifest, RemoteBlockIndex, RemoteLakeManifest,
    RemoteSegment, RemoteSnapshotPin, advance_manifest, load_manifest, manifest_object_path,
    publish_parquet_segment, segment_object_path,
};
pub use verified_store::{
    AuthenticatedLakeStore, RemoteIoSnapshot, RemoteIoTelemetry, VerifiedRangeCache,
};

const HEX_DIGITS: [u8; 16] = *b"0123456789abcdef";

#[doc = " Errors produced by remote lake manifest, verified storage, query execution, and fan-out."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteLakeError {
    #[doc = " Invalid manifest, segment metadata, SQL identifier, or budget configuration."]
    InvalidInput(String),
    #[doc = " Manifest object was not found at the requested prefix."]
    ManifestNotFound(String),
    #[doc = " Compare-and-swap conflict while publishing an immutable segment or advancing a manifest."]
    ManifestConflict {
        #[doc = " Object-store path where the conflict occurred."]
        path: String,
        #[doc = " Conflict detail reported by the backing object store."]
        detail: String,
    },
    #[doc = " Cryptographic SHA-256 or length mismatch while verifying a segment range or block."]
    DigestMismatch {
        #[doc = " Object-store path that failed integrity verification."]
        path: String,
        #[doc = " Zero-based block index that failed verification, when block-scoped."]
        block_index: Option<u64>,
        #[doc = " Expected digest or length description."]
        expected: String,
        #[doc = " Observed digest or length description."]
        actual: String,
    },
    #[doc = " Per-query remote byte fetch budget was exceeded."]
    IoBudgetExceeded {
        #[doc = " Cumulative bytes requested by the query."]
        attempted_bytes: u64,
        #[doc = " Configured byte fetch ceiling."]
        limit_bytes: u64,
    },
    #[doc = " Query was rejected by the static read-only SQL guard."]
    ReadOnlyViolation(String),
    #[doc = " Query exceeded its configured wall-clock deadline."]
    Timeout {
        #[doc = " Configured timeout budget in milliseconds."]
        max_elapsed_ms: u64,
    },
    #[doc = " Backing object-store failure."]
    ObjectStore(String),
    #[doc = " `DataFusion` planning or execution error."]
    Query(String),
    #[doc = " JSON or UTF-8 codec failure."]
    Codec(String),
    #[doc = " Disposable local range-cache I/O failure."]
    CacheIo(String),
    #[doc = " Fan-out worker failure or inconsistent partial-aggregate state."]
    FanOut(String),
}

impl fmt::Display for RemoteLakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid remote lake input: {msg}"),
            Self::ManifestNotFound(path) => write!(f, "remote lake manifest not found: {path}"),
            Self::ManifestConflict { path, detail } => {
                write!(f, "remote lake manifest CAS conflict at `{path}`: {detail}")
            }
            Self::DigestMismatch {
                path,
                block_index,
                expected,
                actual,
            } => write!(
                f,
                "digest mismatch for `{path}` (block {block_index:?}): expected {expected}, got {actual}"
            ),
            Self::IoBudgetExceeded {
                attempted_bytes,
                limit_bytes,
            } => write!(
                f,
                "remote I/O budget exceeded: attempted {attempted_bytes} bytes > limit {limit_bytes}"
            ),
            Self::ReadOnlyViolation(msg) => write!(f, "read-only SQL guard refused query: {msg}"),
            Self::Timeout { max_elapsed_ms } => {
                write!(f, "remote query timed out after {max_elapsed_ms} ms")
            }
            Self::ObjectStore(msg) => write!(f, "object store error: {msg}"),
            Self::Query(msg) => write!(f, "remote query error: {msg}"),
            Self::Codec(msg) => write!(f, "remote lake codec error: {msg}"),
            Self::CacheIo(msg) => write!(f, "range cache I/O error: {msg}"),
            Self::FanOut(msg) => write!(f, "fan-out execution error: {msg}"),
        }
    }
}

impl std::error::Error for RemoteLakeError {}

#[doc = " Compute the lowercase 64-character hexadecimal SHA-256 digest of `bytes`."]
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let mut digest = [0_u8; 32];
    digest.copy_from_slice(&hasher.finalize());
    let mut out = String::with_capacity(64);
    for byte in digest {
        let hi = usize::from(byte.wrapping_shr(4));
        let lo = usize::from(byte & 0x0f);
        if let (Some(&h), Some(&l)) = (HEX_DIGITS.get(hi), HEX_DIGITS.get(lo)) {
            out.push(char::from(h));
            out.push(char::from(l));
        }
    }
    out
}

#[doc = " True when `hex` is a valid 64-character lowercase hexadecimal SHA-256 digest."]
pub(crate) fn is_valid_sha256_hex(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
