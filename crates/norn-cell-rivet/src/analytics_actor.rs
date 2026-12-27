use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Result, anyhow};
use http::Method;
use norn_api::scope::CellScope;
use norn_cell::lake_store::manifest::{
    BlockDigestIndex, LAKE_MANIFEST_FORMAT, LakeStoreError, MANIFEST_FILENAME, ReaderPinGuard,
    SegmentDescriptor, SegmentKind, SegmentManifest, SnapshotPin, sha256_hex,
    validate_relative_path,
};
use rivetkit::action::Raw;
use rivetkit::{Actor, ActorHttpResponse, Ctx, Request, Response};
use serde::{Deserialize, Serialize};

use crate::blob_store::{
    BlobError, BlockKey, ByteCacheStats, DisaggregatedBlobStore, DisposableByteCache,
    ObjectVersion, blob_store, json_refusal_rivet_response, json_rivet_response,
    parse_tenant_actor_key, validate_safe_segment,
};

#[doc = "`pub const ANALYTICS_ACTOR: &str`"]
pub const ANALYTICS_ACTOR: &str = "analytics";
#[doc = "`pub const ANALYTICS_DEFAULT_CACHE_BYTES: u64`"]
pub const ANALYTICS_DEFAULT_CACHE_BYTES: u64 = 67_108_864;
#[doc = "`pub const ANALYTICS_MAX_BODY_BYTES: usize`"]
pub const ANALYTICS_MAX_BODY_BYTES: usize = 33_554_432;

type CachedBlocksResult = (BTreeMap<u64, Arc<[u8]>>, Vec<u64>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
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
    #[serde(default)]
    #[doc = "`pub supersede_segment_ids: Vec<String>`"]
    pub supersede_segment_ids: Vec<String>,
    #[serde(default)]
    #[doc = "`pub tombstone_segment_ids: Vec<String>`"]
    pub tombstone_segment_ids: Vec<String>,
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

#[derive(Debug)]
#[doc = "`pub struct AnalyticsActorService`"]
pub struct AnalyticsActorService {
    store: Arc<dyn DisaggregatedBlobStore>,
    scope: CellScope,
    scope_prefix: String,
    cache: DisposableByteCache,
    coordination: Arc<crate::blob_store::StorageScope>,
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
            .map(|d| self.scoped_key(&d.object_path))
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
        validate_relative_path(&req.object_path)?;
        if req
            .object_path
            .split('/')
            .any(|part| part.eq_ignore_ascii_case(MANIFEST_FILENAME))
        {
            return Err(LakeStoreError::InvalidPath {
                path: req.object_path.clone(),
                reason: "must not use reserved manifest path",
            });
        }
        if req.snapshot.org_id != self.scope.org_id
            || req.snapshot.environment_id != self.scope.environment_id
        {
            return Err(LakeStoreError::InvalidManifest(
                "segment snapshot org_id or environment_id disagrees with actor scope".to_owned(),
            ));
        }

        let index = BlockDigestIndex::from_bytes(&req.payload, req.block_size)?;
        let seg_key = self.scoped_key(&req.object_path)?;
        let _publisher = self.coordination.gate.write().await;
        let current = self.load_manifest().await?;
        let next_manifest = build_next_manifest(current.as_ref(), req, index)?;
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
        self.publish_immutable_blob(&seg_key, &req.payload, &added.index)
            .await?;
        let next_sha = sha256_hex(&canonical);
        let expected_ver = current.as_ref().map(|loaded| ObjectVersion {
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
                        LakeStoreError::ManifestConflict(detail)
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

    async fn read_pinned_range(
        &self,
        desc: &SegmentDescriptor,
        start: u64,
        end: u64,
    ) -> Result<Vec<u8>, LakeStoreError> {
        desc.index.validate()?;
        let full_key = self.scoped_key(&desc.object_path)?;
        if start > end || end > desc.index.total_bytes {
            return Err(LakeStoreError::InvalidRange {
                start,
                end,
                total_bytes: desc.index.total_bytes,
            });
        }
        if start == end {
            return Ok(Vec::new());
        }
        let (first_block, last_block) = desc.index.covering_blocks(start, end)?;
        let (mut blocks, missing) = self.read_cached_blocks(desc, first_block, last_block)?;
        for (run_start, run_end) in coalesce_contiguous_blocks(&missing) {
            self.fetch_and_verify_run(&full_key, desc, run_start, run_end, &mut blocks)
                .await?;
        }
        assemble_range(&desc.index, &blocks, first_block, last_block, start, end)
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
        let active_paths: BTreeSet<_> = current
            .segments
            .iter()
            .filter(|seg| seg.superseded_by.is_none())
            .map(|seg| seg.object_path.to_ascii_lowercase())
            .collect();
        let mut deleted = Vec::new();
        let mut seen_paths = BTreeSet::new();
        for candidate in &current.segments {
            candidate.validate(Some(current.generation))?;
            let Some(superseded_at) = candidate.superseded_by else {
                continue;
            };
            let identity = candidate.object_path.to_ascii_lowercase();
            if superseded_at < reclaimed
                || superseded_at >= cutoff
                || active_paths.contains(&identity)
                || !seen_paths.insert(identity)
            {
                continue;
            }
            let key = self.scoped_key(&candidate.object_path)?;
            if self
                .store
                .delete(&key)
                .await
                .map_err(|err| LakeStoreError::Storage(err.to_string()))?
            {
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
            ("POST", "/v2/analytics/segments") => {
                let req = match serde_json::from_slice::<PublishSegmentRequest>(body) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        return json_refusal_rivet_response(
                            400,
                            "analytics.invalid_request",
                            &format!("invalid publish segment payload: {err}"),
                        );
                    }
                };
                match self.publish_segment(&req).await {
                    Ok(loaded) => json_ok(&loaded),
                    Err(err) => lake_error_response(&err),
                }
            }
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

    async fn publish_immutable_blob(
        &self,
        full_key: &str,
        payload: &[u8],
        index: &BlockDigestIndex,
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
                if existing.len() != payload.len() || actual_sha != index.whole_sha256 {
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
        desc: &SegmentDescriptor,
        first_block: u64,
        last_block: u64,
    ) -> Result<CachedBlocksResult, LakeStoreError> {
        let mut blocks = BTreeMap::new();
        let mut missing = Vec::new();
        for block_idx in first_block..=last_block {
            let idx = to_usize(block_idx, "block index")?;
            let expected_sha = desc.index.block_sha256s.get(idx).ok_or_else(|| {
                LakeStoreError::InvalidBlockIndex(format!("missing digest for block {block_idx}"))
            })?;
            let (start, end) = block_range_or_err(&desc.index, block_idx)?;
            let key = BlockKey::range(&desc.object_path, start, end, expected_sha);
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
        desc: &SegmentDescriptor,
        run_start: u64,
        run_end: u64,
        blocks: &mut BTreeMap<u64, Arc<[u8]>>,
    ) -> Result<(), LakeStoreError> {
        let (run_byte_start, _) = block_range_or_err(&desc.index, run_start)?;
        let (_, run_byte_end) = block_range_or_err(&desc.index, run_end)?;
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
                expected: desc.index.whole_sha256.clone(),
                actual: sha256_hex(&fetched),
            });
        }
        let mut verified = Vec::new();
        for block_idx in run_start..=run_end {
            let (block_start, block_end) = block_range_or_err(&desc.index, block_idx)?;
            let rel_start = to_usize(checked_sub(block_start, run_byte_start)?, "slice start")?;
            let rel_end = to_usize(checked_sub(block_end, run_byte_start)?, "slice end")?;
            let slice = fetched.get(rel_start..rel_end).ok_or_else(|| {
                LakeStoreError::InvalidBlockIndex(format!(
                    "remote range missing slice for block {block_idx}"
                ))
            })?;
            desc.index.verify_block(block_idx, slice)?;
            let idx = to_usize(block_idx, "block index")?;
            let expected_sha = desc.index.block_sha256s.get(idx).ok_or_else(|| {
                LakeStoreError::InvalidBlockIndex(format!("missing digest for block {block_idx}"))
            })?;
            let key = BlockKey::range(&desc.object_path, block_start, block_end, expected_sha);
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

fn build_next_manifest(
    current: Option<&LoadedAnalyticsManifest>,
    req: &PublishSegmentRequest,
    index: BlockDigestIndex,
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

    let supersede_set: BTreeSet<&str> = req
        .supersede_segment_ids
        .iter()
        .map(String::as_str)
        .collect();
    let mut kept_segments = existing_segments;
    for seg in &mut kept_segments {
        if seg.object_path.eq_ignore_ascii_case(&req.object_path) {
            return Err(LakeStoreError::InvalidManifest(
                "segment paths are immutable and cannot be reused".to_owned(),
            ));
        }
        if seg.superseded_by.is_none() && supersede_set.contains(seg.segment_id.as_str()) {
            seg.superseded_by = Some(next_gen);
        }
    }

    kept_segments.push(SegmentDescriptor {
        segment_id: req.segment_id.clone(),
        kind: req.kind,
        object_path: req.object_path.clone(),
        index,
        row_count: req.row_count,
        created_at_commit_seq: req.snapshot.frontier_commit_seq,
        superseded_by: None,
    });

    let mut tombstones: BTreeSet<String> = existing_tombstones.into_iter().collect();
    for seg_id in &req.tombstone_segment_ids {
        tombstones.insert(seg_id.clone());
    }

    let manifest = SegmentManifest {
        format: LAKE_MANIFEST_FORMAT.to_owned(),
        generation: next_gen,
        parent_manifest_sha256: parent_sha,
        snapshot: req.snapshot.clone(),
        segments: kept_segments,
        tombstoned_segments: tombstones.into_iter().collect(),
    };
    Ok(manifest)
}

fn assemble_range(
    index: &BlockDigestIndex,
    blocks: &BTreeMap<u64, Arc<[u8]>>,
    first_block: u64,
    last_block: u64,
    start: u64,
    end: u64,
) -> Result<Vec<u8>, LakeStoreError> {
    let total_len = to_usize(checked_sub(end, start)?, "output range length")?;
    let mut out = Vec::with_capacity(total_len);
    for block_idx in first_block..=last_block {
        let (block_start, block_end) = block_range_or_err(index, block_idx)?;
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

fn block_range_or_err(
    index: &BlockDigestIndex,
    block_idx: u64,
) -> Result<(u64, u64), LakeStoreError> {
    index.block_range(block_idx).ok_or_else(|| {
        LakeStoreError::InvalidBlockIndex(format!("block index {block_idx} out of bounds"))
    })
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
