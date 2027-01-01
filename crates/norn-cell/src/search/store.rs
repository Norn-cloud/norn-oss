use std::collections::BTreeMap;
use std::sync::Arc;
#[cfg(feature = "native")]
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

#[cfg(feature = "native")]
use object_store::{
    ObjectStore, ObjectStoreExt as _, PutMode, PutOptions, UpdateVersion, path::Path as ObjectPath,
};
#[cfg(feature = "native")]
use serde::{Deserialize, Serialize};

#[cfg(feature = "native")]
use super::governed::SearchSnapshot;
use super::manifest::SearchManifest;
use super::revision_core::{LiveDocRef, selects_live_revision};
use super::segment_reader::OpenSegment;
#[cfg(feature = "native")]
use super::{
    manifest::{SegmentManifestEntry, is_reserved_manifest_path, validate_relative_path},
    sealed::SealedSegment,
    segment::{is_valid_segment_id, sha256_hex},
    segment_reader::{Ready, SegmentHost},
    types::{AnalyzerPin, SearchError, SearchQuery, SearchResponse, VisibilitySet},
};

#[cfg(feature = "native")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchIoStats {
    pub remote_gets: u64,
    pub remote_bytes: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub blocks_fetched: u64,
    pub blocks_skipped_wand: u64,
    pub corrupt_rejections: u64,
}

#[cfg(feature = "native")]
struct CacheEntry {
    value: Ready,
    bytes: u64,
    last_access: u64,
}

#[cfg(feature = "native")]
#[derive(Default)]
struct CacheState {
    entries: BTreeMap<String, CacheEntry>,
    used: BTreeMap<u64, String>,
    current_bytes: u64,
    tick: u64,
}

#[cfg(feature = "native")]
impl CacheState {
    fn remove(&mut self, key: &str) {
        if let Some(entry) = self.entries.remove(key) {
            self.used.remove(&entry.last_access);
            self.current_bytes = self.current_bytes.saturating_sub(entry.bytes);
        }
    }

    fn touch(&mut self, key: &str) -> Option<Ready> {
        let entry = self.entries.get_mut(key)?;
        let owned = self.used.remove(&entry.last_access)?;
        self.tick = self.tick.saturating_add(1);
        entry.last_access = self.tick;
        self.used.insert(self.tick, owned);
        Some(Arc::clone(&entry.value))
    }

    fn admit(&mut self, key: String, bytes: u64, value: Ready, max_bytes: u64) -> Vec<String> {
        self.remove(&key);
        let mut evicted = Vec::new();
        while self.current_bytes.saturating_add(bytes) > max_bytes {
            let Some((_, victim)) = self.used.pop_first() else {
                break;
            };
            self.remove(&victim);
            evicted.push(victim);
        }
        self.tick = self.tick.saturating_add(1);
        let last_access = self.tick;
        self.used.insert(last_access, key.clone());
        self.current_bytes = self.current_bytes.saturating_add(bytes);
        let entry = CacheEntry {
            value,
            bytes,
            last_access,
        };
        self.entries.insert(key, entry);
        evicted
    }
}

#[cfg(feature = "native")]
pub struct DisposableSearchCache {
    max_bytes: u64,
    cache_dir: Option<PathBuf>,
    inner: Mutex<CacheState>,
    files: Mutex<CacheState>,
}

#[cfg(feature = "native")]
impl std::fmt::Debug for DisposableSearchCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DisposableSearchCache")
            .field("max_bytes", &self.max_bytes)
            .field("cache_dir", &self.cache_dir)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "native")]
impl DisposableSearchCache {
    #[must_use]
    pub fn new(max_bytes: u64, cache_dir: Option<PathBuf>) -> Self {
        let cache = Self {
            max_bytes,
            cache_dir,
            inner: Mutex::new(CacheState::default()),
            files: Mutex::new(CacheState::default()),
        };
        cache.count_earlier_files();
        cache
    }

    fn count_earlier_files(&self) {
        let Some(Ok(entries)) = self.cache_dir.as_ref().map(std::fs::read_dir) else {
            return;
        };
        let mut found: Vec<_> = entries
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let path = entry.path();
                let about = entry.metadata().ok()?;
                let ours = about.is_file() && path.extension().is_some_and(|ext| ext == "blk");
                ours.then(|| (about.modified().ok(), path, about.len()))
            })
            .collect();
        found.sort();
        let mut total = found
            .iter()
            .fold(0_u64, |sum, (_, _, len)| sum.saturating_add(*len));
        for (_, path, len) in found {
            match path.to_str() {
                Some(name) if total <= self.max_bytes => {
                    self.files()
                        .admit(name.to_owned(), len, Arc::new(()), self.max_bytes);
                }
                _ => {
                    total = total.saturating_sub(len);
                    self.put(&path, None);
                }
            }
        }
    }

    fn state(&self) -> MutexGuard<'_, CacheState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn held(&self, key: &str) -> Option<Ready> {
        self.state().touch(key)
    }

    fn hold(&self, key: String, bytes: usize, value: Ready) {
        let bytes = u64::try_from(bytes.saturating_add(key.len())).unwrap_or(u64::MAX);
        if bytes > self.max_bytes {
            return;
        }
        self.state().admit(key, bytes, value, self.max_bytes);
    }

    fn file(&self, object_path: &str, digest: &str, range: &Range<u64>) -> Option<PathBuf> {
        let key = format!("{object_path}@{digest}@{}..{}", range.start, range.end);
        let name = format!("{}.blk", sha256_hex(key.as_bytes()));
        Some(self.cache_dir.as_ref()?.join(name))
    }

    fn files(&self) -> MutexGuard<'_, CacheState> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn counted(&self, file: &Path, len: u64) -> bool {
        let mut files = self.files();
        file.to_str().is_some_and(|name| {
            files
                .entries
                .get(name)
                .is_some_and(|kept| kept.bytes == len)
                && files.touch(name).is_some()
        })
    }

    fn get(&self, file: &Path, wanted: u64) -> Option<Vec<u8>> {
        let bytes = std::fs::read(file).ok()?;
        if u64::try_from(bytes.len()) != Ok(wanted) {
            return None;
        }
        if !self.counted(file, wanted) {
            self.put(file, Some(&bytes));
        }
        Some(bytes)
    }

    fn put(&self, file: &Path, bytes: Option<&[u8]>) {
        let written = bytes.and_then(|bytes| {
            let len = u64::try_from(bytes.len()).ok()?;
            let name = file.to_str().filter(|_| len <= self.max_bytes)?;
            std::fs::create_dir_all(file.parent()?).ok()?;
            std::fs::write(file, bytes).ok()?;
            Some((name.to_owned(), len))
        });
        let mut files = self.files();
        let stale = if let Some((name, len)) = written {
            let evicted = files.admit(name, len, Arc::new(()), self.max_bytes);
            evicted.into_iter().map(PathBuf::from).collect()
        } else {
            file.to_str()
                .into_iter()
                .for_each(|name| files.remove(name));
            vec![file.to_owned()]
        };
        for file in stale {
            drop(std::fs::remove_file(file));
        }
    }

    pub fn wipe(&self) -> Result<(), SearchError> {
        *self.state() = CacheState::default();
        *self.files() = CacheState::default();
        if let Some(dir) = self.cache_dir.as_ref()
            && dir.exists()
        {
            let read_dir =
                std::fs::read_dir(dir).map_err(|err| SearchError::Storage(err.to_string()))?;
            for entry_res in read_dir {
                let entry = entry_res.map_err(|err| SearchError::Storage(err.to_string()))?;
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) == Some("blk") {
                    std::fs::remove_file(path)
                        .map_err(|err| SearchError::Storage(err.to_string()))?;
                }
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn bytes_used(&self) -> u64 {
        self.state().current_bytes
    }

    #[must_use]
    pub fn disk_bytes_used(&self) -> u64 {
        self.files().current_bytes
    }

    #[must_use]
    pub fn entry_count(&self) -> usize {
        self.state().entries.len()
    }
}

#[cfg(feature = "native")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedManifest {
    manifest: SearchManifest,
    sha256: String,
    e_tag: Option<String>,
    version: Option<String>,
}

#[cfg(feature = "native")]
impl LoadedManifest {
    #[must_use]
    pub const fn manifest(&self) -> &SearchManifest {
        &self.manifest
    }

    #[must_use]
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
}

#[cfg(feature = "native")]
#[derive(Debug)]
pub struct DisaggregatedSearchStore {
    object_store: Arc<dyn ObjectStore>,
    prefix: String,
    cache: DisposableSearchCache,
    stats: Mutex<SearchIoStats>,
}

#[cfg(feature = "native")]
impl DisaggregatedSearchStore {
    #[must_use]
    pub fn new(
        object_store: Arc<dyn ObjectStore>,
        prefix: impl Into<String>,
        cache: DisposableSearchCache,
    ) -> Self {
        let normalized = prefix.into().trim_matches('/').to_owned();
        Self {
            object_store,
            prefix: normalized,
            cache,
            stats: Mutex::new(SearchIoStats::default()),
        }
    }

    #[must_use]
    pub fn stats(&self) -> SearchIoStats {
        *self.stats.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn reset_stats(&self) {
        let mut guard = self.stats.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = SearchIoStats::default();
    }

    #[must_use]
    pub const fn cache(&self) -> &DisposableSearchCache {
        &self.cache
    }

    pub fn manifest_path(&self) -> Result<ObjectPath, SearchError> {
        let raw = if self.prefix.is_empty() {
            "manifest.json".to_owned()
        } else {
            validate_relative_path(&self.prefix)?;
            format!("{}/manifest.json", self.prefix)
        };
        ObjectPath::parse(&raw).map_err(|err| {
            SearchError::InvalidManifest(format!("invalid manifest path `{raw}`: {err}"))
        })
    }

    #[must_use]
    pub fn segment_object_path(&self, segment_id: &str) -> String {
        if self.prefix.is_empty() {
            format!("segments/{segment_id}.nsg3")
        } else {
            format!("{}/segments/{segment_id}.nsg3", self.prefix)
        }
    }

    fn resolve_segment_path(&self, object_path: &str) -> Result<ObjectPath, SearchError> {
        validate_relative_path(object_path)?;
        if is_reserved_manifest_path(object_path) {
            return Err(SearchError::InvalidManifest(format!(
                "segment object_path `{object_path}` collides with reserved manifest path"
            )));
        }
        if !self.prefix.is_empty() {
            validate_relative_path(&self.prefix)?;
            let expected_prefix = format!("{}/", self.prefix);
            if !object_path.starts_with(&expected_prefix) {
                return Err(SearchError::InvalidManifest(format!(
                    "segment object_path `{object_path}` escapes store prefix `{}`",
                    self.prefix
                )));
            }
        }
        ObjectPath::parse(object_path).map_err(|err| {
            SearchError::InvalidManifest(format!("invalid object path `{object_path}`: {err}"))
        })
    }

    pub async fn publish_segment(
        &self,
        sealed: &SealedSegment,
    ) -> Result<SegmentManifestEntry, SearchError> {
        if !is_valid_segment_id(sealed.segment_id()) {
            return Err(SearchError::InvalidSegment(format!(
                "segment_id `{}` must be a safe non-empty single path segment",
                sealed.segment_id()
            )));
        }
        let object_path = self.segment_object_path(sealed.segment_id());
        let path = self.resolve_segment_path(&object_path)?;
        let opts = PutOptions {
            mode: PutMode::Create,
            ..PutOptions::default()
        };
        match self
            .object_store
            .put_opts(&path, sealed.bytes().to_vec().into(), opts)
            .await
        {
            Ok(_put) => {}
            Err(object_store::Error::AlreadyExists { .. }) => {
                self.verify_existing_segment(&path, sealed.whole_sha256(), &object_path)
                    .await?;
            }
            Err(err) => return Err(SearchError::Storage(err.to_string())),
        }

        let total_bytes = u64::try_from(sealed.bytes().len())
            .map_err(|_err| SearchError::InvalidSegment("segment length overflow".to_owned()))?;
        Ok(SegmentManifestEntry {
            segment_id: sealed.segment_id().to_owned(),
            object_path,
            whole_sha256: sealed.whole_sha256().to_owned(),
            toc_sha256: sealed.toc_sha256().to_owned(),
            header_len: sealed.header_len(),
            total_bytes,
            doc_count: sealed.doc_count(),
        })
    }

    pub async fn load_manifest(&self) -> Result<Option<LoadedManifest>, SearchError> {
        let path = self.manifest_path()?;
        let result = match self.object_store.get(&path).await {
            Ok(res) => res,
            Err(object_store::Error::NotFound { .. }) => return Ok(None),
            Err(err) => return Err(SearchError::Storage(err.to_string())),
        };
        let e_tag = result.meta.e_tag.clone();
        let version = result.meta.version.clone();
        let raw = result
            .bytes()
            .await
            .map_err(|err| SearchError::Storage(err.to_string()))?;
        self.record_remote_get(raw.len());
        let manifest = SearchManifest::from_bytes(&raw)?;
        let sha256 = manifest.sha256()?;
        Ok(Some(LoadedManifest {
            manifest,
            sha256,
            e_tag,
            version,
        }))
    }

    pub async fn advance_manifest(
        &self,
        expected: Option<&LoadedManifest>,
        next: &SearchManifest,
    ) -> Result<LoadedManifest, SearchError> {
        let mode = if let Some(prev) = expected {
            let stored = self
                .load_manifest()
                .await?
                .filter(|stored| stored.sha256 == prev.sha256)
                .ok_or_else(|| SearchError::ManifestConflict {
                    generation: next.generation,
                    reason: "the stored manifest is not the expected predecessor".to_owned(),
                })?;
            stored.manifest.validate_advance(next)?;
            PutMode::Update(UpdateVersion {
                e_tag: stored.e_tag,
                version: stored.version,
            })
        } else {
            next.validate()?;
            if next.generation != 1 || next.parent_manifest_sha256.is_some() {
                return Err(SearchError::InvalidManifest(
                    "initial manifest must be generation 1 with no parent".to_owned(),
                ));
            }
            PutMode::Create
        };

        for entry in &next.segments {
            let _validated = self.resolve_segment_path(&entry.object_path)?;
        }
        let manifest_path = self.manifest_path()?;
        let bytes = next.to_canonical_bytes()?;
        let sha256 = sha256_hex(&bytes);
        let opts = PutOptions {
            mode,
            ..PutOptions::default()
        };
        let put_res = match self
            .object_store
            .put_opts(&manifest_path, bytes.into(), opts)
            .await
        {
            Ok(res) => res,
            Err(object_store::Error::Precondition { path, source }) => {
                return Err(SearchError::ManifestConflict {
                    generation: next.generation,
                    reason: format!("precondition failed on {path}: {source}"),
                });
            }
            Err(object_store::Error::AlreadyExists { path, source }) => {
                return Err(SearchError::ManifestConflict {
                    generation: next.generation,
                    reason: format!("manifest already exists at {path}: {source}"),
                });
            }
            Err(err) => return Err(SearchError::Storage(err.to_string())),
        };
        Ok(LoadedManifest {
            manifest: next.clone(),
            sha256,
            e_tag: put_res.e_tag,
            version: put_res.version,
        })
    }

    pub async fn compact_segments(
        &self,
        current: &LoadedManifest,
        compacted_segment_id: &str,
    ) -> Result<LoadedManifest, SearchError> {
        let live_docs = SearchSnapshot::open(self, &current.manifest)
            .await?
            .live_documents(self)
            .await?;
        let mut next = current
            .manifest
            .next_generation(current.manifest.frontier_commit_seq)?;
        next.segments.clear();
        next.analyzer = AnalyzerPin::default();

        if !live_docs.is_empty() {
            let sealed = SealedSegment::rebuild(
                compacted_segment_id,
                &next.analyzer,
                current.manifest.embedding.as_ref(),
                &live_docs,
            )?;
            next.segments.push(self.publish_segment(&sealed).await?);
        }
        self.advance_manifest(Some(current), &next).await
    }

    pub async fn query_hybrid(
        &self,
        manifest: &SearchManifest,
        visibility: &VisibilitySet,
        query: &SearchQuery,
    ) -> Result<SearchResponse, SearchError> {
        manifest.check_analyzer()?;
        let snapshot = SearchSnapshot::open(self, manifest).await?;
        let readable = snapshot.readable(visibility);
        let (response, skipped) = snapshot.answer(self, &readable, query).await?;
        let mut stats = self.counters();
        stats.blocks_skipped_wand = stats.blocks_skipped_wand.saturating_add(skipped);
        Ok(response)
    }

    async fn verify_existing_segment(
        &self,
        path: &ObjectPath,
        expected_sha256: &str,
        object_path: &str,
    ) -> Result<(), SearchError> {
        let existing = self
            .object_store
            .get(path)
            .await
            .map_err(|err| SearchError::Storage(err.to_string()))?
            .bytes()
            .await
            .map_err(|err| SearchError::Storage(err.to_string()))?;
        self.record_remote_get(existing.len());
        if sha256_hex(&existing) != expected_sha256 {
            return Err(SearchError::SegmentAlreadyExists(object_path.to_owned()));
        }
        Ok(())
    }

    fn counters(&self) -> MutexGuard<'_, SearchIoStats> {
        self.stats.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn record_remote_get(&self, bytes_len: usize) {
        let mut stats = self.counters();
        stats.remote_gets = stats.remote_gets.saturating_add(1);
        stats.remote_bytes = stats
            .remote_bytes
            .saturating_add(u64::try_from(bytes_len).unwrap_or(u64::MAX));
    }
}

pub(super) fn resolve_live_doc_refs(
    segments: &[Arc<OpenSegment>],
    manifest: &SearchManifest,
) -> BTreeMap<(String, String), LiveDocRef> {
    let mut latest: BTreeMap<(String, String), LiveDocRef> = BTreeMap::new();
    for (segment_idx, segment) in segments.iter().enumerate() {
        for row in segment.front().documents().rows() {
            let key = (row.object_type.to_owned(), row.object_id.to_owned());
            let candidate = LiveDocRef {
                segment_idx,
                doc_id: row.doc_id,
                version: row.version,
                commit_seq: row.commit_seq,
            };
            if selects_live_revision(
                candidate,
                latest.get(&key).copied(),
                manifest.tombstones.get(&key).copied(),
            ) {
                latest.insert(key, candidate);
            }
        }
    }
    latest
}

#[cfg(feature = "native")]
fn held_key(object_path: &str, digest: &str, part: &str) -> String {
    format!("{object_path}:{digest}:{part}")
}

#[cfg(feature = "native")]
impl SegmentHost for DisaggregatedSearchStore {
    async fn read(
        &self,
        object_path: &str,
        digest: &str,
        range: Range<u64>,
    ) -> Result<Vec<u8>, SearchError> {
        let path = self.resolve_segment_path(object_path)?;
        let file = self.cache.file(object_path, digest, &range);
        let wanted = range.end.saturating_sub(range.start);
        if let Some(file) = &file
            && let Some(bytes) = self.cache.get(file, wanted)
        {
            return Ok(bytes);
        }
        let bytes = self
            .object_store
            .get_range(&path, range)
            .await
            .map_err(|err| SearchError::Storage(err.to_string()))?;
        self.record_remote_get(bytes.len());
        if let Some(file) = &file {
            self.cache.put(file, Some(&bytes));
        }
        Ok(bytes.to_vec())
    }

    fn held(&self, object_path: &str, digest: &str, part: &str) -> Option<Ready> {
        let held = self.cache.held(&held_key(object_path, digest, part));
        let mut stats = self.counters();
        if held.is_some() {
            stats.cache_hits = stats.cache_hits.saturating_add(1);
        } else {
            stats.cache_misses = stats.cache_misses.saturating_add(1);
        }
        held
    }

    fn hold(&self, object_path: &str, digest: &str, part: &str, bytes: usize, value: Ready) {
        let key = held_key(object_path, digest, part);
        self.cache.hold(key, bytes, value);
        let mut stats = self.counters();
        stats.blocks_fetched = stats.blocks_fetched.saturating_add(1);
    }

    fn refuse(&self, object_path: &str, digest: &str, range: Range<u64>) {
        if let Some(file) = self.cache.file(object_path, digest, &range) {
            self.cache.put(&file, None);
        }
        let mut stats = self.counters();
        stats.corrupt_rejections = stats.corrupt_rejections.saturating_add(1);
    }
}
