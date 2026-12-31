use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Result, anyhow};
use http::Method;
use norn_api::scope::CellScope;
use norn_cell::lake_store::manifest::{
    BlockDigestIndex, BlockDigestSidecar, BlockDigestSource, LAKE_MANIFEST_FORMAT, LakeStoreError,
    MANIFEST_FILENAME, ReaderPinGuard, SegmentDescriptor, SegmentKind, SegmentLayout,
    SegmentManifest, SnapshotPin, StreamingBlockHasher, VerifiedBlockSidecar, sha256_hex,
    validate_relative_path,
};
use rivetkit::action::Raw;
use rivetkit::{Actor, ActorHttpResponse, Ctx, Request, Response};
use serde::{Deserialize, Serialize};

use crate::blob_store::{
    BlobError, BlobUpload, BlockKey, ByteCacheStats, DisaggregatedBlobStore, DisposableByteCache,
    ObjectVersion, StorageScope, blob_store, json_refusal_rivet_response, json_rivet_response,
    parse_tenant_actor_key, validate_safe_segment,
};

#[doc = "`pub const ANALYTICS_ACTOR: &str`"]
pub const ANALYTICS_ACTOR: &str = "analytics";
#[doc = "`pub const ANALYTICS_DEFAULT_CACHE_BYTES: u64`"]
pub const ANALYTICS_DEFAULT_CACHE_BYTES: u64 = 67_108_864;
#[doc = "`pub const ANALYTICS_MAX_BODY_BYTES: usize`"]
pub const ANALYTICS_MAX_BODY_BYTES: usize = 33_554_432;
#[doc = "`pub const ANALYTICS_MAX_INLINE_PAYLOAD_BYTES: usize`"]
pub const ANALYTICS_MAX_INLINE_PAYLOAD_BYTES: usize = 10_485_760;

const VERIFY_STREAM_CHUNK_BYTES: u64 = 4_194_304;

type CachedBlocksResult = (BTreeMap<u64, Arc<[u8]>>, Vec<u64>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct PublishSegmentRequest`"]
pub struct PublishSegmentRequest {
    #[doc = "`pub segment_id: String`"]
    pub segment_id: String,
    #[doc = "`pub kind: SegmentKind`"]
    pub kind: SegmentKind,
    #[doc = "`pub object_path: String`"]
    pub object_path: String,
    #[doc = "`pub block_size: u32`"]
    pub block_size: u32,
    #[doc = "`pub payload: Vec<u8>`"]
    pub payload: Vec<u8>,
    #[doc = "`pub row_count: u64`"]
    pub row_count: u64,
    #[doc = "`pub snapshot: SnapshotPin`"]
    pub snapshot: SnapshotPin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[doc = "`pub layout: Option<SegmentLayout>`"]
    pub layout: Option<SegmentLayout>,
    #[serde(default)]
    #[doc = "`pub supersede_segment_ids: Vec<String>`"]
    pub supersede_segment_ids: Vec<String>,
    #[serde(default)]
    #[doc = "`pub tombstone_segment_ids: Vec<String>`"]
    pub tombstone_segment_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct PublishStagedSegmentRequest`"]
pub struct PublishStagedSegmentRequest {
    #[doc = "`pub segment_id: String`"]
    pub segment_id: String,
    #[doc = "`pub kind: SegmentKind`"]
    pub kind: SegmentKind,
    #[doc = "`pub object_path: String`"]
    pub object_path: String,
    #[doc = "`pub index: BlockDigestSource`"]
    pub index: BlockDigestSource,
    #[doc = "`pub row_count: u64`"]
    pub row_count: u64,
    #[doc = "`pub snapshot: SnapshotPin`"]
    pub snapshot: SnapshotPin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[doc = "`pub layout: Option<SegmentLayout>`"]
    pub layout: Option<SegmentLayout>,
    #[serde(default)]
    #[doc = "`pub supersede_segment_ids: Vec<String>`"]
    pub supersede_segment_ids: Vec<String>,
    #[serde(default)]
    #[doc = "`pub tombstone_segment_ids: Vec<String>`"]
    pub tombstone_segment_ids: Vec<String>,
}

#[derive(Deserialize)]
struct PublishKindProbe {
    #[serde(default)]
    index: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    payload: Option<serde::de::IgnoredAny>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct LoadedAnalyticsManifest`"]
pub struct LoadedAnalyticsManifest {
    #[doc = "`pub manifest: SegmentManifest`"]
    pub manifest: SegmentManifest,
    #[doc = "`pub sha256: String`"]
    pub sha256: String,
    #[doc = "`pub e_tag: String`"]
    pub e_tag: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct RangeReadRequest`"]
pub struct RangeReadRequest {
    #[doc = "`pub segment_id: String`"]
    pub segment_id: String,
    #[doc = "`pub start: u64`"]
    pub start: u64,
    #[doc = "`pub end: u64`"]
    pub end: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct RangeReadResponse`"]
pub struct RangeReadResponse {
    #[doc = "`pub generation: u64`"]
    pub generation: u64,
    #[doc = "`pub segment_id: String`"]
    pub segment_id: String,
    #[doc = "`pub start: u64`"]
    pub start: u64,
    #[doc = "`pub end: u64`"]
    pub end: u64,
    #[doc = "`pub data: Vec<u8>`"]
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[doc = "`pub struct GcRequest {}`"]
pub struct GcRequest {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct GcResponse`"]
pub struct GcResponse {
    #[doc = "`pub generation: u64`"]
    pub generation: u64,
    #[doc = "`pub gc_floor: u64`"]
    pub gc_floor: u64,
    #[doc = "`pub deleted_segment_ids: Vec<String>`"]
    pub deleted_segment_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct AnalyticsIoStats`"]
pub struct AnalyticsIoStats {
    #[doc = "`pub remote_gets: u64`"]
    pub remote_gets: u64,
    #[doc = "`pub remote_bytes: u64`"]
    pub remote_bytes: u64,
    #[doc = "`pub cache: ByteCacheStats`"]
    pub cache: ByteCacheStats,
}

#[derive(Debug)]
#[doc = "`pub struct AnalyticsReadPin`"]
pub struct AnalyticsReadPin {
    _guard: ReaderPinGuard,
    _store: Arc<dyn DisaggregatedBlobStore>,
}

#[doc = "`pub struct StagedSegmentWriter`"]
pub struct StagedSegmentWriter {
    store: Arc<dyn DisaggregatedBlobStore>,
    coordination: Arc<StorageScope>,
    scope_prefix: String,
    manifest_key: String,
    upload: Box<dyn BlobUpload>,
    hasher: StreamingBlockHasher,
    segment_key: String,
    sidecar_key: String,
    sidecar_path: String,
}

impl std::fmt::Debug for StagedSegmentWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StagedSegmentWriter")
            .field("segment_key", &self.segment_key)
            .field("sidecar_key", &self.sidecar_key)
            .field("total_bytes", &self.hasher.total_bytes())
            .finish_non_exhaustive()
    }
}

impl StagedSegmentWriter {
    #[must_use]
    #[doc = "`pub const fn total_bytes(&self) -> u64`"]
    pub const fn total_bytes(&self) -> u64 {
        self.hasher.total_bytes()
    }

    #[doc = "`pub async fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), LakeStoreError>`\n\n# Errors\n\n`Result<(), LakeStoreError>`"]
    pub async fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), LakeStoreError> {
        self.upload
            .write_chunk(chunk)
            .await
            .map_err(|err| LakeStoreError::Storage(err.to_string()))?;
        self.hasher.update(chunk)
    }

    #[doc = "`pub async fn finish(self) -> Result<BlockDigestSidecar, LakeStoreError>`\n\n# Errors\n\n`Result<BlockDigestSidecar, LakeStoreError>`"]
    pub async fn finish(self) -> Result<BlockDigestSidecar, LakeStoreError> {
        let (sidecar, sidecar_bytes) = self.hasher.finish_sidecar(self.sidecar_path)?;
        if let Err(err) = self.upload.finish().await {
            return Err(LakeStoreError::Storage(err.to_string()));
        }
        if let Err(sidecar_err) = self
            .store
            .put_create(&self.sidecar_key, sidecar_bytes)
            .await
        {
            let _gate = self.coordination.gate.write().await;
            let live =
                load_live_scoped_paths(self.store.as_ref(), &self.scope_prefix, &self.manifest_key)
                    .await;
            match live {
                Ok(paths) if paths.contains(&self.segment_key) => {
                    return Err(LakeStoreError::Storage(sidecar_err.to_string()));
                }
                Ok(_) => {
                    if let Err(cleanup_err) = self.store.delete(&self.segment_key).await {
                        return Err(LakeStoreError::Storage(format!(
                            "sidecar write failed ({sidecar_err}); segment rollback failed ({cleanup_err})"
                        )));
                    }
                    return Err(LakeStoreError::Storage(sidecar_err.to_string()));
                }
                Err(manifest_err) => {
                    return Err(LakeStoreError::Storage(format!(
                        "sidecar write failed ({sidecar_err}); segment left in place because live manifest check failed ({manifest_err})"
                    )));
                }
            }
        }
        Ok(sidecar)
    }

    #[doc = "`pub async fn abort(self) -> Result<(), LakeStoreError>`\n\n# Errors\n\n`Result<(), LakeStoreError>`"]
    pub async fn abort(self) -> Result<(), LakeStoreError> {
        self.upload
            .abort()
            .await
            .map_err(|err| LakeStoreError::Storage(err.to_string()))
    }
}

enum ResolvedBlockIndex<'a> {
    Inline(&'a BlockDigestIndex),
    Sidecar(VerifiedBlockSidecar),
}

impl ResolvedBlockIndex<'_> {
    fn block_range(&self, block_idx: u64) -> Result<(u64, u64), LakeStoreError> {
        let range = match self {
            Self::Inline(inline) => inline.block_range(block_idx),
            Self::Sidecar(sidecar) => sidecar.block_range(block_idx),
        };
        range.ok_or_else(|| {
            LakeStoreError::InvalidBlockIndex(format!("block index {block_idx} out of bounds"))
        })
    }

    fn block_digest_hex(&self, block_idx: u64) -> Result<String, LakeStoreError> {
        match self {
            Self::Inline(inline) => {
                let idx = to_usize(block_idx, "block index")?;
                inline.block_sha256s.get(idx).cloned().ok_or_else(|| {
                    LakeStoreError::InvalidBlockIndex(format!(
                        "missing digest for block {block_idx}"
                    ))
                })
            }
            Self::Sidecar(sidecar) => sidecar.block_digest_hex(block_idx),
        }
    }

    fn verify_block(&self, block_idx: u64, slice: &[u8]) -> Result<(), LakeStoreError> {
        match self {
            Self::Inline(inline) => inline.verify_block(block_idx, slice),
            Self::Sidecar(sidecar) => sidecar.verify_block(block_idx, slice),
        }
    }

    fn whole_sha256(&self) -> &str {
        match self {
            Self::Inline(inline) => &inline.whole_sha256,
            Self::Sidecar(sidecar) => &sidecar.descriptor().whole_sha256,
        }
    }
}

struct NextSegmentSpec<'a> {
    segment_id: &'a str,
    kind: SegmentKind,
    object_path: &'a str,
    index: BlockDigestSource,
    row_count: u64,
    snapshot: &'a SnapshotPin,
    layout: Option<&'a SegmentLayout>,
    supersede_segment_ids: &'a [String],
    tombstone_segment_ids: &'a [String],
}

#[derive(Debug)]
#[doc = "`pub struct AnalyticsActorService`"]
pub struct AnalyticsActorService {
    store: Arc<dyn DisaggregatedBlobStore>,
    scope: CellScope,
    scope_prefix: String,
    cache: DisposableByteCache,
    coordination: Arc<StorageScope>,
    validated: Mutex<Option<(u64, Arc<LoadedAnalyticsManifest>)>>,
    remote_io: Mutex<(u64, u64)>,
}

impl AnalyticsActorService {
    #[doc = "`pub fn new(store: Arc<dyn DisaggregatedBlobStore>, scope: CellScope, cache_max_bytes: u64) -> Result<Self, LakeStoreError>`\n\n# Errors\n\n`Result<Self, LakeStoreError>`"]
    pub fn new(
        store: Arc<dyn DisaggregatedBlobStore>,
        scope: CellScope,
        cache_max_bytes: u64,
    ) -> Result<Self, LakeStoreError> {
        validate_safe_segment("org_id", &scope.org_id).map_err(|_err| {
            LakeStoreError::InvalidPath {
                path: scope.org_id.clone(),
                reason: "invalid org_id segment",
            }
        })?;
        validate_safe_segment("environment_id", &scope.environment_id).map_err(|_err| {
            LakeStoreError::InvalidPath {
                path: scope.environment_id.clone(),
                reason: "invalid environment_id segment",
            }
        })?;
        let scope_prefix = format!("lake/{}/{}", scope.org_id, scope.environment_id);
        validate_relative_path(&scope_prefix)?;
        let coordination = store.storage_scope(&scope_prefix);
        Ok(Self {
            cache: DisposableByteCache::scoped(
                ANALYTICS_ACTOR,
                &scope,
                "segments",
                Arc::clone(&coordination),
                cache_max_bytes,
            ),
            store,
            scope,
            scope_prefix,
            coordination,
            validated: Mutex::new(None),
            remote_io: Mutex::new((0, 0)),
        })
    }

    #[must_use]
    #[doc = "`pub const fn cache(&self) -> &DisposableByteCache`"]
    pub const fn cache(&self) -> &DisposableByteCache {
        &self.cache
    }

    #[must_use]
    #[doc = "`pub fn stats(&self) -> AnalyticsIoStats`"]
    pub fn stats(&self) -> AnalyticsIoStats {
        let (remote_gets, remote_bytes) = *self
            .remote_io
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        AnalyticsIoStats {
            remote_gets,
            remote_bytes,
            cache: self.cache.stats(),
        }
    }

    #[doc = "`pub fn scoped_key(&self, relative_path: &str) -> Result<String, LakeStoreError>`\n\n# Errors\n\n`Result<String, LakeStoreError>`"]
    pub fn scoped_key(&self, relative_path: &str) -> Result<String, LakeStoreError> {
        validate_relative_path(relative_path)?;
        Ok(format!("{}/{relative_path}", self.scope_prefix))
    }

    #[doc = "`pub async fn begin_staged_upload(&self, object_path: &str, sidecar_path: &str, block_size: u32) -> Result<StagedSegmentWriter, LakeStoreError>`\n\n# Errors\n\n`Result<StagedSegmentWriter, LakeStoreError>`"]
    pub async fn begin_staged_upload(
        &self,
        object_path: &str,
        sidecar_path: &str,
        block_size: u32,
    ) -> Result<StagedSegmentWriter, LakeStoreError> {
        validate_segment_relative_path(object_path)?;
        validate_segment_relative_path(sidecar_path)?;
        if object_path.eq_ignore_ascii_case(sidecar_path) {
            return Err(LakeStoreError::InvalidManifest(
                "sidecar_path must differ from object_path".to_owned(),
            ));
        }
        let hasher = StreamingBlockHasher::new(block_size)?;
        let segment_key = self.scoped_key(object_path)?;
        let sidecar_key = self.scoped_key(sidecar_path)?;
        let manifest_key = self.scoped_key(MANIFEST_FILENAME)?;
        if let Some(current) = self.load_manifest().await? {
            for seg in &current.manifest.segments {
                for existing in seg.referenced_object_paths() {
                    if existing.eq_ignore_ascii_case(object_path)
                        || existing.eq_ignore_ascii_case(sidecar_path)
                    {
                        return Err(LakeStoreError::InvalidManifest(
                            "segment paths are immutable and cannot be reused".to_owned(),
                        ));
                    }
                }
            }
        }
        let upload = self
            .store
            .begin_upload(&segment_key)
            .await
            .map_err(|err| LakeStoreError::Storage(err.to_string()))?;
        Ok(StagedSegmentWriter {
            store: Arc::clone(&self.store),
            coordination: Arc::clone(&self.coordination),
            scope_prefix: self.scope_prefix.clone(),
            manifest_key,
            upload,
            hasher,
            segment_key,
            sidecar_key,
            sidecar_path: sidecar_path.to_owned(),
        })
    }

    #[doc = "`pub async fn load_manifest(&self) -> Result<Option<LoadedAnalyticsManifest>, LakeStoreError>`\n\n# Errors\n\n`Result<Option<LoadedAnalyticsManifest>, LakeStoreError>`"]
    pub async fn load_manifest(&self) -> Result<Option<LoadedAnalyticsManifest>, LakeStoreError> {
        let key = self.scoped_key(MANIFEST_FILENAME)?;
        let (bytes, version) = match self.store.get(&key).await {
            Ok(pair) => pair,
            Err(BlobError::NotFound(_)) => return Ok(None),
            Err(
                err @ (BlobError::AlreadyExists(_)
                | BlobError::PreconditionFailed(_)
                | BlobError::InvalidPath { .. }
                | BlobError::Io(_)
                | BlobError::Internal(_)),
            ) => return Err(LakeStoreError::Storage(err.to_string())),
        };
        let manifest: SegmentManifest = serde_json::from_slice(&bytes)?;
        manifest.validate()?;
        if manifest.snapshot.org_id != self.scope.org_id
            || manifest.snapshot.environment_id != self.scope.environment_id
        {
            return Err(LakeStoreError::InvalidManifest(
                "stored lake manifest snapshot scope mismatch".to_owned(),
            ));
        }
        let canonical = manifest.canonical_bytes()?;
        let expected_sha = sha256_hex(&canonical);
        let actual_sha = sha256_hex(&bytes);
        if bytes != canonical {
            return Err(LakeStoreError::DigestMismatch {
                context: "manifest canonical encoding".to_owned(),
                expected: expected_sha,
                actual: actual_sha,
            });
        }
        Ok(Some(LoadedAnalyticsManifest {
            manifest,
            sha256: expected_sha,
            e_tag: version.e_tag,
        }))
    }

    #[doc = "`pub async fn load_and_pin_manifest(&self) -> Result<Option<(Arc<LoadedAnalyticsManifest>, AnalyticsReadPin)>, LakeStoreError>`\n\n# Errors\n\n`Result<Option<(Arc<LoadedAnalyticsManifest>, AnalyticsReadPin)>, LakeStoreError>`"]
    pub async fn load_and_pin_manifest(
        &self,
    ) -> Result<Option<(Arc<LoadedAnalyticsManifest>, AnalyticsReadPin)>, LakeStoreError> {
        let _reader = self.coordination.gate.read().await;
        let revision = self
            .coordination
            .revision
            .load(std::sync::atomic::Ordering::Acquire);
        let cached = self
            .validated
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|(version, _)| *version == revision)
            .map(|(_, loaded)| Arc::clone(loaded));
        let loaded = if let Some(snapshot) = cached {
            snapshot
        } else {
            let Some(snapshot) = self.load_manifest().await? else {
                return Ok(None);
            };
            let snapshot = Arc::new(snapshot);
            *self
                .validated
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some((revision, Arc::clone(&snapshot)));
            snapshot
        };
        let guard = self.coordination.pins.try_pin(loaded.manifest.generation)?;
        Ok(Some((
            loaded,
            AnalyticsReadPin {
                _guard: guard,
                _store: Arc::clone(&self.store),
            },
        )))
    }

    async fn recover_staging(
        &self,
        current: Option<&LoadedAnalyticsManifest>,
    ) -> Result<(), LakeStoreError> {
        let live = current
            .into_iter()
            .flat_map(|m| &m.manifest.segments)
            .flat_map(SegmentDescriptor::referenced_object_paths)
            .map(|path| self.scoped_key(path))
            .collect::<Result<BTreeSet<_>, _>>()?;
        crate::blob_store::finish_cleanup(
            self.store.as_ref(),
            &self.scoped_key(MANIFEST_FILENAME)?,
            &live,
        )
        .await
        .map_err(|err| LakeStoreError::Storage(err.to_string()))
    }

    #[doc = "`pub async fn publish_segment(&self, req: &PublishSegmentRequest) -> Result<LoadedAnalyticsManifest, LakeStoreError>`\n\n# Errors\n\n`Result<LoadedAnalyticsManifest, LakeStoreError>`"]
    pub async fn publish_segment(
        &self,
        req: &PublishSegmentRequest,
    ) -> Result<LoadedAnalyticsManifest, LakeStoreError> {
        if req.payload.len() > ANALYTICS_MAX_INLINE_PAYLOAD_BYTES {
            return Err(LakeStoreError::InvalidManifest(format!(
                "inline segment payload {} bytes exceeds {} byte limit; use staged upload",
                req.payload.len(),
                ANALYTICS_MAX_INLINE_PAYLOAD_BYTES
            )));
        }
        validate_segment_relative_path(&req.object_path)?;
        self.validate_snapshot_scope(&req.snapshot)?;

        let index = BlockDigestIndex::from_bytes(&req.payload, req.block_size)?;
        let seg_key = self.scoped_key(&req.object_path)?;
        let _publisher = self.coordination.gate.write().await;
        let current = self.load_manifest().await?;
        let next_manifest = build_next_manifest(
            current.as_ref(),
            NextSegmentSpec {
                segment_id: &req.segment_id,
                kind: req.kind,
                object_path: &req.object_path,
                index: BlockDigestSource::Inline(index),
                row_count: req.row_count,
                snapshot: &req.snapshot,
                layout: req.layout.as_ref(),
                supersede_segment_ids: &req.supersede_segment_ids,
                tombstone_segment_ids: &req.tombstone_segment_ids,
            },
        )?;
        next_manifest.validate()?;
        let canonical = next_manifest.canonical_bytes()?;
        let added = next_manifest
            .segments
            .last()
            .ok_or_else(|| LakeStoreError::InvalidManifest("missing new segment".to_owned()))?;
        self.recover_staging(current.as_ref()).await?;
        crate::blob_store::plan_cleanup(
            self.store.as_ref(),
            &self.scoped_key(MANIFEST_FILENAME)?,
            std::slice::from_ref(&seg_key),
        )
        .await
        .map_err(|err| LakeStoreError::Storage(err.to_string()))?;
        self.publish_immutable_blob(&seg_key, &req.payload, added.index.whole_sha256())
            .await?;
        self.commit_manifest_cas(current.as_ref(), next_manifest, canonical)
            .await
    }

    #[doc = "`pub async fn publish_staged_segment(&self, req: &PublishStagedSegmentRequest) -> Result<LoadedAnalyticsManifest, LakeStoreError>`\n\n# Errors\n\n`Result<LoadedAnalyticsManifest, LakeStoreError>`"]
    pub async fn publish_staged_segment(
        &self,
        req: &PublishStagedSegmentRequest,
    ) -> Result<LoadedAnalyticsManifest, LakeStoreError> {
        validate_segment_relative_path(&req.object_path)?;
        if let Some(sidecar) = req.index.sidecar() {
            validate_segment_relative_path(&sidecar.sidecar_path)?;
        }
        self.validate_snapshot_scope(&req.snapshot)?;
        req.index.validate()?;
        if let Some(layout) = &req.layout {
            layout.validate(req.row_count)?;
        }

        let seg_key = self.scoped_key(&req.object_path)?;
        let sidecar_key = req
            .index
            .sidecar()
            .map(|sidecar| self.scoped_key(&sidecar.sidecar_path))
            .transpose()?;
        self.verify_staged_objects(&seg_key, &req.index, sidecar_key.as_deref())
            .await?;

        let _publisher = self.coordination.gate.write().await;
        let current = self.load_manifest().await?;
        let next_manifest = build_next_manifest(
            current.as_ref(),
            NextSegmentSpec {
                segment_id: &req.segment_id,
                kind: req.kind,
                object_path: &req.object_path,
                index: req.index.clone(),
                row_count: req.row_count,
                snapshot: &req.snapshot,
                layout: req.layout.as_ref(),
                supersede_segment_ids: &req.supersede_segment_ids,
                tombstone_segment_ids: &req.tombstone_segment_ids,
            },
        )?;
        next_manifest.validate()?;
        let canonical = next_manifest.canonical_bytes()?;
        self.recover_staging(current.as_ref()).await?;
        let actual_len = self
            .staged_object_len(&seg_key, "staged segment object")
            .await?;
        if actual_len != req.index.total_bytes() {
            return Err(LakeStoreError::InvalidManifest(format!(
                "staged segment `{seg_key}` length {actual_len} disagrees with descriptor total_bytes {}",
                req.index.total_bytes()
            )));
        }
        if let (BlockDigestSource::Sidecar(sidecar), Some(sidecar_key)) =
            (&req.index, sidecar_key.as_deref())
        {
            self.load_verified_sidecar_uncached(sidecar_key, sidecar)
                .await?;
        }
        let mut staged_paths = Vec::with_capacity(2);
        staged_paths.push(seg_key);
        if let Some(sidecar) = sidecar_key {
            staged_paths.push(sidecar);
        }
        crate::blob_store::plan_cleanup(
            self.store.as_ref(),
            &self.scoped_key(MANIFEST_FILENAME)?,
            &staged_paths,
        )
        .await
        .map_err(|err| LakeStoreError::Storage(err.to_string()))?;
        self.commit_manifest_cas(current.as_ref(), next_manifest, canonical)
            .await
    }

    fn validate_snapshot_scope(&self, snapshot: &SnapshotPin) -> Result<(), LakeStoreError> {
        if snapshot.org_id != self.scope.org_id
            || snapshot.environment_id != self.scope.environment_id
        {
            return Err(LakeStoreError::InvalidManifest(
                "segment snapshot org_id or environment_id disagrees with actor scope".to_owned(),
            ));
        }
        Ok(())
    }

    async fn verify_staged_objects(
        &self,
        seg_key: &str,
        index: &BlockDigestSource,
        sidecar_key: Option<&str>,
    ) -> Result<(), LakeStoreError> {
        let actual_len = self
            .staged_object_len(seg_key, "staged segment object")
            .await?;
        let expected_total = index.total_bytes();
        if actual_len != expected_total {
            return Err(LakeStoreError::InvalidManifest(format!(
                "staged segment `{seg_key}` length {actual_len} disagrees with descriptor total_bytes {expected_total}"
            )));
        }
        let verified_sidecar = match (index, sidecar_key) {
            (BlockDigestSource::Sidecar(sidecar), Some(sidecar_key)) => Some(
                self.load_verified_sidecar_uncached(sidecar_key, sidecar)
                    .await?,
            ),
            (BlockDigestSource::Sidecar(_), None) => {
                return Err(LakeStoreError::InvalidManifest(
                    "sidecar descriptor missing scoped key".to_owned(),
                ));
            }
            (BlockDigestSource::Inline(_), _) => None,
        };
        let mut hasher = StreamingBlockHasher::new(index.block_size())?;
        let mut offset = 0_u64;
        while offset < expected_total {
            let chunk_end = offset
                .saturating_add(VERIFY_STREAM_CHUNK_BYTES)
                .min(expected_total);
            let expected_chunk = checked_sub(chunk_end, offset)?;
            let chunk = self
                .store
                .get_range(seg_key, offset, chunk_end)
                .await
                .map_err(|err| LakeStoreError::Storage(err.to_string()))?;
            let chunk_len = u64::try_from(chunk.len()).map_err(|_err| {
                LakeStoreError::InvalidBlockIndex("staged chunk length overflows u64".to_owned())
            })?;
            if chunk_len != expected_chunk {
                return Err(LakeStoreError::DigestMismatch {
                    context: format!(
                        "staged segment `{seg_key}` range [{offset}, {chunk_end}) truncated"
                    ),
                    expected: index.whole_sha256().to_owned(),
                    actual: sha256_hex(&chunk),
                });
            }
            hasher.update(&chunk)?;
            offset = chunk_end;
        }
        match index {
            BlockDigestSource::Inline(expected_inline) => {
                let computed = hasher.finish_inline()?;
                if computed.whole_sha256 != expected_inline.whole_sha256
                    || computed.block_sha256s != expected_inline.block_sha256s
                {
                    return Err(LakeStoreError::DigestMismatch {
                        context: format!("staged segment `{seg_key}` inline block index"),
                        expected: expected_inline.whole_sha256.clone(),
                        actual: computed.whole_sha256,
                    });
                }
            }
            BlockDigestSource::Sidecar(expected_sidecar) => {
                let (computed_sidecar, computed_bytes) =
                    hasher.finish_sidecar(expected_sidecar.sidecar_path.clone())?;
                if computed_sidecar.whole_sha256 != expected_sidecar.whole_sha256 {
                    return Err(LakeStoreError::DigestMismatch {
                        context: format!("staged segment `{seg_key}` whole digest"),
                        expected: expected_sidecar.whole_sha256.clone(),
                        actual: computed_sidecar.whole_sha256,
                    });
                }
                let stored = verified_sidecar.ok_or_else(|| {
                    LakeStoreError::InvalidManifest("missing verified sidecar".to_owned())
                })?;
                if computed_sidecar.index_sha256 != expected_sidecar.index_sha256
                    || computed_bytes.as_slice() != stored.as_bytes().as_ref()
                {
                    return Err(LakeStoreError::DigestMismatch {
                        context: format!(
                            "staged segment `{seg_key}` disagrees with sidecar `{}`",
                            expected_sidecar.sidecar_path
                        ),
                        expected: expected_sidecar.index_sha256.clone(),
                        actual: computed_sidecar.index_sha256,
                    });
                }
            }
        }
        Ok(())
    }

    async fn staged_object_len(&self, key: &str, label: &str) -> Result<u64, LakeStoreError> {
        match self.store.len(key).await {
            Ok(len) => Ok(len),
            Err(BlobError::NotFound(_)) => Err(LakeStoreError::InvalidManifest(format!(
                "{label} `{key}` does not exist"
            ))),
            Err(
                err @ (BlobError::AlreadyExists(_)
                | BlobError::PreconditionFailed(_)
                | BlobError::InvalidPath { .. }
                | BlobError::Io(_)
                | BlobError::Internal(_)),
            ) => Err(LakeStoreError::Storage(err.to_string())),
        }
    }

    async fn load_verified_sidecar_uncached(
        &self,
        sidecar_key: &str,
        sidecar: &BlockDigestSidecar,
    ) -> Result<VerifiedBlockSidecar, LakeStoreError> {
        let expected_len = VerifiedBlockSidecar::expected_byte_len(sidecar)?;
        let actual_len = self
            .staged_object_len(sidecar_key, "block digest sidecar")
            .await?;
        if actual_len != expected_len {
            return Err(LakeStoreError::InvalidBlockIndex(format!(
                "sidecar `{sidecar_key}` length {actual_len} disagrees with expected {expected_len} bytes"
            )));
        }
        let (sidecar_bytes, _) = self
            .store
            .get(sidecar_key)
            .await
            .map_err(|err| LakeStoreError::Storage(err.to_string()))?;
        VerifiedBlockSidecar::verify(Arc::from(sidecar_bytes), sidecar)
    }

    async fn commit_manifest_cas(
        &self,
        current: Option<&LoadedAnalyticsManifest>,
        next_manifest: SegmentManifest,
        canonical: Vec<u8>,
    ) -> Result<LoadedAnalyticsManifest, LakeStoreError> {
        let next_sha = sha256_hex(&canonical);
        let expected_ver = current.map(|loaded| ObjectVersion {
            e_tag: loaded.e_tag.clone(),
        });
        let manifest_key = self.scoped_key(MANIFEST_FILENAME)?;
        let committed_ver = match self
            .store
            .put_cas(&manifest_key, expected_ver.as_ref(), canonical)
            .await
        {
            Ok(ver) => ver,
            Err(err) => {
                let latest = self.load_manifest().await?;
                self.recover_staging(latest.as_ref()).await?;
                return Err(match err {
                    BlobError::AlreadyExists(detail) | BlobError::PreconditionFailed(detail) => {
                        LakeStoreError::ManifestConflict(format!(
                            "{detail}; staged objects reclaimed, re-stage before retry"
                        ))
                    }
                    other @ (BlobError::NotFound(_)
                    | BlobError::Io(_)
                    | BlobError::InvalidPath { .. }
                    | BlobError::Internal(_)) => LakeStoreError::Storage(other.to_string()),
                });
            }
        };
        Ok(LoadedAnalyticsManifest {
            manifest: next_manifest,
            sha256: next_sha,
            e_tag: committed_ver.e_tag,
        })
    }

    #[doc = "`pub async fn read_verified_range(&self, segment_id: &str, start: u64, end: u64) -> Result<RangeReadResponse, LakeStoreError>`\n\n# Errors\n\n`Result<RangeReadResponse, LakeStoreError>`"]
    pub async fn read_verified_range(
        &self,
        segment_id: &str,
        start: u64,
        end: u64,
    ) -> Result<RangeReadResponse, LakeStoreError> {
        let Some((loaded, _pin)) = self.load_and_pin_manifest().await? else {
            return Err(LakeStoreError::InvalidManifest(
                "no analytics manifest exists for this tenant".to_owned(),
            ));
        };
        let desc = loaded
            .manifest
            .active_segments(None)
            .into_iter()
            .find(|seg| seg.segment_id == segment_id)
            .ok_or_else(|| {
                LakeStoreError::InvalidManifest(format!(
                    "segment `{segment_id}` not found in manifest generation {}",
                    loaded.manifest.generation
                ))
            })?;
        let data = self.read_pinned_range(desc, start, end).await?;
        Ok(RangeReadResponse {
            generation: loaded.manifest.generation,
            segment_id: segment_id.to_owned(),
            start,
            end,
            data,
        })
    }

    #[doc = "`pub async fn read_descriptor_range(&self, desc: &SegmentDescriptor, start: u64, end: u64) -> Result<Vec<u8>, LakeStoreError>`\n\n# Errors\n\n`Result<Vec<u8>, LakeStoreError>`"]
    pub async fn read_descriptor_range(
        &self,
        desc: &SegmentDescriptor,
        start: u64,
        end: u64,
    ) -> Result<Vec<u8>, LakeStoreError> {
        let Some((loaded, _pin)) = self.load_and_pin_manifest().await? else {
            return Err(LakeStoreError::InvalidManifest(
                "missing analytics manifest".to_owned(),
            ));
        };
        if !loaded.manifest.active_segments(None).contains(&desc) {
            return Err(LakeStoreError::InvalidManifest(
                "descriptor is not active in this tenant".to_owned(),
            ));
        }
        self.read_pinned_range(desc, start, end).await
    }

    async fn resolve_block_index<'a>(
        &self,
        source: &'a BlockDigestSource,
    ) -> Result<ResolvedBlockIndex<'a>, LakeStoreError> {
        match source {
            BlockDigestSource::Inline(inline) => Ok(ResolvedBlockIndex::Inline(inline)),
            BlockDigestSource::Sidecar(sidecar) => {
                if let Some(cached) = self
                    .cache
                    .get_verified(&sidecar.sidecar_path, &sidecar.index_sha256)
                {
                    let verified = VerifiedBlockSidecar::verify(cached, sidecar)?;
                    return Ok(ResolvedBlockIndex::Sidecar(verified));
                }
                let sidecar_key = self.scoped_key(&sidecar.sidecar_path)?;
                let expected_len = VerifiedBlockSidecar::expected_byte_len(sidecar)?;
                let actual_len = self
                    .store
                    .len(&sidecar_key)
                    .await
                    .map_err(|err| LakeStoreError::Storage(err.to_string()))?;
                if actual_len != expected_len {
                    return Err(LakeStoreError::Storage(format!(
                        "committed sidecar `{sidecar_key}` length {actual_len} disagrees with expected {expected_len} bytes"
                    )));
                }
                let (sidecar_bytes, _) = self
                    .store
                    .get(&sidecar_key)
                    .await
                    .map_err(|err| LakeStoreError::Storage(err.to_string()))?;
                let verified = VerifiedBlockSidecar::verify(Arc::from(sidecar_bytes), sidecar)?;
                let fetched_len = u64::try_from(verified.as_bytes().len()).map_err(|_err| {
                    LakeStoreError::InvalidBlockIndex(
                        "fetched sidecar length overflows u64".to_owned(),
                    )
                })?;
                self.record_remote_fetch(fetched_len);
                self.cache.insert(
                    BlockKey::whole(&sidecar.sidecar_path, &sidecar.index_sha256),
                    Arc::clone(verified.as_bytes()),
                );
                Ok(ResolvedBlockIndex::Sidecar(verified))
            }
        }
    }

    async fn read_pinned_range(
        &self,
        desc: &SegmentDescriptor,
        start: u64,
        end: u64,
    ) -> Result<Vec<u8>, LakeStoreError> {
        desc.index.validate()?;
        let full_key = self.scoped_key(&desc.object_path)?;
        let total_bytes = desc.index.total_bytes();
        if start > end || end > total_bytes {
            return Err(LakeStoreError::InvalidRange {
                start,
                end,
                total_bytes,
            });
        }
        if start == end {
            return Ok(Vec::new());
        }
        let (first_block, last_block) = desc.index.covering_blocks(start, end)?;
        let resolved = self.resolve_block_index(&desc.index).await?;
        let (mut blocks, missing) =
            self.read_cached_blocks(&desc.object_path, &resolved, first_block, last_block)?;
        for (run_start, run_end) in coalesce_contiguous_blocks(&missing) {
            self.fetch_and_verify_run(
                &full_key,
                &desc.object_path,
                &resolved,
                run_start,
                run_end,
                &mut blocks,
            )
            .await?;
        }
        assemble_range(&resolved, &blocks, first_block, last_block, start, end)
    }

    #[doc = "`pub async fn gc(&self) -> Result<GcResponse, LakeStoreError>`\n\n# Errors\n\n`Result<GcResponse, LakeStoreError>`"]
    pub async fn gc(&self) -> Result<GcResponse, LakeStoreError> {
        let _writer = self.coordination.gate.write().await;
        let loaded = self.load_manifest().await?;
        self.recover_staging(loaded.as_ref()).await?;
        let Some(loaded) = loaded else {
            return Ok(GcResponse {
                generation: 0,
                gc_floor: 0,
                deleted_segment_ids: Vec::new(),
            });
        };
        let current = &loaded.manifest;
        current.validate()?;
        let cutoff = self.coordination.pins.advance_gc_floor(current.generation);

        let reclaimed = self
            .coordination
            .reclaimed_before
            .load(std::sync::atomic::Ordering::Acquire);
        let active_paths: BTreeSet<String> = current
            .segments
            .iter()
            .filter(|seg| seg.superseded_by.is_none())
            .flat_map(SegmentDescriptor::referenced_object_paths)
            .map(str::to_ascii_lowercase)
            .collect();
        let mut deleted = Vec::new();
        let mut seen_paths = BTreeSet::new();
        for candidate in &current.segments {
            candidate.validate(Some(current.generation))?;
            let Some(superseded_at) = candidate.superseded_by else {
                continue;
            };
            if superseded_at < reclaimed || superseded_at >= cutoff {
                continue;
            }
            let mut removed_any = false;
            for path in candidate.referenced_object_paths() {
                let identity = path.to_ascii_lowercase();
                if active_paths.contains(&identity) || !seen_paths.insert(identity) {
                    continue;
                }
                let key = self.scoped_key(path)?;
                if self
                    .store
                    .delete(&key)
                    .await
                    .map_err(|err| LakeStoreError::Storage(err.to_string()))?
                {
                    removed_any = true;
                }
            }
            if removed_any {
                deleted.push(candidate.segment_id.clone());
            }
        }

        self.coordination
            .reclaimed_before
            .store(cutoff, std::sync::atomic::Ordering::Release);
        Ok(GcResponse {
            generation: current.generation,
            gc_floor: cutoff,
            deleted_segment_ids: deleted,
        })
    }

    #[doc = "`pub async fn handle_http(&self, method: &Method, path: &str, body: &[u8]) -> Response`"]
    pub async fn handle_http(&self, method: &Method, path: &str, body: &[u8]) -> Response {
        match (method.as_str(), path) {
            ("GET", "/v2/analytics/manifest") => match self.load_manifest().await {
                Ok(Some(loaded)) => json_ok(&loaded),
                Ok(None) => json_refusal_rivet_response(
                    404,
                    "analytics.manifest_not_found",
                    "no analytics manifest exists for this tenant",
                ),
                Err(err) => lake_error_response(&err),
            },
            ("POST", "/v2/analytics/segments") => self.handle_publish_http(body).await,
            ("POST", "/v2/analytics/range") => {
                let req = match serde_json::from_slice::<RangeReadRequest>(body) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        return json_refusal_rivet_response(
                            400,
                            "analytics.invalid_request",
                            &format!("invalid range read payload: {err}"),
                        );
                    }
                };
                match self
                    .read_verified_range(&req.segment_id, req.start, req.end)
                    .await
                {
                    Ok(resp) => json_ok(&resp),
                    Err(err) => lake_error_response(&err),
                }
            }
            ("POST", "/v2/analytics/gc") => {
                let _request = if body.is_empty() {
                    GcRequest::default()
                } else {
                    match serde_json::from_slice::<GcRequest>(body) {
                        Ok(parsed) => parsed,
                        Err(err) => {
                            return json_refusal_rivet_response(
                                400,
                                "analytics.invalid_request",
                                &format!("invalid gc payload: {err}"),
                            );
                        }
                    }
                };
                match self.gc().await {
                    Ok(resp) => json_ok(&resp),
                    Err(err) => lake_error_response(&err),
                }
            }
            _ => json_refusal_rivet_response(
                404,
                "analytics.route_not_found",
                &format!("unknown analytics endpoint `{path}`"),
            ),
        }
    }

    async fn handle_publish_http(&self, body: &[u8]) -> Response {
        let probe = match serde_json::from_slice::<PublishKindProbe>(body) {
            Ok(parsed) => parsed,
            Err(err) => {
                return json_refusal_rivet_response(
                    400,
                    "analytics.invalid_request",
                    &format!("invalid publish segment payload: {err}"),
                );
            }
        };
        let result = match (probe.index.is_some(), probe.payload.is_some()) {
            (true, false) => match serde_json::from_slice::<PublishStagedSegmentRequest>(body) {
                Ok(staged) => self.publish_staged_segment(&staged).await,
                Err(err) => {
                    return json_refusal_rivet_response(
                        400,
                        "analytics.invalid_request",
                        &format!("invalid staged segment payload: {err}"),
                    );
                }
            },
            (false, true) => match serde_json::from_slice::<PublishSegmentRequest>(body) {
                Ok(inline) => self.publish_segment(&inline).await,
                Err(err) => {
                    return json_refusal_rivet_response(
                        400,
                        "analytics.invalid_request",
                        &format!("invalid publish segment payload: {err}"),
                    );
                }
            },
            (true, true) => {
                return json_refusal_rivet_response(
                    400,
                    "analytics.invalid_request",
                    "publish segment request must specify either payload or index, not both",
                );
            }
            (false, false) => {
                return json_refusal_rivet_response(
                    400,
                    "analytics.invalid_request",
                    "publish segment request must specify either payload or index",
                );
            }
        };
        match result {
            Ok(loaded) => json_ok(&loaded),
            Err(err) => lake_error_response(&err),
        }
    }

    async fn publish_immutable_blob(
        &self,
        full_key: &str,
        payload: &[u8],
        whole_sha256: &str,
    ) -> Result<(), LakeStoreError> {
        match self.store.put_create(full_key, payload.to_vec()).await {
            Ok(_ver) => Ok(()),
            Err(BlobError::AlreadyExists(_)) => {
                let (existing, version) = self
                    .store
                    .get(full_key)
                    .await
                    .map_err(|err| LakeStoreError::Storage(err.to_string()))?;
                let actual_sha = sha256_hex(&existing);
                if existing.len() != payload.len() || actual_sha != whole_sha256 {
                    self.store
                        .put_cas(full_key, Some(&version), payload.to_vec())
                        .await
                        .map_err(|err| LakeStoreError::Storage(err.to_string()))?;
                }
                Ok(())
            }
            Err(
                err @ (BlobError::NotFound(_)
                | BlobError::PreconditionFailed(_)
                | BlobError::InvalidPath { .. }
                | BlobError::Io(_)
                | BlobError::Internal(_)),
            ) => Err(LakeStoreError::Storage(err.to_string())),
        }
    }

    fn read_cached_blocks(
        &self,
        object_path: &str,
        resolved: &ResolvedBlockIndex<'_>,
        first_block: u64,
        last_block: u64,
    ) -> Result<CachedBlocksResult, LakeStoreError> {
        let mut blocks = BTreeMap::new();
        let mut missing = Vec::new();
        for block_idx in first_block..=last_block {
            let expected_sha = resolved.block_digest_hex(block_idx)?;
            let (start, end) = resolved.block_range(block_idx)?;
            let key = BlockKey::range(object_path, start, end, &expected_sha);
            if let Some(bytes) = self.cache.shared_verified(&key) {
                blocks.insert(block_idx, bytes);
            } else {
                missing.push(block_idx);
            }
        }
        Ok((blocks, missing))
    }

    async fn fetch_and_verify_run(
        &self,
        full_key: &str,
        object_path: &str,
        resolved: &ResolvedBlockIndex<'_>,
        run_start: u64,
        run_end: u64,
        blocks: &mut BTreeMap<u64, Arc<[u8]>>,
    ) -> Result<(), LakeStoreError> {
        let (run_byte_start, _) = resolved.block_range(run_start)?;
        let (_, run_byte_end) = resolved.block_range(run_end)?;
        let expected_run_len = checked_sub(run_byte_end, run_byte_start)?;
        let fetched = self
            .store
            .get_range(full_key, run_byte_start, run_byte_end)
            .await
            .map_err(|err| LakeStoreError::Storage(err.to_string()))?;
        let fetched_len = u64::try_from(fetched.len()).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("fetched range length overflows u64".to_owned())
        })?;
        self.record_remote_fetch(fetched_len);
        if fetched_len != expected_run_len {
            return Err(LakeStoreError::DigestMismatch {
                context: format!(
                    "remote range [{run_byte_start}, {run_byte_end}) (expected {expected_run_len} bytes, got {fetched_len} bytes)"
                ),
                expected: resolved.whole_sha256().to_owned(),
                actual: sha256_hex(&fetched),
            });
        }
        let mut verified = Vec::new();
        for block_idx in run_start..=run_end {
            let (block_start, block_end) = resolved.block_range(block_idx)?;
            let rel_start = to_usize(checked_sub(block_start, run_byte_start)?, "slice start")?;
            let rel_end = to_usize(checked_sub(block_end, run_byte_start)?, "slice end")?;
            let slice = fetched.get(rel_start..rel_end).ok_or_else(|| {
                LakeStoreError::InvalidBlockIndex(format!(
                    "remote range missing slice for block {block_idx}"
                ))
            })?;
            resolved.verify_block(block_idx, slice)?;
            let expected_sha = resolved.block_digest_hex(block_idx)?;
            let key = BlockKey::range(object_path, block_start, block_end, &expected_sha);
            verified.push((block_idx, key, Arc::<[u8]>::from(slice)));
        }
        for (block_idx, key, block_bytes) in verified {
            self.cache.insert(key, Arc::clone(&block_bytes));
            blocks.insert(block_idx, block_bytes);
        }
        Ok(())
    }

    fn record_remote_fetch(&self, bytes: u64) {
        let mut io = self
            .remote_io
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        io.0 = io.0.saturating_add(1);
        io.1 = io.1.saturating_add(bytes);
    }
}

#[derive(Debug)]
#[doc = "`pub struct AnalyticsActor`"]
pub struct AnalyticsActor {
    service: AnalyticsActorService,
}

#[async_trait::async_trait]
impl Actor for AnalyticsActor {
    type Input = ();
    type Actions = ();
    type Events = ();
    type ConnParams = ();
    type Action = Raw;

    const CONCURRENT_HTTP_CALLBACKS: bool = true;

    async fn create(ctx: &Ctx<Self>) -> Result<Self> {
        let scope = parse_tenant_actor_key(ctx.key())
            .map_err(|err| anyhow!("invalid analytics actor key: {err}"))?;
        let service =
            AnalyticsActorService::new(blob_store()?, scope, ANALYTICS_DEFAULT_CACHE_BYTES)
                .map_err(|err| anyhow!("init analytics actor service: {err}"))?;
        Ok(Self { service })
    }

    async fn on_fetch_response(
        self: Arc<Self>,
        _ctx: Ctx<Self>,
        mut req: Request,
    ) -> Result<ActorHttpResponse> {
        let target = crate::router::RouteTarget::Analytics(self.service.scope.clone());
        let _actor = match crate::access::admit(&target, &mut req, ANALYTICS_MAX_BODY_BYTES).await {
            Ok(actor) => actor,
            Err(refused) => return Ok((*refused).into()),
        };
        let method = req.method().clone();
        let path = req.uri().path().to_owned();
        let response = self.service.handle_http(&method, &path, req.body()).await;
        Ok(response.into())
    }
}

async fn load_live_scoped_paths(
    store: &dyn DisaggregatedBlobStore,
    scope_prefix: &str,
    manifest_key: &str,
) -> Result<BTreeSet<String>, LakeStoreError> {
    let bytes = match store.get(manifest_key).await {
        Ok((bytes, _)) => bytes,
        Err(BlobError::NotFound(_)) => return Ok(BTreeSet::new()),
        Err(
            err @ (BlobError::AlreadyExists(_)
            | BlobError::PreconditionFailed(_)
            | BlobError::InvalidPath { .. }
            | BlobError::Io(_)
            | BlobError::Internal(_)),
        ) => return Err(LakeStoreError::Storage(err.to_string())),
    };
    let manifest: SegmentManifest = serde_json::from_slice(&bytes)?;
    manifest.validate()?;
    let mut live = BTreeSet::new();
    for seg in &manifest.segments {
        for path in seg.referenced_object_paths() {
            validate_relative_path(path)?;
            live.insert(format!("{scope_prefix}/{path}"));
        }
    }
    Ok(live)
}

fn validate_segment_relative_path(path: &str) -> Result<(), LakeStoreError> {
    validate_relative_path(path)?;
    if path
        .split('/')
        .any(|part| part.eq_ignore_ascii_case(MANIFEST_FILENAME))
    {
        return Err(LakeStoreError::InvalidPath {
            path: path.to_owned(),
            reason: "must not use reserved manifest path",
        });
    }
    Ok(())
}

fn build_next_manifest(
    current: Option<&LoadedAnalyticsManifest>,
    spec: NextSegmentSpec<'_>,
) -> Result<SegmentManifest, LakeStoreError> {
    let (next_gen, parent_sha, existing_segments, existing_tombstones) =
        if let Some(loaded) = current {
            let next_generation = loaded.manifest.generation.checked_add(1).ok_or_else(|| {
                LakeStoreError::InvalidManifest("manifest generation overflow".to_owned())
            })?;
            (
                next_generation,
                Some(loaded.sha256.clone()),
                loaded.manifest.segments.clone(),
                loaded.manifest.tombstoned_segments.clone(),
            )
        } else {
            (1, None, Vec::new(), Vec::new())
        };

    let supersede_set: BTreeSet<&str> = spec
        .supersede_segment_ids
        .iter()
        .map(String::as_str)
        .collect();
    let new_sidecar_path = spec
        .index
        .sidecar()
        .map(|sidecar| sidecar.sidecar_path.as_str());
    let mut kept_segments = existing_segments;
    for seg in &mut kept_segments {
        for existing_path in seg.referenced_object_paths() {
            if existing_path.eq_ignore_ascii_case(spec.object_path)
                || new_sidecar_path
                    .is_some_and(|sidecar| existing_path.eq_ignore_ascii_case(sidecar))
            {
                return Err(LakeStoreError::InvalidManifest(
                    "segment paths are immutable and cannot be reused".to_owned(),
                ));
            }
        }
        if seg.superseded_by.is_none() && supersede_set.contains(seg.segment_id.as_str()) {
            seg.superseded_by = Some(next_gen);
        }
    }

    kept_segments.push(SegmentDescriptor {
        segment_id: spec.segment_id.to_owned(),
        kind: spec.kind,
        object_path: spec.object_path.to_owned(),
        index: spec.index,
        row_count: spec.row_count,
        created_at_commit_seq: spec.snapshot.frontier_commit_seq,
        layout: spec.layout.cloned(),
        superseded_by: None,
    });

    let mut tombstones: BTreeSet<String> = existing_tombstones.into_iter().collect();
    for seg_id in spec.tombstone_segment_ids {
        tombstones.insert(seg_id.clone());
    }

    let manifest = SegmentManifest {
        format: LAKE_MANIFEST_FORMAT.to_owned(),
        generation: next_gen,
        parent_manifest_sha256: parent_sha,
        snapshot: spec.snapshot.clone(),
        segments: kept_segments,
        tombstoned_segments: tombstones.into_iter().collect(),
    };
    Ok(manifest)
}

fn assemble_range(
    resolved: &ResolvedBlockIndex<'_>,
    blocks: &BTreeMap<u64, Arc<[u8]>>,
    first_block: u64,
    last_block: u64,
    start: u64,
    end: u64,
) -> Result<Vec<u8>, LakeStoreError> {
    let total_len = to_usize(checked_sub(end, start)?, "output range length")?;
    let mut out = Vec::with_capacity(total_len);
    for block_idx in first_block..=last_block {
        let (block_start, block_end) = resolved.block_range(block_idx)?;
        let block_bytes = blocks.get(&block_idx).ok_or_else(|| {
            LakeStoreError::InvalidBlockIndex(format!("missing assembled block {block_idx}"))
        })?;
        let slice_start = to_usize(checked_sub(start.max(block_start), block_start)?, "start")?;
        let slice_end = to_usize(checked_sub(end.min(block_end), block_start)?, "end")?;
        let part = block_bytes.get(slice_start..slice_end).ok_or_else(|| {
            LakeStoreError::InvalidBlockIndex(format!(
                "block {block_idx} shorter than expected range"
            ))
        })?;
        out.extend_from_slice(part);
    }
    Ok(out)
}

fn coalesce_contiguous_blocks(missing: &[u64]) -> Vec<(u64, u64)> {
    let mut runs = Vec::new();
    let mut current: Option<(u64, u64)> = None;
    for &block_idx in missing {
        match current {
            Some((start, end)) if end.checked_add(1) == Some(block_idx) => {
                current = Some((start, block_idx));
            }
            Some(run) => {
                runs.push(run);
                current = Some((block_idx, block_idx));
            }
            None => {
                current = Some((block_idx, block_idx));
            }
        }
    }
    if let Some(run) = current {
        runs.push(run);
    }
    runs
}

fn checked_sub(lhs: u64, rhs: u64) -> Result<u64, LakeStoreError> {
    lhs.checked_sub(rhs)
        .ok_or_else(|| LakeStoreError::InvalidBlockIndex("range offset underflow".to_owned()))
}

fn to_usize(value: u64, label: &str) -> Result<usize, LakeStoreError> {
    usize::try_from(value)
        .map_err(|_err| LakeStoreError::InvalidBlockIndex(format!("{label} overflows usize")))
}

fn json_ok<T: Serialize>(value: &T) -> Response {
    match serde_json::to_string(value) {
        Ok(encoded) => json_rivet_response(200, encoded),
        Err(err) => json_refusal_rivet_response(
            500,
            "analytics.encode_error",
            &format!("failed to encode analytics response: {err}"),
        ),
    }
}

fn lake_error_response(err: &LakeStoreError) -> Response {
    let (status, code) = match err {
        LakeStoreError::ManifestConflict(_) => (409, "analytics.manifest_conflict"),
        LakeStoreError::UnsupportedFormat { .. }
        | LakeStoreError::InvalidManifest(_)
        | LakeStoreError::InvalidBlockIndex(_)
        | LakeStoreError::InvalidRange { .. }
        | LakeStoreError::InvalidPath { .. }
        | LakeStoreError::Json(_) => (400, "analytics.invalid_request"),
        LakeStoreError::DigestMismatch { .. }
        | LakeStoreError::Canonical(_)
        | LakeStoreError::Storage(_) => (500, "analytics.storage_error"),
    };
    json_refusal_rivet_response(status, code, &err.to_string())
}
