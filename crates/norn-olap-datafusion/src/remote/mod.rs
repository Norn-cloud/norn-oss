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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteLakeError {
    InvalidInput(String),
    ManifestNotFound(String),
    ManifestConflict {
        path: String,
        detail: String,
    },
    DigestMismatch {
        path: String,
        block_index: Option<u64>,
        expected: String,
        actual: String,
    },
    IoBudgetExceeded {
        attempted_bytes: u64,
        limit_bytes: u64,
    },
    ReadOnlyViolation(String),
    Timeout {
        max_elapsed_ms: u64,
    },
    ObjectStore(String),
    Query(String),
    Codec(String),
    CacheIo(String),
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

pub(crate) fn is_valid_sha256_hex(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
