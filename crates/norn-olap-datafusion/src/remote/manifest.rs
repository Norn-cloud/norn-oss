#![doc = " Canonical remote lake manifest (`norn.lake.manifest/1`) and compare-and-swap"]
#![doc = " publication helpers over [`datafusion::object_store::ObjectStore`]."]

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

use datafusion::object_store::path::Path as ObjectPath;
use datafusion::object_store::{
    Error as ObjectStoreError, GetOptions, ObjectStore, PutMode, PutOptions, PutPayload,
    UpdateVersion,
};
use serde::{Deserialize, Serialize};

use super::{RemoteLakeError, is_valid_sha256_hex, sha256_hex};

#[doc = " Canonical format identifier for remote lake manifests."]
pub const LAKE_MANIFEST_FORMAT: &str = "norn.lake.manifest/1";

#[doc = " Default verified block size (64 KiB) used when indexing published `Parquet` segments."]
pub const DEFAULT_BLOCK_SIZE: u32 = 64 * 1024;

#[doc = " Snapshot and governance pin recorded inside every [`RemoteLakeManifest`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSnapshotPin {
    #[doc = " Owning organization identifier."]
    pub org_id: String,
    #[doc = " Owning environment identifier."]
    pub environment_id: String,
    #[doc = " Logical world identifier."]
    pub world: String,
    #[doc = " Inclusive commit sequence frontier visible in this snapshot."]
    pub frontier_commit_seq: u64,
    #[doc = " Installed definitions version bound to this snapshot."]
    pub definitions_version: u64,
    #[doc = " Content digest of the compiled model."]
    pub model_hash: String,
    #[doc = " Content digest of the active policy bundle."]
    pub policy_hash: String,
}

impl RemoteSnapshotPin {
    #[doc = " Validate that required scope fields are non-empty."]
    pub fn validate(&self) -> Result<(), RemoteLakeError> {
        if self.org_id.trim().is_empty() {
            return Err(RemoteLakeError::InvalidInput(
                "snapshot `org_id` must be non-empty".to_owned(),
            ));
        }
        if self.environment_id.trim().is_empty() {
            return Err(RemoteLakeError::InvalidInput(
                "snapshot `environment_id` must be non-empty".to_owned(),
            ));
        }
        if self.world.trim().is_empty() {
            return Err(RemoteLakeError::InvalidInput(
                "snapshot `world` must be non-empty".to_owned(),
            ));
        }
        Ok(())
    }
}

#[doc = " Content-addressed block digest index for one immutable remote segment."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteBlockIndex {
    #[doc = " Fixed byte size of every full block (the final block may be shorter)."]
    pub block_size: u32,
    #[doc = " Exact total byte length of the segment object."]
    pub total_bytes: u64,
    #[doc = " Lowercase hexadecimal SHA-256 digest of the entire object."]
    pub whole_sha256: String,
    #[doc = " Lowercase hexadecimal SHA-256 digest for each contiguous `block_size` block."]
    pub block_sha256s: Vec<String>,
}

impl RemoteBlockIndex {
    #[doc = " Compute a [`RemoteBlockIndex`] over `bytes` with fixed `block_size`."]
    pub fn compute(bytes: &[u8], block_size: u32) -> Result<Self, RemoteLakeError> {
        if block_size == 0 {
            return Err(RemoteLakeError::InvalidInput(
                "`block_size` must be greater than zero".to_owned(),
            ));
        }
        let chunk_size = usize::try_from(block_size).map_err(|_err| {
            RemoteLakeError::InvalidInput(
                "`block_size` exceeds platform addressable size".to_owned(),
            )
        })?;
        let total_bytes = u64::try_from(bytes.len()).map_err(|_err| {
            RemoteLakeError::InvalidInput("segment byte length exceeds `u64::MAX`".to_owned())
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

    #[doc = " Validate structural and cryptographic invariants of this block index."]
    pub fn validate(&self) -> Result<(), RemoteLakeError> {
        if self.block_size == 0 {
            return Err(RemoteLakeError::InvalidInput(
                "block index `block_size` must be greater than zero".to_owned(),
            ));
        }
        if !is_valid_sha256_hex(&self.whole_sha256) {
            return Err(RemoteLakeError::InvalidInput(
                "block index `whole_sha256` must be 64 lowercase hex characters".to_owned(),
            ));
        }
        let expected_blocks = self.total_bytes.div_ceil(u64::from(self.block_size));
        let actual_blocks = u64::try_from(self.block_sha256s.len()).map_err(|_err| {
            RemoteLakeError::InvalidInput("`block_sha256s` length exceeds `u64::MAX`".to_owned())
        })?;
        if actual_blocks != expected_blocks {
            return Err(RemoteLakeError::InvalidInput(format!(
                "block index count mismatch: expected {expected_blocks}, found {actual_blocks}"
            )));
        }
        for (idx, digest) in self.block_sha256s.iter().enumerate() {
            if !is_valid_sha256_hex(digest) {
                return Err(RemoteLakeError::InvalidInput(format!(
                    "block index digest at {idx} must be 64 lowercase hex characters"
                )));
            }
        }
        Ok(())
    }

    #[doc = " Exact byte range covered by zero-based `block_index`, or `None` if out of bounds."]
    #[must_use]
    pub fn block_byte_range(&self, block_index: u64) -> Option<Range<u64>> {
        if self.block_size == 0 {
            return None;
        }
        let start = block_index.checked_mul(u64::from(self.block_size))?;
        if start >= self.total_bytes {
            return None;
        }
        let end = start
            .saturating_add(u64::from(self.block_size))
            .min(self.total_bytes);
        Some(start..end)
    }

    #[doc = " Return the expected lowercase hexadecimal SHA-256 digest for `block_index`."]
    #[must_use]
    pub fn expected_block_sha256(&self, block_index: u64) -> Option<&str> {
        let idx = usize::try_from(block_index).ok()?;
        self.block_sha256s.get(idx).map(String::as_str)
    }

    #[doc = " Verify `bytes` against the expected length and SHA-256 digest for `block_index`."]
    pub fn verify_block(
        &self,
        path: &str,
        block_index: u64,
        bytes: &[u8],
    ) -> Result<(), RemoteLakeError> {
        let expected_range = self.block_byte_range(block_index).ok_or_else(|| {
            RemoteLakeError::InvalidInput(format!(
                "block index {block_index} out of bounds for `{path}`"
            ))
        })?;
        let expected_len = expected_range.end.saturating_sub(expected_range.start);
        let actual_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let expected_digest = self
            .expected_block_sha256(block_index)
            .ok_or_else(|| {
                RemoteLakeError::InvalidInput(format!(
                    "missing block digest {block_index} for `{path}`"
                ))
            })?
            .to_owned();
        if actual_len != expected_len {
            return Err(RemoteLakeError::DigestMismatch {
                path: path.to_owned(),
                block_index: Some(block_index),
                expected: expected_digest,
                actual: format!("length:{actual_len}!=expected:{expected_len}"),
            });
        }
        let actual_digest = sha256_hex(bytes);
        if actual_digest != expected_digest {
            return Err(RemoteLakeError::DigestMismatch {
                path: path.to_owned(),
                block_index: Some(block_index),
                expected: expected_digest,
                actual: actual_digest,
            });
        }
        Ok(())
    }
}

#[doc = " One immutable `Parquet` segment tracked by a [`RemoteLakeManifest`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSegment {
    #[doc = " Stable logical segment identifier within the manifest."]
    pub segment_id: String,
    #[doc = " Canonical object-store key for this segment (no leading slash)."]
    pub object_path: String,
    #[doc = " Block-level SHA-256 integrity index for range-read verification."]
    pub index: RemoteBlockIndex,
    #[doc = " Total rows written into this segment."]
    pub row_count: u64,
    #[doc = " Minimum commit sequence present in this segment."]
    pub min_commit_seq: u64,
    #[doc = " Maximum commit sequence present in this segment."]
    pub max_commit_seq: u64,
}

impl RemoteSegment {
    #[doc = " Validate segment metadata, object path syntax, and block index integrity."]
    pub fn validate(&self) -> Result<(), RemoteLakeError> {
        validate_segment_id(&self.segment_id)?;
        let parsed = ObjectPath::parse(&self.object_path).map_err(|err| {
            RemoteLakeError::InvalidInput(format!(
                "invalid segment path `{}`: {err}",
                self.object_path
            ))
        })?;
        if parsed.is_root() || parsed.as_ref() != self.object_path {
            return Err(RemoteLakeError::InvalidInput(format!(
                "segment `object_path` `{}` must be a normalized non-empty object key",
                self.object_path
            )));
        }
        if self.min_commit_seq > self.max_commit_seq {
            return Err(RemoteLakeError::InvalidInput(format!(
                "segment `{}` has `min_commit_seq` ({}) > `max_commit_seq` ({})",
                self.segment_id, self.min_commit_seq, self.max_commit_seq
            )));
        }
        self.index.validate()
    }
}

#[doc = " Canonical remote lake manifest (`norn.lake.manifest/1`)."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteLakeManifest {
    #[doc = " Canonical schema identifier ([`LAKE_MANIFEST_FORMAT`])."]
    pub format: String,
    #[doc = " Monotonically increasing manifest generation counter."]
    pub generation: u64,
    #[doc = " SHA-256 digest of the previous manifest JSON, or `None` for the initial generation."]
    pub parent_manifest_sha256: Option<String>,
    #[doc = " Governance and commit-frontier pin for this manifest generation."]
    pub snapshot: RemoteSnapshotPin,
    #[doc = " Immutable segments belonging to this manifest snapshot."]
    pub segments: Vec<RemoteSegment>,
}

impl RemoteLakeManifest {
    #[doc = " Construct an initial generation-1 [`RemoteLakeManifest`] with `LAKE_MANIFEST_FORMAT`."]
    #[must_use]
    pub fn initial(snapshot: RemoteSnapshotPin, segments: Vec<RemoteSegment>) -> Self {
        Self {
            format: LAKE_MANIFEST_FORMAT.to_owned(),
            generation: 1,
            parent_manifest_sha256: None,
            snapshot,
            segments,
        }
    }

    #[doc = " Construct the next generation manifest linked to `parent`."]
    pub fn next_generation(
        parent: &LoadedManifest,
        snapshot: RemoteSnapshotPin,
        segments: Vec<RemoteSegment>,
    ) -> Result<Self, RemoteLakeError> {
        let generation = parent.manifest.generation.checked_add(1).ok_or_else(|| {
            RemoteLakeError::InvalidInput("manifest generation overflow".to_owned())
        })?;
        Ok(Self {
            format: LAKE_MANIFEST_FORMAT.to_owned(),
            generation,
            parent_manifest_sha256: Some(parent.manifest_sha256.clone()),
            snapshot,
            segments,
        })
    }

    #[doc = " Validate manifest format, parent hash, snapshot pin, and unique validated segments."]
    pub fn validate(&self) -> Result<(), RemoteLakeError> {
        if self.format != LAKE_MANIFEST_FORMAT {
            return Err(RemoteLakeError::InvalidInput(format!(
                "unsupported manifest format `{}`, expected `{LAKE_MANIFEST_FORMAT}`",
                self.format
            )));
        }
        if self.generation == 0 {
            return Err(RemoteLakeError::InvalidInput(
                "manifest `generation` must be >= 1".to_owned(),
            ));
        }
        if self.generation == 1 && self.parent_manifest_sha256.is_some() {
            return Err(RemoteLakeError::InvalidInput(
                "generation 1 manifest must not have `parent_manifest_sha256`".to_owned(),
            ));
        }
        if self.generation > 1 {
            let Some(parent) = self.parent_manifest_sha256.as_deref() else {
                return Err(RemoteLakeError::InvalidInput(
                    "generation > 1 manifest requires `parent_manifest_sha256`".to_owned(),
                ));
            };
            if !is_valid_sha256_hex(parent) {
                return Err(RemoteLakeError::InvalidInput(
                    "`parent_manifest_sha256` must be 64 lowercase hex characters".to_owned(),
                ));
            }
        }
        self.snapshot.validate()?;
        let mut seen_ids = BTreeSet::new();
        let mut seen_paths = BTreeSet::new();
        for segment in &self.segments {
            segment.validate()?;
            if !seen_ids.insert(segment.segment_id.as_str()) {
                return Err(RemoteLakeError::InvalidInput(format!(
                    "duplicate segment id `{}` in manifest",
                    segment.segment_id
                )));
            }
            if !seen_paths.insert(segment.object_path.as_str()) {
                return Err(RemoteLakeError::InvalidInput(format!(
                    "duplicate segment object path `{}` in manifest",
                    segment.object_path
                )));
            }
        }
        Ok(())
    }

    #[doc = " Serialize this manifest to canonical UTF-8 JSON bytes."]
    pub fn canonical_json_bytes(&self) -> Result<Vec<u8>, RemoteLakeError> {
        serde_json::to_string(self)
            .map(String::into_bytes)
            .map_err(|err| RemoteLakeError::Codec(err.to_string()))
    }

    #[doc = " Compute the SHA-256 digest of this manifest's canonical JSON encoding."]
    pub fn sha256_hex(&self) -> Result<String, RemoteLakeError> {
        let bytes = self.canonical_json_bytes()?;
        Ok(sha256_hex(&bytes))
    }
}

#[doc = " Manifest read from object storage together with its conditional-update version token."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedManifest {
    #[doc = " Parsed and validated manifest payload."]
    pub manifest: RemoteLakeManifest,
    #[doc = " Object-store version/ETag token used for compare-and-swap advances."]
    pub version: UpdateVersion,
    #[doc = " Lowercase hexadecimal SHA-256 digest of the stored manifest bytes."]
    pub manifest_sha256: String,
}

#[doc = " Validate a logical segment identifier so it maps cleanly to a single path component."]
pub(crate) fn validate_segment_id(segment_id: &str) -> Result<(), RemoteLakeError> {
    if segment_id.is_empty() || segment_id.len() > 128 {
        return Err(RemoteLakeError::InvalidInput(
            "`segment_id` must be 1..=128 characters".to_owned(),
        ));
    }
    if segment_id == "." || segment_id == ".." || segment_id.contains("..") {
        return Err(RemoteLakeError::InvalidInput(format!(
            "invalid `segment_id` `{segment_id}`"
        )));
    }
    if !segment_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(RemoteLakeError::InvalidInput(format!(
            "`segment_id` `{segment_id}` contains disallowed characters"
        )));
    }
    Ok(())
}

#[doc = " Build the normalized manifest object path `{prefix}/manifest.json`."]
pub fn manifest_object_path(prefix: &str) -> Result<ObjectPath, RemoteLakeError> {
    let base = parse_prefix(prefix)?;
    Ok(base.join("manifest.json"))
}

#[doc = " Build the normalized segment object path `{prefix}/segments/{segment_id}.parquet`."]
pub fn segment_object_path(prefix: &str, segment_id: &str) -> Result<ObjectPath, RemoteLakeError> {
    validate_segment_id(segment_id)?;
    let base = parse_prefix(prefix)?;
    let file_name = if segment_id.ends_with(".parquet") {
        segment_id.to_owned()
    } else {
        format!("{segment_id}.parquet")
    };
    Ok(base.join("segments").join(file_name))
}

fn parse_prefix(prefix: &str) -> Result<ObjectPath, RemoteLakeError> {
    let trimmed = prefix.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return Ok(ObjectPath::ROOT);
    }
    ObjectPath::parse(trimmed).map_err(|err| {
        RemoteLakeError::InvalidInput(format!("invalid object-store prefix `{prefix}`: {err}"))
    })
}

#[doc = " Publish an immutable `Parquet` segment using `PutMode::Create` and compute its"]
#[doc = " [`RemoteBlockIndex`]."]
pub async fn publish_parquet_segment(
    store: &Arc<dyn ObjectStore>,
    prefix: &str,
    segment_id: &str,
    parquet_bytes: Vec<u8>,
    row_count: u64,
    seq_range: (u64, u64),
    block_size: u32,
) -> Result<RemoteSegment, RemoteLakeError> {
    if seq_range.0 > seq_range.1 {
        return Err(RemoteLakeError::InvalidInput(format!(
            "invalid commit sequence range ({}, {})",
            seq_range.0, seq_range.1
        )));
    }
    let object_path = segment_object_path(prefix, segment_id)?;
    let index = RemoteBlockIndex::compute(&parquet_bytes, block_size)?;
    let payload = PutPayload::from(parquet_bytes);
    let opts = PutOptions::from(PutMode::Create);
    let _put = store
        .put_opts(&object_path, payload, opts)
        .await
        .map_err(|err| match err {
            ObjectStoreError::AlreadyExists { path, source } => RemoteLakeError::ManifestConflict {
                path,
                detail: format!("immutable segment already exists: {source}"),
            },
            other => RemoteLakeError::ObjectStore(other.to_string()),
        })?;
    Ok(RemoteSegment {
        segment_id: segment_id.to_owned(),
        object_path: object_path.to_string(),
        index,
        row_count,
        min_commit_seq: seq_range.0,
        max_commit_seq: seq_range.1,
    })
}

#[doc = " Load and validate `{prefix}/manifest.json` along with its conditional [`UpdateVersion`]."]
pub async fn load_manifest(
    store: &Arc<dyn ObjectStore>,
    prefix: &str,
) -> Result<LoadedManifest, RemoteLakeError> {
    let path = manifest_object_path(prefix)?;
    let result = store
        .get_opts(&path, GetOptions::default())
        .await
        .map_err(|err| match err {
            ObjectStoreError::NotFound { path, .. } => RemoteLakeError::ManifestNotFound(path),
            other => RemoteLakeError::ObjectStore(other.to_string()),
        })?;
    let version = UpdateVersion {
        e_tag: result.meta.e_tag.clone(),
        version: result.meta.version.clone(),
    };
    let bytes = result
        .bytes()
        .await
        .map_err(|err| RemoteLakeError::ObjectStore(err.to_string()))?;
    let manifest_sha256 = sha256_hex(bytes.as_ref());
    let text = std::str::from_utf8(bytes.as_ref())
        .map_err(|err| RemoteLakeError::Codec(format!("manifest is not valid UTF-8: {err}")))?;
    let manifest: RemoteLakeManifest =
        serde_json::from_str(text).map_err(|err| RemoteLakeError::Codec(err.to_string()))?;
    manifest.validate()?;
    Ok(LoadedManifest {
        manifest,
        version,
        manifest_sha256,
    })
}

#[doc = " Advance `{prefix}/manifest.json` via compare-and-swap (`PutMode::Create` when"]
#[doc = " `expected` is `None`, or `PutMode::Update` when advancing from an existing generation)."]
pub async fn advance_manifest(
    store: &Arc<dyn ObjectStore>,
    prefix: &str,
    expected: Option<&LoadedManifest>,
    next: &RemoteLakeManifest,
) -> Result<LoadedManifest, RemoteLakeError> {
    next.validate()?;
    let mode = if let Some(prev) = expected {
        let expected_gen = prev.manifest.generation.checked_add(1).ok_or_else(|| {
            RemoteLakeError::InvalidInput("manifest generation overflow".to_owned())
        })?;
        if next.generation != expected_gen {
            return Err(RemoteLakeError::InvalidInput(format!(
                "expected next manifest generation {expected_gen}, got {}",
                next.generation
            )));
        }
        if next.parent_manifest_sha256.as_deref() != Some(prev.manifest_sha256.as_str()) {
            return Err(RemoteLakeError::InvalidInput(
                "next manifest `parent_manifest_sha256` must match expected manifest digest"
                    .to_owned(),
            ));
        }
        PutMode::Update(prev.version.clone())
    } else {
        if next.parent_manifest_sha256.is_some() {
            return Err(RemoteLakeError::InvalidInput(
                "initial manifest cannot specify `parent_manifest_sha256`".to_owned(),
            ));
        }
        PutMode::Create
    };
    let path = manifest_object_path(prefix)?;
    let bytes = next.canonical_json_bytes()?;
    let manifest_sha256 = sha256_hex(&bytes);
    let put_result = store
        .put_opts(&path, PutPayload::from(bytes), PutOptions::from(mode))
        .await
        .map_err(|err| match err {
            ObjectStoreError::AlreadyExists { path, source }
            | ObjectStoreError::Precondition { path, source } => {
                RemoteLakeError::ManifestConflict {
                    path,
                    detail: source.to_string(),
                }
            }
            other => RemoteLakeError::ObjectStore(other.to_string()),
        })?;
    Ok(LoadedManifest {
        manifest: next.clone(),
        version: UpdateVersion::from(put_result),
        manifest_sha256,
    })
}
