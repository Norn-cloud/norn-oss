#![doc = " Disaggregated object-store search engine and disposable verified range cache."]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use object_store::path::Path as ObjectPath;
use object_store::{ObjectStore, ObjectStoreExt as _, PutMode, PutOptions, UpdateVersion};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::manifest::{
    SearchManifest, SegmentManifestEntry, is_reserved_manifest_path, validate_relative_path,
};
use super::scoring::{
    AuthorizedCorpus, Bm25Outcome, Bm25WandPlanner, PostingBlockRef, canonical_query_terms,
    extract_snippet, extract_trigrams, rrf_fuse, score_bm25_exhaustive, score_vectors_exact,
    term_bucket, trigram_candidates, validate_and_prepare_vector, verify_trigram_matches,
};
use super::segment::{
    BlockKind, DocMetaBlock, DocStoreBlock, EncodedSegment, FilterColBlock, PostingBlock,
    PostingBlockSummary, PostingDirBlock, SEGMENT_PREFIX_LEN, SegmentBuildConfig, SegmentBuilder,
    SegmentToc, StoredDocFields, TrigramBlock, VectorBlock, doc_meta_label, doc_store_label,
    filter_col_label, is_valid_segment_id, posting_dir_label, sha256_hex, trigram_label,
};
use super::types::{
    SearchDocument, SearchError, SearchHit, SearchMode, SearchQuery, SearchResponse, VisibilitySet,
};

#[doc = " I/O, cache, WAND pruning, and integrity telemetry for [`DisaggregatedSearchStore`]."]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchIoStats {
    #[doc = " Number of remote `ObjectStore` GET or range-GET requests issued."]
    pub remote_gets: u64,
    #[doc = " Total bytes transferred from remote `ObjectStore`."]
    pub remote_bytes: u64,
    #[doc = " Number of verified range/header lookups served from the disposable local cache."]
    pub cache_hits: u64,
    #[doc = " Number of verified range/header lookups that missed the local cache."]
    pub cache_misses: u64,
    #[doc = " Number of verified segment blocks loaded during query or compaction operations."]
    pub blocks_fetched: u64,
    #[doc = " Number of candidate posting blocks pruned by Block-Max WAND upper bounds."]
    pub blocks_skipped_wand: u64,
    #[doc = " Number of segment headers or blocks rejected due to SHA-256 digest mismatch."]
    pub corrupt_rejections: u64,
}

#[derive(Debug, Clone)]
struct CacheEntry {
    bytes: Vec<u8>,
    last_access: u64,
}

#[derive(Debug, Default)]
struct CacheState {
    entries: BTreeMap<String, CacheEntry>,
    current_bytes: u64,
    tick: u64,
}

#[doc = " Disposable, bounded-size LRU cache for verified immutable segment ranges."]
#[doc = ""]
#[doc = " May be backed solely by memory or also spilled to an optional disposable"]
#[doc = " local directory. Any cached bytes are re-verified against expected SHA-256"]
#[doc = " digests on read, and caller [`VisibilitySet`] is always re-checked on every query."]
#[derive(Debug)]
pub struct DisposableSearchCache {
    max_bytes: u64,
    cache_dir: Option<PathBuf>,
    inner: Mutex<CacheState>,
}

impl DisposableSearchCache {
    #[doc = " Creates a new disposable range cache bounded by `max_bytes`."]
    #[must_use]
    pub fn new(max_bytes: u64, cache_dir: Option<PathBuf>) -> Self {
        Self {
            max_bytes,
            cache_dir,
            inner: Mutex::new(CacheState::default()),
        }
    }

    #[doc = " Looks up cached bytes by content-addressed range `key` without promoting"]
    #[doc = " unverified disk entries into memory."]
    #[must_use]
    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        if let Some(bytes) = self.get_in_memory(key) {
            return Some(bytes);
        }
        let dir = self.cache_dir.as_ref()?;
        let path = dir.join(cache_file_name(key));
        std::fs::read(path).ok()
    }

    #[doc = " Looks up cached bytes by content-addressed range `key`, verifying"]
    #[doc = " `expected_sha256` before promoting disk entries into memory."]
    #[doc = ""]
    #[doc = " On digest mismatch, corrupt in-memory entries are evicted and corrupt"]
    #[doc = " disk files are deleted without polluting the in-memory cache."]
    pub fn get_verified(
        &self,
        key: &str,
        expected_sha256: &str,
    ) -> Result<Option<Vec<u8>>, String> {
        if let Some(bytes) = self.get_in_memory(key) {
            let actual = sha256_hex(&bytes);
            if actual == expected_sha256 {
                return Ok(Some(bytes));
            }
            self.remove_in_memory(key);
            return Err(actual);
        }
        let Some(dir) = self.cache_dir.as_ref() else {
            return Ok(None);
        };
        let path = dir.join(cache_file_name(key));
        let Ok(bytes) = std::fs::read(&path) else {
            return Ok(None);
        };
        let actual = sha256_hex(&bytes);
        if actual != expected_sha256 {
            if let Err(_err) = std::fs::remove_file(path) {}
            return Err(actual);
        }
        let _evicted = self.insert_in_memory(key, &bytes);
        Ok(Some(bytes))
    }

    #[doc = " Inserts verified bytes into the cache, evicting LRU entries if needed."]
    pub fn put(&self, key: &str, bytes: &[u8]) {
        let Ok(len) = u64::try_from(bytes.len()) else {
            return;
        };
        if self.max_bytes == 0 || len > self.max_bytes {
            return;
        }
        let evicted = self.insert_in_memory(key, bytes);
        if let Some(dir) = self.cache_dir.as_ref()
            && std::fs::create_dir_all(dir).is_ok()
        {
            for old_key in evicted {
                if let Err(_err) = std::fs::remove_file(dir.join(cache_file_name(&old_key))) {}
            }
            if let Err(_err) = std::fs::write(dir.join(cache_file_name(key)), bytes) {}
        }
    }

    #[doc = " Drops all cached in-memory entries and deletes any disposable cached files on disk."]
    pub fn wipe(&self) -> Result<(), SearchError> {
        {
            let mut state = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.entries.clear();
            state.current_bytes = 0;
        }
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

    #[doc = " Returns total cached payload bytes currently retained in memory."]
    #[must_use]
    pub fn cached_bytes(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current_bytes
    }

    #[doc = " Returns number of range entries currently retained in memory."]
    #[must_use]
    pub fn entry_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .len()
    }

    fn get_in_memory(&self, key: &str) -> Option<Vec<u8>> {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next_tick = state.tick.saturating_add(1);
        let entry = state.entries.get_mut(key)?;
        entry.last_access = next_tick;
        let bytes = entry.bytes.clone();
        state.tick = next_tick;
        Some(bytes)
    }

    fn remove_in_memory(&self, key: &str) {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(prev) = state.entries.remove(key) {
            let prev_len = u64::try_from(prev.bytes.len()).unwrap_or(0);
            state.current_bytes = state.current_bytes.saturating_sub(prev_len);
        }
    }

    fn insert_in_memory(&self, key: &str, bytes: &[u8]) -> Vec<String> {
        let Ok(len) = u64::try_from(bytes.len()) else {
            return Vec::new();
        };
        if self.max_bytes == 0 || len > self.max_bytes {
            return Vec::new();
        }
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(prev) = state.entries.remove(key) {
            let prev_len = u64::try_from(prev.bytes.len()).unwrap_or(0);
            state.current_bytes = state.current_bytes.saturating_sub(prev_len);
        }
        let mut evicted = Vec::new();
        while state.current_bytes.saturating_add(len) > self.max_bytes {
            let Some(victim) = find_lru_key(&state.entries) else {
                break;
            };
            if let Some(removed) = state.entries.remove(&victim) {
                let rem_len = u64::try_from(removed.bytes.len()).unwrap_or(0);
                state.current_bytes = state.current_bytes.saturating_sub(rem_len);
                evicted.push(victim);
            }
        }
        state.tick = state.tick.saturating_add(1);
        let tick = state.tick;
        state.entries.insert(
            key.to_owned(),
            CacheEntry {
                bytes: bytes.to_vec(),
                last_access: tick,
            },
        );
        state.current_bytes = state.current_bytes.saturating_add(len);
        evicted
    }
}

#[doc = " Manifest loaded from `ObjectStore` paired with its CAS concurrency tokens."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedManifest {
    #[doc = " Verified [`SearchManifest`] contents."]
    pub manifest: SearchManifest,
    #[doc = " Canonical SHA-256 hex digest of `manifest`."]
    pub sha256: String,
    #[doc = " Object-store `ETag` used for [`PutMode::Update`] CAS checks."]
    pub e_tag: Option<String>,
    #[doc = " Object-store version indicator used for [`PutMode::Update`] CAS checks."]
    pub version: Option<String>,
}

#[doc = " Kosha-style disaggregated governed hybrid search store over `ObjectStore`."]
#[derive(Debug)]
pub struct DisaggregatedSearchStore {
    object_store: Arc<dyn ObjectStore>,
    prefix: String,
    cache: DisposableSearchCache,
    stats: Mutex<SearchIoStats>,
}

impl DisaggregatedSearchStore {
    #[doc = " Creates a disaggregated search store rooted at `prefix` over `object_store`."]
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

    #[doc = " Returns a snapshot of current I/O, cache, WAND, and integrity counters."]
    #[must_use]
    pub fn stats(&self) -> SearchIoStats {
        *self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[doc = " Resets telemetry counters to zero."]
    pub fn reset_stats(&self) {
        let mut guard = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = SearchIoStats::default();
    }

    #[doc = " Exposes the disposable local range cache (e.g. to call [`DisposableSearchCache::wipe`])."]
    #[must_use]
    pub const fn cache(&self) -> &DisposableSearchCache {
        &self.cache
    }

    #[doc = " Returns the object-store path of the active manifest."]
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

    #[doc = " Returns the deterministic object-store path string for `segment_id`."]
    #[must_use]
    pub fn segment_object_path(&self, segment_id: &str) -> String {
        if self.prefix.is_empty() {
            format!("segments/{segment_id}.nsg2")
        } else {
            format!("{}/segments/{segment_id}.nsg2", self.prefix)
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

    #[doc = " Publishes an immutable [`EncodedSegment`] via conditional `PutMode::Create`."]
    pub async fn publish_segment(
        &self,
        encoded: &EncodedSegment,
    ) -> Result<SegmentManifestEntry, SearchError> {
        if !is_valid_segment_id(&encoded.toc.segment_id) {
            return Err(SearchError::InvalidSegment(format!(
                "segment_id `{}` must be a safe non-empty single path segment",
                encoded.toc.segment_id
            )));
        }
        let object_path = self.segment_object_path(&encoded.toc.segment_id);
        let path = self.resolve_segment_path(&object_path)?;
        let opts = PutOptions {
            mode: PutMode::Create,
            ..PutOptions::default()
        };
        match self
            .object_store
            .put_opts(&path, encoded.bytes.clone().into(), opts)
            .await
        {
            Ok(_put) => {}
            Err(object_store::Error::AlreadyExists { .. }) => {
                self.verify_existing_segment(&path, &encoded.whole_sha256, &object_path)
                    .await?;
            }
            Err(err) => return Err(SearchError::Storage(err.to_string())),
        }

        let total_bytes = u64::try_from(encoded.bytes.len())
            .map_err(|_err| SearchError::InvalidSegment("segment length overflow".to_owned()))?;
        Ok(SegmentManifestEntry {
            segment_id: encoded.toc.segment_id.clone(),
            object_path,
            whole_sha256: encoded.whole_sha256.clone(),
            toc_sha256: encoded.toc_sha256.clone(),
            header_len: encoded.header_len,
            total_bytes,
            doc_count: encoded.toc.doc_count,
        })
    }

    #[doc = " Loads and verifies the current [`SearchManifest`] from object storage."]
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

    #[doc = " Atomically publishes or advances the manifest via `PutMode::Create` / `PutMode::Update`."]
    pub async fn advance_manifest(
        &self,
        expected: Option<&LoadedManifest>,
        next: &SearchManifest,
    ) -> Result<LoadedManifest, SearchError> {
        let mode = if let Some(prev) = expected {
            prev.manifest.validate_advance(next)?;
            PutMode::Update(UpdateVersion {
                e_tag: prev.e_tag.clone(),
                version: prev.version.clone(),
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

    #[doc = " Merges active segments, drops tombstoned and superseded document versions,"]
    #[doc = " publishes a compacted segment, and CAS-advances the manifest."]
    pub async fn compact_segments(
        &self,
        current: &LoadedManifest,
        compacted_segment_id: &str,
    ) -> Result<LoadedManifest, SearchError> {
        self.compact_segments_with_config(
            current,
            compacted_segment_id,
            SegmentBuildConfig::default(),
        )
        .await
    }

    #[doc = " Compacts active segments using explicit [`SegmentBuildConfig`]."]
    pub async fn compact_segments_with_config(
        &self,
        current: &LoadedManifest,
        compacted_segment_id: &str,
        config: SegmentBuildConfig,
    ) -> Result<LoadedManifest, SearchError> {
        let live_docs = self.collect_live_documents(&current.manifest).await?;
        let mut next = current
            .manifest
            .next_generation(current.manifest.frontier_commit_seq)?;
        next.tombstones.clear();
        next.segments.clear();

        if !live_docs.is_empty() {
            let encoded = SegmentBuilder::build_with_config(
                compacted_segment_id,
                current.manifest.analyzer.clone(),
                current.manifest.embedding.clone(),
                &live_docs,
                config,
            )?;
            let entry = self.publish_segment(&encoded).await?;
            next.segments.push(entry);
        }
        self.advance_manifest(Some(current), &next).await
    }

    #[doc = " Executes a governed hybrid search query against `manifest` under `visibility`."]
    #[doc = ""]
    #[doc = " Fetches only the required TOC, `doc_meta`, filter, posting/vector/trigram,"]
    #[doc = " and top-k `doc_store` blocks via verified `get_range` reads, re-checking"]
    #[doc = " `visibility` on every call even when blocks are warm in cache."]
    pub async fn query_hybrid(
        &self,
        manifest: &SearchManifest,
        visibility: &VisibilitySet,
        query: &SearchQuery,
    ) -> Result<SearchResponse, SearchError> {
        manifest.validate()?;
        if let Some(raw_vec) = query.vector.as_deref() {
            let pin = manifest
                .embedding
                .as_ref()
                .ok_or(SearchError::MissingEmbeddingPin)?;
            let _validated = validate_and_prepare_vector(raw_vec, pin)?;
        }
        if visibility.is_empty() || manifest.segments.is_empty() {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
                blocks_skipped_wand: 0,
            });
        }
        let segments = self.load_segment_headers(manifest).await?;
        let filter_blocks = self
            .load_requested_filters(&segments, &query.filters)
            .await?;
        let corpus = build_corpus(
            &segments,
            &filter_blocks,
            &manifest.tombstones,
            visibility,
            &query.filters,
        );
        if corpus.is_empty() {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
                blocks_skipped_wand: 0,
            });
        }

        let mut response = self
            .dispatch_query_mode(manifest, &segments, &corpus, visibility, query)
            .await?;

        if query.include_snippets && !response.hits.is_empty() {
            self.attach_snippets(&segments, &corpus, visibility, query, &mut response.hits)
                .await?;
        }
        Ok(response)
    }

    async fn dispatch_query_mode(
        &self,
        manifest: &SearchManifest,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        visibility: &VisibilitySet,
        query: &SearchQuery,
    ) -> Result<SearchResponse, SearchError> {
        match query.mode {
            SearchMode::Bm25Wand => {
                self.run_bm25_query(segments, corpus, query.text.as_deref(), query.top_k, true)
                    .await
            }
            SearchMode::Bm25Exhaustive => {
                self.run_bm25_query(segments, corpus, query.text.as_deref(), query.top_k, false)
                    .await
            }
            SearchMode::Vector => {
                self.run_vector_query(
                    manifest,
                    segments,
                    corpus,
                    query.vector.as_deref(),
                    query.top_k,
                )
                .await
            }
            SearchMode::Trigram => {
                self.run_trigram_query(
                    segments,
                    corpus,
                    query.substring.as_deref(),
                    visibility,
                    query.top_k,
                )
                .await
            }
            SearchMode::HybridRrf => {
                self.run_hybrid_rrf(manifest, segments, corpus, visibility, query)
                    .await
            }
        }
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

    async fn fetch_verified_range(
        &self,
        object_path: &str,
        start: u64,
        end: u64,
        expected_sha256: &str,
        label: &str,
    ) -> Result<Vec<u8>, SearchError> {
        let path = self.resolve_segment_path(object_path)?;
        let key = format!("{object_path}@{start}..{end}:{expected_sha256}");
        match self.cache.get_verified(&key, expected_sha256) {
            Ok(Some(cached)) => {
                self.record_cache_hit();
                return Ok(cached);
            }
            Err(actual) => {
                self.record_corrupt_rejection();
                return Err(SearchError::DigestMismatch {
                    label: label.to_owned(),
                    expected: expected_sha256.to_owned(),
                    actual,
                });
            }
            Ok(None) => {}
        }

        self.record_cache_miss();
        let bytes = self
            .object_store
            .get_range(&path, start..end)
            .await
            .map_err(|err| SearchError::Storage(err.to_string()))?;
        self.record_remote_get(bytes.len());
        let actual = sha256_hex(&bytes);
        if actual != expected_sha256 {
            self.record_corrupt_rejection();
            return Err(SearchError::DigestMismatch {
                label: label.to_owned(),
                expected: expected_sha256.to_owned(),
                actual,
            });
        }
        let owned = bytes.to_vec();
        self.cache.put(&key, &owned);
        Ok(owned)
    }

    async fn fetch_toc(&self, entry: &SegmentManifestEntry) -> Result<SegmentToc, SearchError> {
        let header_end = SEGMENT_PREFIX_LEN
            .checked_add(u64::from(entry.header_len))
            .ok_or_else(|| SearchError::InvalidSegment("header end overflow".to_owned()))?;
        let raw = self
            .fetch_verified_range(
                &entry.object_path,
                0,
                header_end,
                &entry.toc_sha256,
                &format!("toc:{}", entry.segment_id),
            )
            .await?;
        let (toc, decoded_len) = SegmentToc::decode_header(&raw)?;
        if decoded_len != entry.header_len {
            return Err(SearchError::InvalidSegment(format!(
                "segment `{}` header_len mismatch",
                entry.segment_id
            )));
        }
        if toc.segment_id != entry.segment_id {
            return Err(SearchError::InvalidSegment(format!(
                "segment TOC id `{}` does not match manifest entry `{}`",
                toc.segment_id, entry.segment_id
            )));
        }
        if toc.doc_count != entry.doc_count {
            return Err(SearchError::InvalidSegment(format!(
                "segment `{}` doc_count mismatch: TOC has {}, manifest has {}",
                entry.segment_id, toc.doc_count, entry.doc_count
            )));
        }
        Ok(toc)
    }

    async fn fetch_verified_block<T: DeserializeOwned>(
        &self,
        object_path: &str,
        toc: &SegmentToc,
        block_idx: usize,
    ) -> Result<T, SearchError> {
        let entry = toc
            .block_table
            .get(block_idx)
            .ok_or_else(|| SearchError::MissingBlock(format!("block index {block_idx}")))?;
        let end = entry
            .offset
            .checked_add(entry.len)
            .ok_or_else(|| SearchError::InvalidSegment("block end overflow".to_owned()))?;
        let raw = self
            .fetch_verified_range(object_path, entry.offset, end, &entry.sha256, &entry.label)
            .await?;
        if let Err(err) = toc.verify_block(block_idx, &raw) {
            if matches!(err, SearchError::DigestMismatch { .. }) {
                self.record_corrupt_rejection();
            }
            return Err(err);
        }
        self.record_block_fetched();
        serde_json::from_slice(&raw).map_err(|err| SearchError::Codec(err.to_string()))
    }

    async fn load_segment_headers(
        &self,
        manifest: &SearchManifest,
    ) -> Result<Vec<LoadedSegmentHeader>, SearchError> {
        let mut out = Vec::with_capacity(manifest.segments.len());
        for entry in &manifest.segments {
            let toc = self.fetch_toc(entry).await?;
            if toc.analyzer != manifest.analyzer || toc.embedding != manifest.embedding {
                return Err(SearchError::PinMismatch(format!(
                    "segment `{}` pin mismatch against manifest",
                    entry.segment_id
                )));
            }
            let Some((meta_idx, _meta_entry)) =
                toc.find_block(BlockKind::DocMeta, doc_meta_label())
            else {
                return Err(SearchError::MissingBlock(format!(
                    "doc_meta missing in segment `{}`",
                    entry.segment_id
                )));
            };
            let doc_meta: DocMetaBlock = self
                .fetch_verified_block(&entry.object_path, &toc, meta_idx)
                .await?;
            out.push(LoadedSegmentHeader {
                object_path: entry.object_path.clone(),
                toc,
                doc_meta,
            });
        }
        Ok(out)
    }

    async fn load_requested_filters(
        &self,
        segments: &[LoadedSegmentHeader],
        filters: &[super::types::FilterPredicate],
    ) -> Result<Vec<BTreeMap<String, FilterColBlock>>, SearchError> {
        let fields: BTreeSet<&str> = filters
            .iter()
            .map(super::types::FilterPredicate::field)
            .collect();
        let mut out = Vec::with_capacity(segments.len());
        for seg in segments {
            let mut seg_filters = BTreeMap::new();
            for field in &fields {
                let label = filter_col_label(field);
                if let Some((idx, _entry)) = seg.toc.find_block(BlockKind::FilterCol, &label) {
                    let block: FilterColBlock = self
                        .fetch_verified_block(&seg.object_path, &seg.toc, idx)
                        .await?;
                    seg_filters.insert((*field).to_owned(), block);
                }
            }
            out.push(seg_filters);
        }
        Ok(out)
    }

    async fn run_bm25_query(
        &self,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        text: Option<&str>,
        top_k: u32,
        use_wand: bool,
    ) -> Result<SearchResponse, SearchError> {
        let Some(query_text) = text else {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
                blocks_skipped_wand: 0,
            });
        };
        let query_terms = canonical_query_terms(query_text);
        if query_terms.is_empty() {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
                blocks_skipped_wand: 0,
            });
        }

        let dir_blocks = self
            .load_posting_dirs_for_terms(segments, corpus, &query_terms)
            .await?;
        let summary_storage = collect_term_summaries(&query_terms, &dir_blocks);
        let summary_refs: Vec<Vec<(usize, &PostingBlockSummary)>> = summary_storage
            .iter()
            .map(|list| list.iter().map(|(seg_idx, sum)| (*seg_idx, sum)).collect())
            .collect();

        let outcome = if use_wand {
            self.execute_wand_async(segments, corpus, &query_terms, &summary_refs, top_k)
                .await?
        } else {
            self.execute_exhaustive_async(segments, corpus, &query_terms, &summary_refs, top_k)
                .await?
        };
        self.record_wand_skips(outcome.blocks_skipped_wand);
        Ok(SearchResponse {
            hits: outcome.hits,
            total_hits: outcome.total_hits,
            blocks_skipped_wand: outcome.blocks_skipped_wand,
        })
    }

    async fn load_posting_dirs_for_terms(
        &self,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        query_terms: &[(String, u32)],
    ) -> Result<Vec<BTreeMap<String, Vec<PostingBlockSummary>>>, SearchError> {
        let active_segs = active_segment_indices(corpus);
        let mut out = Vec::with_capacity(segments.len());
        for (seg_idx, seg) in segments.iter().enumerate() {
            let mut seg_terms: BTreeMap<String, Vec<PostingBlockSummary>> = BTreeMap::new();
            if !active_segs.contains(&seg_idx) {
                out.push(seg_terms);
                continue;
            }
            let buckets: BTreeSet<u32> = query_terms
                .iter()
                .map(|(term, _tf)| term_bucket(term, seg.toc.term_buckets))
                .collect();
            for bucket in buckets {
                let label = posting_dir_label(bucket);
                if let Some((idx, _entry)) = seg.toc.find_block(BlockKind::PostingDir, &label) {
                    let dir: PostingDirBlock = self
                        .fetch_verified_block(&seg.object_path, &seg.toc, idx)
                        .await?;
                    for (term, _tf) in query_terms {
                        if let Some(list) = dir.terms.get(term) {
                            seg_terms.insert(term.clone(), list.clone());
                        }
                    }
                }
            }
            out.push(seg_terms);
        }
        Ok(out)
    }

    async fn execute_wand_async(
        &self,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        query_terms: &[(String, u32)],
        summary_refs: &[Vec<(usize, &PostingBlockSummary)>],
        top_k: u32,
    ) -> Result<Bm25Outcome, SearchError> {
        let mut planner = Bm25WandPlanner::new(corpus, query_terms, summary_refs, top_k);
        loop {
            let needed = planner.next_needed_blocks();
            if needed.is_empty() {
                break;
            }
            for block_ref in needed {
                let seg = segments.get(block_ref.segment_idx).ok_or_else(|| {
                    SearchError::MissingBlock(format!("segment {}", block_ref.segment_idx))
                })?;
                let block: PostingBlock = self
                    .fetch_verified_block(&seg.object_path, &seg.toc, block_ref.block_idx)
                    .await?;
                planner.provide_block(block_ref, &block);
            }
        }
        Ok(planner.finish())
    }

    async fn execute_exhaustive_async(
        &self,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        query_terms: &[(String, u32)],
        summary_refs: &[Vec<(usize, &PostingBlockSummary)>],
        top_k: u32,
    ) -> Result<Bm25Outcome, SearchError> {
        let mut to_fetch = BTreeSet::new();
        for list in summary_refs {
            for (seg_idx, summary) in list {
                let has_auth = summary
                    .doc_ids
                    .iter()
                    .any(|doc_id| corpus.by_location.contains_key(&(*seg_idx, *doc_id)));
                if has_auth && let Ok(block_idx) = usize::try_from(summary.block_index) {
                    to_fetch.insert(PostingBlockRef {
                        segment_idx: *seg_idx,
                        block_idx,
                    });
                }
            }
        }
        let mut loaded: BTreeMap<PostingBlockRef, PostingBlock> = BTreeMap::new();
        for block_ref in to_fetch {
            let seg = segments.get(block_ref.segment_idx).ok_or_else(|| {
                SearchError::MissingBlock(format!("segment {}", block_ref.segment_idx))
            })?;
            let block: PostingBlock = self
                .fetch_verified_block(&seg.object_path, &seg.toc, block_ref.block_idx)
                .await?;
            loaded.insert(block_ref, block);
        }
        score_bm25_exhaustive(corpus, query_terms, summary_refs, top_k, |block_ref| {
            loaded
                .get(&block_ref)
                .cloned()
                .ok_or_else(|| SearchError::MissingBlock(format!("{block_ref:?}")))
        })
    }

    async fn run_vector_query(
        &self,
        manifest: &SearchManifest,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        query_vector: Option<&[f32]>,
        top_k: u32,
    ) -> Result<SearchResponse, SearchError> {
        let Some(raw_vec) = query_vector else {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
                blocks_skipped_wand: 0,
            });
        };
        let pin = manifest
            .embedding
            .as_ref()
            .ok_or(SearchError::MissingEmbeddingPin)?;
        let _validated = validate_and_prepare_vector(raw_vec, pin)?;

        let active_segs = active_segment_indices(corpus);
        let mut owned_blocks: Vec<(usize, VectorBlock)> = Vec::new();
        for (seg_idx, seg) in segments.iter().enumerate() {
            if !active_segs.contains(&seg_idx) {
                continue;
            }
            for (block_idx, _entry) in seg.toc.blocks_of_kind(BlockKind::Vector) {
                let block: VectorBlock = self
                    .fetch_verified_block(&seg.object_path, &seg.toc, block_idx)
                    .await?;
                owned_blocks.push((seg_idx, block));
            }
        }
        let refs: Vec<(usize, &VectorBlock)> = owned_blocks
            .iter()
            .map(|(seg_idx, block)| (*seg_idx, block))
            .collect();
        let outcome = score_vectors_exact(corpus, pin, raw_vec, &refs, top_k)?;
        Ok(SearchResponse {
            hits: outcome.hits,
            total_hits: outcome.total_hits,
            blocks_skipped_wand: 0,
        })
    }

    async fn run_trigram_query(
        &self,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        substring: Option<&str>,
        visibility: &VisibilitySet,
        top_k: u32,
    ) -> Result<SearchResponse, SearchError> {
        let Some(sub) = substring else {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
                blocks_skipped_wand: 0,
            });
        };
        if sub.is_empty() {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
                blocks_skipped_wand: 0,
            });
        }
        let seg_trigrams = self.load_trigram_buckets(segments, corpus, sub).await?;
        let candidates = trigram_candidates(corpus, sub, &seg_trigrams);
        let stored_docs = self
            .load_doc_store_for_locations(segments, &candidates)
            .await?;
        let outcome =
            verify_trigram_matches(corpus, sub, &candidates, &stored_docs, visibility, top_k);
        Ok(SearchResponse {
            hits: outcome.hits,
            total_hits: outcome.total_hits,
            blocks_skipped_wand: 0,
        })
    }

    async fn load_trigram_buckets(
        &self,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        substring: &str,
    ) -> Result<Vec<BTreeMap<String, Vec<u32>>>, SearchError> {
        let trigrams = extract_trigrams(substring);
        let active_segs = active_segment_indices(corpus);
        let mut out = Vec::with_capacity(segments.len());

        for (seg_idx, seg) in segments.iter().enumerate() {
            let mut seg_map = BTreeMap::new();
            if !active_segs.contains(&seg_idx) || trigrams.is_empty() {
                out.push(seg_map);
                continue;
            }
            let buckets: BTreeSet<u32> = trigrams
                .iter()
                .map(|tri| term_bucket(&hex::encode(tri), seg.toc.trigram_buckets))
                .collect();
            for bucket in buckets {
                let label = trigram_label(bucket);
                if let Some((idx, _entry)) = seg.toc.find_block(BlockKind::Trigram, &label) {
                    let block: TrigramBlock = self
                        .fetch_verified_block(&seg.object_path, &seg.toc, idx)
                        .await?;
                    for (tri_hex, ids) in block.postings {
                        seg_map.insert(tri_hex, ids);
                    }
                }
            }
            out.push(seg_map);
        }
        Ok(out)
    }

    async fn run_hybrid_rrf(
        &self,
        manifest: &SearchManifest,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        visibility: &VisibilitySet,
        query: &SearchQuery,
    ) -> Result<SearchResponse, SearchError> {
        let fusion_k = query.top_k.saturating_mul(4).max(64);
        let mut lists: Vec<Vec<SearchHit>> = Vec::new();
        let mut blocks_skipped_wand: u64 = 0;

        if let Some(text) = query.text.as_deref()
            && !text.trim().is_empty()
        {
            let bm25 = self
                .run_bm25_query(segments, corpus, Some(text), fusion_k, true)
                .await?;
            blocks_skipped_wand = blocks_skipped_wand.saturating_add(bm25.blocks_skipped_wand);
            lists.push(bm25.hits);
        }
        if let Some(vec) = query.vector.as_deref() {
            let vec_res = self
                .run_vector_query(manifest, segments, corpus, Some(vec), fusion_k)
                .await?;
            lists.push(vec_res.hits);
        }
        if let Some(sub) = query.substring.as_deref()
            && !sub.is_empty()
        {
            let tri_res = self
                .run_trigram_query(segments, corpus, Some(sub), visibility, fusion_k)
                .await?;
            lists.push(tri_res.hits);
        }

        let refs: Vec<&[SearchHit]> = lists.iter().map(Vec::as_slice).collect();
        let mut fused = rrf_fuse(&refs, u32::MAX);
        let total_hits = u64::try_from(fused.len()).unwrap_or(u64::MAX);
        fused.truncate(usize::try_from(query.top_k).unwrap_or(usize::MAX));
        Ok(SearchResponse {
            hits: fused,
            total_hits,
            blocks_skipped_wand,
        })
    }

    async fn attach_snippets(
        &self,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        visibility: &VisibilitySet,
        query: &SearchQuery,
        hits: &mut [SearchHit],
    ) -> Result<(), SearchError> {
        let mut key_to_loc: BTreeMap<(String, String), (usize, u32)> = BTreeMap::new();
        for (&loc, doc) in &corpus.by_location {
            key_to_loc.insert((doc.object_type.clone(), doc.object_id.clone()), loc);
        }
        let locations: Vec<(usize, u32)> = hits
            .iter()
            .filter_map(|hit| {
                key_to_loc
                    .get(&(hit.object_type.clone(), hit.object_id.clone()))
                    .copied()
            })
            .collect();
        let stored_docs = self
            .load_doc_store_for_locations(segments, &locations)
            .await?;
        let query_terms: Vec<String> = query.text.as_deref().map_or_default(|text| {
            canonical_query_terms(text)
                .into_iter()
                .map(|(term, _tf)| term)
                .collect()
        });

        for hit in hits {
            let key = (hit.object_type.clone(), hit.object_id.clone());
            if let Some(loc) = key_to_loc.get(&key)
                && let Some(stored) = stored_docs.get(loc)
            {
                hit.snippet = extract_snippet(
                    stored,
                    &hit.object_type,
                    &hit.object_id,
                    visibility,
                    &query_terms,
                    query.substring.as_deref(),
                );
            }
        }
        Ok(())
    }

    async fn load_doc_store_for_locations(
        &self,
        segments: &[LoadedSegmentHeader],
        locations: &[(usize, u32)],
    ) -> Result<BTreeMap<(usize, u32), StoredDocFields>, SearchError> {
        let mut chunks_needed: BTreeSet<(usize, u32)> = BTreeSet::new();
        for &(seg_idx, doc_id) in locations {
            if let Some(seg) = segments.get(seg_idx) {
                let chunk = doc_id
                    .checked_div(seg.toc.doc_store_block_size.max(1))
                    .unwrap_or(0);
                chunks_needed.insert((seg_idx, chunk));
            }
        }
        let mut out = BTreeMap::new();
        for (seg_idx, chunk_index) in chunks_needed {
            let Some(seg) = segments.get(seg_idx) else {
                continue;
            };
            let label = doc_store_label(chunk_index);
            if let Some((idx, _entry)) = seg.toc.find_block(BlockKind::DocStore, &label) {
                let block: DocStoreBlock = self
                    .fetch_verified_block(&seg.object_path, &seg.toc, idx)
                    .await?;
                for doc in block.docs {
                    out.insert((seg_idx, doc.doc_id), doc);
                }
            }
        }
        Ok(out)
    }

    async fn collect_live_documents(
        &self,
        manifest: &SearchManifest,
    ) -> Result<Vec<SearchDocument>, SearchError> {
        let segments = self.load_segment_headers(manifest).await?;
        let latest = resolve_live_doc_refs(&segments, manifest);
        let locations: Vec<(usize, u32)> = latest
            .values()
            .map(|live| (live.segment_idx, live.doc_id))
            .collect();
        let stored_docs = self
            .load_doc_store_for_locations(&segments, &locations)
            .await?;
        let vectors = self.load_all_vectors(&segments).await?;

        let mut docs = Vec::with_capacity(latest.len());
        for (idx, ((object_type, object_id), live)) in latest.into_iter().enumerate() {
            let new_doc_id = u32::try_from(idx).map_err(|_err| {
                SearchError::InvalidSegment("compacted doc_id overflow".to_owned())
            })?;
            let stored = stored_docs
                .get(&(live.segment_idx, live.doc_id))
                .ok_or_else(|| {
                    SearchError::MissingBlock(format!(
                        "stored doc missing for segment {} doc {}",
                        live.segment_idx, live.doc_id
                    ))
                })?;
            let embedding = vectors.get(&(live.segment_idx, live.doc_id)).cloned();
            docs.push(SearchDocument {
                doc_id: new_doc_id,
                object_type,
                object_id,
                version: live.version,
                commit_seq: live.commit_seq,
                text_fields: stored.text_fields.clone(),
                filter_fields: stored.filter_fields.clone(),
                embedding,
            });
        }
        Ok(docs)
    }

    async fn load_all_vectors(
        &self,
        segments: &[LoadedSegmentHeader],
    ) -> Result<BTreeMap<(usize, u32), Vec<f32>>, SearchError> {
        let mut out = BTreeMap::new();
        for (seg_idx, seg) in segments.iter().enumerate() {
            for (block_idx, _entry) in seg.toc.blocks_of_kind(BlockKind::Vector) {
                let block: VectorBlock = self
                    .fetch_verified_block(&seg.object_path, &seg.toc, block_idx)
                    .await?;
                for entry in block.entries {
                    let vec: Vec<f32> = entry.vector_bits.into_iter().map(f32::from_bits).collect();
                    out.insert((seg_idx, entry.doc_id), vec);
                }
            }
        }
        Ok(out)
    }

    fn record_remote_get(&self, bytes_len: usize) {
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stats.remote_gets = stats.remote_gets.saturating_add(1);
        stats.remote_bytes = stats
            .remote_bytes
            .saturating_add(u64::try_from(bytes_len).unwrap_or(u64::MAX));
    }

    fn record_cache_hit(&self) {
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stats.cache_hits = stats.cache_hits.saturating_add(1);
    }

    fn record_cache_miss(&self) {
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stats.cache_misses = stats.cache_misses.saturating_add(1);
    }

    fn record_block_fetched(&self) {
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stats.blocks_fetched = stats.blocks_fetched.saturating_add(1);
    }

    fn record_wand_skips(&self, skipped: u64) {
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stats.blocks_skipped_wand = stats.blocks_skipped_wand.saturating_add(skipped);
    }

    fn record_corrupt_rejection(&self) {
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stats.corrupt_rejections = stats.corrupt_rejections.saturating_add(1);
    }
}

struct LoadedSegmentHeader {
    object_path: String,
    toc: SegmentToc,
    doc_meta: DocMetaBlock,
}

#[derive(Debug, Clone, Copy)]
struct LiveDocRef {
    segment_idx: usize,
    doc_id: u32,
    version: u64,
    commit_seq: u64,
}

fn resolve_live_doc_refs(
    segments: &[LoadedSegmentHeader],
    manifest: &SearchManifest,
) -> BTreeMap<(String, String), LiveDocRef> {
    let mut latest: BTreeMap<(String, String), LiveDocRef> = BTreeMap::new();
    for (segment_idx, seg) in segments.iter().enumerate() {
        for entry in &seg.doc_meta.docs {
            if manifest.is_tombstoned(&entry.object_type, &entry.object_id, entry.version) {
                continue;
            }
            let key = (entry.object_type.clone(), entry.object_id.clone());
            let cand = LiveDocRef {
                segment_idx,
                doc_id: entry.doc_id,
                version: entry.version,
                commit_seq: entry.commit_seq,
            };
            let replace = latest.get(&key).is_none_or(|old| {
                (cand.version, cand.commit_seq, cand.segment_idx, cand.doc_id)
                    > (old.version, old.commit_seq, old.segment_idx, old.doc_id)
            });
            if replace {
                latest.insert(key, cand);
            }
        }
    }
    latest
}

fn cache_file_name(key: &str) -> String {
    format!("{}.blk", sha256_hex(key.as_bytes()))
}

fn find_lru_key(entries: &BTreeMap<String, CacheEntry>) -> Option<String> {
    entries
        .iter()
        .min_by(|(k_a, v_a), (k_b, v_b)| {
            v_a.last_access
                .cmp(&v_b.last_access)
                .then_with(|| k_a.cmp(k_b))
        })
        .map(|(key, _val)| key.clone())
}

fn build_corpus(
    segments: &[LoadedSegmentHeader],
    filter_blocks: &[BTreeMap<String, FilterColBlock>],
    tombstones: &BTreeMap<(String, String), u64>,
    visibility: &VisibilitySet,
    filters: &[super::types::FilterPredicate],
) -> AuthorizedCorpus {
    let metas: Vec<&DocMetaBlock> = segments.iter().map(|seg| &seg.doc_meta).collect();
    let filter_refs: Vec<BTreeMap<String, &FilterColBlock>> = filter_blocks
        .iter()
        .map(|map| map.iter().map(|(k, v)| (k.clone(), v)).collect())
        .collect();
    AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, filters)
}

fn active_segment_indices(corpus: &AuthorizedCorpus) -> BTreeSet<usize> {
    corpus
        .by_location
        .keys()
        .map(|(seg_idx, _doc_id)| *seg_idx)
        .collect()
}

fn collect_term_summaries(
    query_terms: &[(String, u32)],
    dir_blocks: &[BTreeMap<String, Vec<PostingBlockSummary>>],
) -> Vec<Vec<(usize, PostingBlockSummary)>> {
    query_terms
        .iter()
        .map(|(term, _tf)| {
            let mut list = Vec::new();
            for (seg_idx, map) in dir_blocks.iter().enumerate() {
                if let Some(summaries) = map.get(term) {
                    for summary in summaries {
                        list.push((seg_idx, summary.clone()));
                    }
                }
            }
            list
        })
        .collect()
}
