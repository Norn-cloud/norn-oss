use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use transparency_sha2::{Digest as _, Sha256};

use crate::codec::canonical_json;
use crate::error::CellError;

pub const LAKE_MANIFEST_FORMAT: &str = "norn.lake.manifest/1";
pub const MANIFEST_FILENAME: &str = "manifest.json";

pub const MIN_BLOCK_SIZE: u32 = 4_096;

pub const MAX_BLOCK_SIZE: u32 = 16_777_216;

#[derive(Debug, thiserror::Error)]
pub enum LakeStoreError {
    #[error("unsupported lake manifest format `{found}` (expected `{expected}`)")]
    UnsupportedFormat {
        found: String,
        expected: &'static str,
    },
    #[error("invalid lake manifest: {0}")]
    InvalidManifest(String),
    #[error("invalid block index: {0}")]
    InvalidBlockIndex(String),
    #[error("invalid byte range [{start}, {end}) for total_bytes {total_bytes}")]
    InvalidRange {
        start: u64,
        end: u64,
        total_bytes: u64,
    },
    #[error("digest mismatch for {context}: expected `{expected}`, found `{actual}`")]
    DigestMismatch {
        context: String,
        expected: String,
        actual: String,
    },
    #[error("manifest CAS conflict: {0}")]
    ManifestConflict(String),
    #[error("invalid object path `{path}`: {reason}")]
    InvalidPath { path: String, reason: &'static str },
    #[error("canonical serialization: {0}")]
    Canonical(#[from] CellError),
    #[error("manifest json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("object storage: {0}")]
    Storage(String),
    #[cfg(feature = "native")]
    #[error("cache io: {0}")]
    Io(#[from] std::io::Error),
}

#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    hex::encode(digest)
}

#[must_use]
pub fn is_valid_sha256_hex(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn validate_sha256_hex(digest: &str, context: &str) -> Result<(), LakeStoreError> {
    if is_valid_sha256_hex(digest) {
        return Ok(());
    }
    Err(LakeStoreError::InvalidManifest(format!(
        "{context}: expected 64 lowercase hex characters"
    )))
}

pub fn validate_relative_path(path: &str) -> Result<(), LakeStoreError> {
    let invalid = |reason: &'static str| LakeStoreError::InvalidPath {
        path: path.to_owned(),
        reason,
    };
    if path.is_empty() {
        return Err(invalid("path must not be empty"));
    }
    if path.starts_with('/') || path.ends_with('/') {
        return Err(invalid("path must not have leading or trailing '/'"));
    }
    if path
        .bytes()
        .any(|b| !b.is_ascii() || b == b'\\' || b.is_ascii_control())
    {
        return Err(invalid(
            "path must contain only ASCII characters without backslashes or control characters",
        ));
    }
    for segment in path.split('/') {
        if segment.is_empty() {
            return Err(invalid("path must not contain empty segments"));
        }
        if segment == "." || segment == ".." {
            return Err(invalid(
                "path must not contain '.' or '..' traversal segments",
            ));
        }
    }
    Ok(())
}

pub fn validate_block_size(block_size: u32) -> Result<(), LakeStoreError> {
    if !(MIN_BLOCK_SIZE..=MAX_BLOCK_SIZE).contains(&block_size) || !block_size.is_power_of_two() {
        return Err(LakeStoreError::InvalidBlockIndex(format!(
            "block_size {block_size} must be a power of two in [{MIN_BLOCK_SIZE}, {MAX_BLOCK_SIZE}]"
        )));
    }
    Ok(())
}

fn expected_block_count(total_bytes: u64, block_size: u32) -> Result<u64, LakeStoreError> {
    validate_block_size(block_size)?;
    if total_bytes == 0 {
        return Ok(0);
    }
    let bs = u64::from(block_size);
    let last_offset = total_bytes
        .checked_sub(1)
        .ok_or_else(|| LakeStoreError::InvalidBlockIndex("total_bytes underflow".to_owned()))?;
    let quot = last_offset.checked_div(bs).ok_or_else(|| {
        LakeStoreError::InvalidBlockIndex("block_size division failed".to_owned())
    })?;
    quot.checked_add(1)
        .ok_or_else(|| LakeStoreError::InvalidBlockIndex("block count overflow".to_owned()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotPin {
    pub org_id: String,
    pub environment_id: String,
    pub world: String,
    pub frontier_commit_seq: u64,
    pub definitions_version: u64,
    pub model_hash: String,
    pub policy_hash: String,
}

impl SnapshotPin {
    pub fn validate(&self) -> Result<(), LakeStoreError> {
        let fields = [
            ("org_id", self.org_id.as_str()),
            ("environment_id", self.environment_id.as_str()),
            ("world", self.world.as_str()),
            ("model_hash", self.model_hash.as_str()),
            ("policy_hash", self.policy_hash.as_str()),
        ];
        for (name, value) in fields {
            if value.trim().is_empty() {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "snapshot.{name} must not be empty"
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentKind {
    Parquet,
    Vortex,
    SearchSegment,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BlockDigestIndex {
    pub block_size: u32,
    pub total_bytes: u64,
    pub whole_sha256: String,
    pub block_sha256s: Vec<String>,
}

impl BlockDigestIndex {
    pub fn from_bytes(bytes: &[u8], block_size: u32) -> Result<Self, LakeStoreError> {
        validate_block_size(block_size)?;
        let total_bytes = u64::try_from(bytes.len()).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("segment length overflows u64".to_owned())
        })?;
        let chunk_size = usize::try_from(block_size).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("block_size overflows usize".to_owned())
        })?;
        let whole_sha256 = sha256_hex(bytes);
        let block_sha256s = bytes.chunks(chunk_size).map(sha256_hex).collect();
        Ok(Self {
            block_size,
            total_bytes,
            whole_sha256,
            block_sha256s,
        })
    }

    pub fn validate(&self) -> Result<(), LakeStoreError> {
        let expected_blocks = expected_block_count(self.total_bytes, self.block_size)?;
        if !is_valid_sha256_hex(&self.whole_sha256) {
            return Err(LakeStoreError::InvalidBlockIndex(
                "whole_sha256 must be 64 lowercase hex characters".to_owned(),
            ));
        }
        let actual_blocks = u64::try_from(self.block_sha256s.len()).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("block digest count overflows u64".to_owned())
        })?;
        if actual_blocks != expected_blocks {
            return Err(LakeStoreError::InvalidBlockIndex(format!(
                "expected {expected_blocks} block digests for {} bytes at block_size {}, found {actual_blocks}",
                self.total_bytes, self.block_size
            )));
        }
        if self.total_bytes == 0 && self.whole_sha256 != sha256_hex(b"") {
            return Err(LakeStoreError::InvalidBlockIndex(
                "empty segment whole_sha256 does not match empty payload digest".to_owned(),
            ));
        }
        if self.block_sha256s.len() == 1 && self.block_sha256s.first() != Some(&self.whole_sha256) {
            return Err(LakeStoreError::InvalidBlockIndex(
                "single-block segment whole_sha256 disagrees with block 0 digest".to_owned(),
            ));
        }
        for (idx, digest) in self.block_sha256s.iter().enumerate() {
            if !is_valid_sha256_hex(digest) {
                return Err(LakeStoreError::InvalidBlockIndex(format!(
                    "block_sha256s[{idx}] must be 64 lowercase hex characters"
                )));
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn block_range(&self, block_index: u64) -> Option<(u64, u64)> {
        if validate_block_size(self.block_size).is_err() || self.total_bytes == 0 {
            return None;
        }
        let bs = u64::from(self.block_size);
        let start = block_index.checked_mul(bs)?;
        if start >= self.total_bytes {
            return None;
        }
        let end = start.saturating_add(bs).min(self.total_bytes);
        Some((start, end))
    }

    pub fn verify_block(&self, block_index: u64, bytes: &[u8]) -> Result<(), LakeStoreError> {
        let (start, end) = self.block_range(block_index).ok_or_else(|| {
            LakeStoreError::InvalidBlockIndex(format!(
                "block index {block_index} out of bounds for {} bytes",
                self.total_bytes
            ))
        })?;
        let idx = usize::try_from(block_index).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex(format!("block index {block_index} overflows usize"))
        })?;
        let expected = self.block_sha256s.get(idx).ok_or_else(|| {
            LakeStoreError::InvalidBlockIndex(format!(
                "missing digest entry for block {block_index}"
            ))
        })?;
        let expected_len = end
            .checked_sub(start)
            .ok_or_else(|| LakeStoreError::InvalidBlockIndex("block range underflow".to_owned()))?;
        let actual_len = u64::try_from(bytes.len()).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("block length overflows u64".to_owned())
        })?;
        let actual = sha256_hex(bytes);
        if actual_len != expected_len || actual != *expected {
            return Err(LakeStoreError::DigestMismatch {
                context: format!(
                    "block {block_index} (expected {expected_len} bytes, got {actual_len} bytes)"
                ),
                expected: expected.clone(),
                actual,
            });
        }
        Ok(())
    }

    pub fn covering_blocks(&self, start: u64, end: u64) -> Result<(u64, u64), LakeStoreError> {
        validate_block_size(self.block_size)?;
        if start >= end || end > self.total_bytes {
            return Err(LakeStoreError::InvalidRange {
                start,
                end,
                total_bytes: self.total_bytes,
            });
        }
        let bs = u64::from(self.block_size);
        let first_block = start.checked_div(bs).ok_or_else(|| {
            LakeStoreError::InvalidBlockIndex("block_size division failed".to_owned())
        })?;
        let last_byte = end
            .checked_sub(1)
            .ok_or_else(|| LakeStoreError::InvalidRange {
                start,
                end,
                total_bytes: self.total_bytes,
            })?;
        let last_block = last_byte.checked_div(bs).ok_or_else(|| {
            LakeStoreError::InvalidBlockIndex("block_size division failed".to_owned())
        })?;
        Ok((first_block, last_block))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SegmentDescriptor {
    pub segment_id: String,
    pub kind: SegmentKind,
    pub object_path: String,
    pub index: BlockDigestIndex,
    pub row_count: u64,
    pub created_at_commit_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<u64>,
}

impl SegmentDescriptor {
    pub fn validate(&self, max_generation: Option<u64>) -> Result<(), LakeStoreError> {
        if self.segment_id.trim().is_empty()
            || self
                .segment_id
                .bytes()
                .any(|b| !b.is_ascii() || b.is_ascii_control())
        {
            return Err(LakeStoreError::InvalidManifest(
                "segment_id must be non-empty printable ASCII".to_owned(),
            ));
        }
        validate_relative_path(&self.object_path)?;
        if self.object_path == MANIFEST_FILENAME {
            return Err(LakeStoreError::InvalidPath {
                path: self.object_path.clone(),
                reason: "must not use reserved manifest path",
            });
        }
        self.index.validate()?;
        if let Some(superseded) = self.superseded_by {
            if superseded == 0 {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "segment `{}` has invalid superseded_by generation 0",
                    self.segment_id
                )));
            }
            if let Some(max_gen) = max_generation
                && superseded > max_gen
            {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "segment `{}` superseded_by {superseded} exceeds manifest generation {max_gen}",
                    self.segment_id
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SegmentManifest {
    pub format: String,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_manifest_sha256: Option<String>,
    pub snapshot: SnapshotPin,
    pub segments: Vec<SegmentDescriptor>,
    pub tombstoned_segments: Vec<String>,
}

impl SegmentManifest {
    pub fn validate(&self) -> Result<(), LakeStoreError> {
        if self.format != LAKE_MANIFEST_FORMAT {
            return Err(LakeStoreError::UnsupportedFormat {
                found: self.format.clone(),
                expected: LAKE_MANIFEST_FORMAT,
            });
        }
        if self.generation == 0 {
            return Err(LakeStoreError::InvalidManifest(
                "manifest generation must be >= 1".to_owned(),
            ));
        }
        match (self.generation, self.parent_manifest_sha256.as_deref()) {
            (1, None) => {}
            (1, Some(_)) => {
                return Err(LakeStoreError::InvalidManifest(
                    "generation 1 manifest must not specify parent_manifest_sha256".to_owned(),
                ));
            }
            (_, None) => {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "generation {} manifest must specify parent_manifest_sha256",
                    self.generation
                )));
            }
            (_, Some(parent)) => validate_sha256_hex(parent, "parent_manifest_sha256")?,
        }
        self.snapshot.validate()?;
        self.validate_segments()?;
        self.validate_tombstones()
    }

    fn validate_segments(&self) -> Result<(), LakeStoreError> {
        let mut seen_ids = BTreeSet::new();
        for segment in &self.segments {
            segment.validate(Some(self.generation))?;
            if !seen_ids.insert(segment.segment_id.as_str()) {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "duplicate segment_id `{}`",
                    segment.segment_id
                )));
            }
        }
        Ok(())
    }

    fn validate_tombstones(&self) -> Result<(), LakeStoreError> {
        let mut seen = BTreeSet::new();
        for segment_id in &self.tombstoned_segments {
            if segment_id.trim().is_empty()
                || segment_id
                    .bytes()
                    .any(|b| !b.is_ascii() || b.is_ascii_control())
            {
                return Err(LakeStoreError::InvalidManifest(
                    "tombstoned_segments must contain non-empty printable ASCII segment_ids"
                        .to_owned(),
                ));
            }
            if !seen.insert(segment_id.as_str()) {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "duplicate tombstoned segment_id `{segment_id}`"
                )));
            }
        }
        Ok(())
    }

    pub fn canonical_bytes(&self) -> Result<Vec<u8>, LakeStoreError> {
        Ok(canonical_json(self)?.into_bytes())
    }

    pub fn digest_hex(&self) -> Result<String, LakeStoreError> {
        Ok(sha256_hex(&self.canonical_bytes()?))
    }

    #[must_use]
    pub fn active_segments(&self, kind: Option<SegmentKind>) -> Vec<&SegmentDescriptor> {
        let tombstoned: BTreeSet<&str> = self
            .tombstoned_segments
            .iter()
            .map(String::as_str)
            .collect();
        self.segments
            .iter()
            .filter(|segment| {
                segment.superseded_by.is_none()
                    && !tombstoned.contains(segment.segment_id.as_str())
                    && kind.is_none_or(|wanted| segment.kind == wanted)
            })
            .collect()
    }
}

#[derive(Debug, Default)]
struct PinRegistryState {
    counts: BTreeMap<u64, u64>,
    gc_floor: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ReaderPinRegistry {
    state: Arc<Mutex<PinRegistryState>>,
}

impl ReaderPinRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn pin(&self, generation: u64) -> ReaderPinGuard {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = state.counts.entry(generation).or_insert(0);
        *entry = entry.saturating_add(1);
        ReaderPinGuard {
            state: Arc::clone(&self.state),
            generation,
            released: false,
        }
    }

    pub fn try_pin(&self, generation: u64) -> Result<ReaderPinGuard, LakeStoreError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if generation < state.gc_floor {
            return Err(LakeStoreError::ManifestConflict(format!(
                "manifest generation {generation} already superseded by GC floor {}",
                state.gc_floor
            )));
        }
        let entry = state.counts.entry(generation).or_insert(0);
        *entry = entry.saturating_add(1);
        Ok(ReaderPinGuard {
            state: Arc::clone(&self.state),
            generation,
            released: false,
        })
    }

    #[must_use]
    pub fn advance_gc_floor(&self, current_generation: u64) -> u64 {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let cutoff = state
            .counts
            .keys()
            .next()
            .copied()
            .map_or(current_generation, |pinned| pinned.min(current_generation));
        state.gc_floor = state.gc_floor.max(cutoff);
        cutoff
    }

    #[must_use]
    pub fn oldest_pinned_generation(&self) -> Option<u64> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.counts.keys().next().copied()
    }

    #[must_use]
    pub fn active_pin_count(&self, generation: u64) -> u64 {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.counts.get(&generation).copied().unwrap_or(0)
    }
}

#[derive(Debug)]
pub struct ReaderPinGuard {
    state: Arc<Mutex<PinRegistryState>>,
    generation: u64,
    released: bool,
}

impl ReaderPinGuard {
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    pub fn release(mut self) {
        if !self.released {
            self.released = true;
            release_pin(&self.state, self.generation);
        }
    }
}

impl Drop for ReaderPinGuard {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            release_pin(&self.state, self.generation);
        }
    }
}

fn release_pin(state: &Mutex<PinRegistryState>, generation: u64) {
    let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(count) = guard.counts.get_mut(&generation) {
        *count = count.saturating_sub(1);
        if *count == 0 {
            guard.counts.remove(&generation);
        }
    }
}
