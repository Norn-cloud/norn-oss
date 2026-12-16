#![doc = " Compare-and-swap manifest publication, immutable segment publishing, and pin-safe GC."]

use std::collections::BTreeSet;
use std::sync::Arc;

use object_store::path::Path as ObjectPath;
use object_store::{ObjectStore, ObjectStoreExt as _, PutMode, PutOptions, UpdateVersion};

pub use super::manifest::MANIFEST_FILENAME;
use super::manifest::{
    BlockDigestIndex, LakeStoreError, ReaderPinGuard, ReaderPinRegistry, SegmentDescriptor,
    SegmentManifest, sha256_hex, validate_relative_path,
};

#[doc = " Manifest loaded from object storage alongside its CAS version token and canonical digest."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedManifest {
    #[doc = " Validated manifest payload."]
    pub manifest: SegmentManifest,
    #[doc = " Object storage conditional-update token (`e_tag` and `version`)."]
    pub version: UpdateVersion,
    #[doc = " Lowercase hex SHA-256 of the canonical manifest bytes."]
    pub sha256: String,
}

#[doc = " Tenant-scoped compare-and-swap manifest and immutable segment store backed by [`ObjectStore`]."]
#[derive(Debug, Clone)]
pub struct CasManifestStore {
    store: Arc<dyn ObjectStore>,
    scope_prefix: String,
}

impl CasManifestStore {
    #[doc = " Create a [`CasManifestStore`] scoped to a validated relative `scope_prefix`"]
    #[doc = " (for example `lake/org_demo/dev`)."]
    pub fn new(
        store: Arc<dyn ObjectStore>,
        scope_prefix: impl Into<String>,
    ) -> Result<Self, LakeStoreError> {
        let scope_prefix = scope_prefix.into();
        validate_relative_path(&scope_prefix)?;
        Ok(Self {
            store,
            scope_prefix,
        })
    }

    #[doc = " Return the validated tenant/environment scope prefix."]
    #[must_use]
    pub fn scope_prefix(&self) -> &str {
        &self.scope_prefix
    }

    #[doc = " Return a cloned handle to the underlying [`ObjectStore`]."]
    #[must_use]
    pub fn object_store(&self) -> Arc<dyn ObjectStore> {
        Arc::clone(&self.store)
    }

    #[doc = " Resolve a validated relative path under `scope_prefix` into an object storage [`ObjectPath`]."]
    pub fn scoped_path(&self, relative_path: &str) -> Result<ObjectPath, LakeStoreError> {
        validate_relative_path(relative_path)?;
        let full = format!("{}/{relative_path}", self.scope_prefix);
        ObjectPath::parse(&full).map_err(|_err| LakeStoreError::InvalidPath {
            path: full,
            reason: "object_store rejected normalized path",
        })
    }

    fn manifest_path(&self) -> Result<ObjectPath, LakeStoreError> {
        self.scoped_path(MANIFEST_FILENAME)
    }

    #[doc = " Publish immutable segment `bytes` at `relative_path` using [`PutMode::Create`]"]
    #[doc = " and return its [`BlockDigestIndex`]."]
    #[doc = ""]
    #[doc = " If the object already exists (for example after a crash before manifest publication),"]
    #[doc = " existing bytes are read back and verified against `whole_sha256` so retries are"]
    #[doc = " idempotent while conflicting payloads fail closed with [`LakeStoreError::DigestMismatch`]."]
    pub async fn publish_immutable_segment(
        &self,
        relative_path: &str,
        bytes: &[u8],
        block_size: u32,
    ) -> Result<BlockDigestIndex, LakeStoreError> {
        validate_relative_path(relative_path)?;
        if relative_path == MANIFEST_FILENAME {
            return Err(LakeStoreError::InvalidPath {
                path: relative_path.to_owned(),
                reason: "must not use reserved manifest path",
            });
        }
        let path = self.scoped_path(relative_path)?;
        let index = BlockDigestIndex::from_bytes(bytes, block_size)?;
        let options = PutOptions::from(PutMode::Create);
        match self
            .store
            .put_opts(&path, bytes.to_vec().into(), options)
            .await
        {
            Ok(_put_result) => Ok(index),
            Err(object_store::Error::AlreadyExists { .. }) => {
                self.verify_existing_segment(&path, relative_path, bytes.len(), &index)
                    .await?;
                Ok(index)
            }
            Err(err) => Err(LakeStoreError::Storage(err.to_string())),
        }
    }

    async fn verify_existing_segment(
        &self,
        path: &ObjectPath,
        relative_path: &str,
        expected_len: usize,
        index: &BlockDigestIndex,
    ) -> Result<(), LakeStoreError> {
        let existing = self
            .store
            .get(path)
            .await
            .map_err(|err| LakeStoreError::Storage(err.to_string()))?
            .bytes()
            .await
            .map_err(|err| LakeStoreError::Storage(err.to_string()))?;
        let actual_sha = sha256_hex(existing.as_ref());
        if existing.len() != expected_len || actual_sha != index.whole_sha256 {
            return Err(LakeStoreError::DigestMismatch {
                context: format!("existing immutable segment `{relative_path}`"),
                expected: index.whole_sha256.clone(),
                actual: actual_sha,
            });
        }
        Ok(())
    }

    #[doc = " Load and validate `{scope_prefix}/manifest.json`, returning `None` when absent."]
    pub async fn load_manifest(&self) -> Result<Option<LoadedManifest>, LakeStoreError> {
        let path = self.manifest_path()?;
        let result = match self.store.get(&path).await {
            Ok(res) => res,
            Err(object_store::Error::NotFound { .. }) => return Ok(None),
            Err(err) => return Err(LakeStoreError::Storage(err.to_string())),
        };
        let version = UpdateVersion {
            e_tag: result.meta.e_tag.clone(),
            version: result.meta.version.clone(),
        };
        let bytes = result
            .bytes()
            .await
            .map_err(|err| LakeStoreError::Storage(err.to_string()))?;
        let manifest: SegmentManifest = serde_json::from_slice(&bytes)?;
        manifest.validate()?;
        let canonical = manifest.canonical_bytes()?;
        let expected_sha = sha256_hex(&canonical);
        let actual_sha = sha256_hex(bytes.as_ref());
        if bytes.as_ref() != canonical.as_slice() {
            return Err(LakeStoreError::DigestMismatch {
                context: "manifest canonical encoding".to_owned(),
                expected: expected_sha,
                actual: actual_sha,
            });
        }
        Ok(Some(LoadedManifest {
            manifest,
            version,
            sha256: expected_sha,
        }))
    }

    #[doc = " Atomically advance `{scope_prefix}/manifest.json` using compare-and-swap."]
    #[doc = ""]
    #[doc = " Uses [`PutMode::Create`] when `expected` is `None` and [`PutMode::Update`]"]
    #[doc = " with `expected.version` otherwise. Concurrent writers lose with"]
    #[doc = " [`LakeStoreError::ManifestConflict`]."]
    pub async fn advance_manifest(
        &self,
        expected: Option<&LoadedManifest>,
        next: SegmentManifest,
    ) -> Result<LoadedManifest, LakeStoreError> {
        next.validate()?;
        let mode = validate_transition(expected, &next)?;
        let canonical = next.canonical_bytes()?;
        let next_sha = sha256_hex(&canonical);
        let path = self.manifest_path()?;
        let options = PutOptions::from(mode);
        match self.store.put_opts(&path, canonical.into(), options).await {
            Ok(put) => Ok(LoadedManifest {
                manifest: next,
                version: UpdateVersion::from(put),
                sha256: next_sha,
            }),
            Err(
                object_store::Error::AlreadyExists { path, source }
                | object_store::Error::Precondition { path, source },
            ) => Err(LakeStoreError::ManifestConflict(format!(
                "{path}: {source}"
            ))),
            Err(err) => Err(LakeStoreError::Storage(err.to_string())),
        }
    }

    #[doc = " Atomically load the current manifest and acquire a GC-safe [`ReaderPinGuard`]."]
    #[doc = ""]
    #[doc = " Retries if GC concurrently advanced past the loaded generation before pinning."]
    pub async fn load_and_pin_manifest(
        &self,
        pins: &ReaderPinRegistry,
    ) -> Result<Option<(LoadedManifest, ReaderPinGuard)>, LakeStoreError> {
        for _ in 0..4_u8 {
            let Some(loaded) = self.load_manifest().await? else {
                return Ok(None);
            };
            match pins.try_pin(loaded.manifest.generation) {
                Ok(guard) => return Ok(Some((loaded, guard))),
                Err(LakeStoreError::ManifestConflict(_)) => {}
                Err(err) => return Err(err),
            }
        }
        Err(LakeStoreError::ManifestConflict(
            "failed to pin manifest before concurrent GC advanced".to_owned(),
        ))
    }

    #[doc = " Delete superseded, unreferenced segment objects that are safe to reclaim,"]
    #[doc = " atomically advancing `pins`'s GC floor before deletion so concurrent readers"]
    #[doc = " cannot pin a generation whose segments are being reclaimed."]
    pub async fn gc_unreferenced_segments_with_pins(
        &self,
        current: &SegmentManifest,
        pins: &ReaderPinRegistry,
        candidates: &[SegmentDescriptor],
    ) -> Result<Vec<String>, LakeStoreError> {
        current.validate()?;
        let cutoff = pins.advance_gc_floor(current.generation);
        self.gc_unreferenced_segments(current, Some(cutoff), candidates)
            .await
    }

    #[doc = " Delete superseded, unreferenced segment objects that are safe to reclaim."]
    #[doc = ""]
    #[doc = " Only deletes candidates whose `superseded_by` generation is strictly less than"]
    #[doc = " `min_pinned_generation.unwrap_or(current.generation)` (clamped to `current.generation`)"]
    #[doc = " and that are not referenced by `current.segments`."]
    pub async fn gc_unreferenced_segments(
        &self,
        current: &SegmentManifest,
        min_pinned_generation: Option<u64>,
        candidates: &[SegmentDescriptor],
    ) -> Result<Vec<String>, LakeStoreError> {
        current.validate()?;
        let cutoff = min_pinned_generation
            .map_or(current.generation, |pinned| pinned.min(current.generation));
        let referenced_ids: BTreeSet<&str> = current
            .segments
            .iter()
            .map(|seg| seg.segment_id.as_str())
            .collect();
        let referenced_paths: BTreeSet<&str> = current
            .segments
            .iter()
            .map(|seg| seg.object_path.as_str())
            .collect();

        let mut deleted = Vec::new();
        let mut seen_paths = BTreeSet::new();
        for candidate in candidates {
            candidate.validate(Some(current.generation))?;
            let Some(superseded_at) = candidate.superseded_by else {
                continue;
            };
            if superseded_at >= cutoff
                || referenced_ids.contains(candidate.segment_id.as_str())
                || referenced_paths.contains(candidate.object_path.as_str())
                || !seen_paths.insert(candidate.object_path.as_str())
            {
                continue;
            }
            let path = self.scoped_path(&candidate.object_path)?;
            match self.store.delete(&path).await {
                Ok(()) | Err(object_store::Error::NotFound { .. }) => {
                    deleted.push(candidate.segment_id.clone());
                }
                Err(err) => return Err(LakeStoreError::Storage(err.to_string())),
            }
        }
        Ok(deleted)
    }
}

fn validate_transition(
    expected: Option<&LoadedManifest>,
    next: &SegmentManifest,
) -> Result<PutMode, LakeStoreError> {
    let Some(prev) = expected else {
        if next.generation != 1 || next.parent_manifest_sha256.is_some() {
            return Err(LakeStoreError::InvalidManifest(
                "initial manifest must have generation 1 and no parent_manifest_sha256".to_owned(),
            ));
        }
        return Ok(PutMode::Create);
    };
    let expected_gen = prev.manifest.generation.checked_add(1).ok_or_else(|| {
        LakeStoreError::InvalidManifest("manifest generation overflow".to_owned())
    })?;
    if next.generation != expected_gen {
        return Err(LakeStoreError::InvalidManifest(format!(
            "expected manifest generation {expected_gen}, found {}",
            next.generation
        )));
    }
    if next.parent_manifest_sha256.as_deref() != Some(prev.sha256.as_str()) {
        return Err(LakeStoreError::InvalidManifest(
            "parent_manifest_sha256 does not match expected manifest digest".to_owned(),
        ));
    }
    if next.snapshot.org_id != prev.manifest.snapshot.org_id
        || next.snapshot.environment_id != prev.manifest.snapshot.environment_id
    {
        return Err(LakeStoreError::InvalidManifest(
            "manifest advance cannot change snapshot org_id or environment_id".to_owned(),
        ));
    }
    Ok(PutMode::Update(prev.version.clone()))
}
