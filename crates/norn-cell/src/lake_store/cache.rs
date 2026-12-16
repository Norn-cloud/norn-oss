#![doc = " Disposable read-through block cache with strict LRU budgeting and authenticated range reads."]

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use object_store::path::Path as ObjectPath;
use object_store::{ObjectStore, ObjectStoreExt as _};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use super::manifest::{
    BlockDigestIndex, LakeStoreError, SegmentDescriptor, sha256_hex, validate_relative_path,
    validate_sha256_hex,
};

type BlockKey = (String, u64, String);
type CachedBlocksResult = (BTreeMap<u64, Vec<u8>>, Vec<u64>);

#[doc = " Counters tracking block cache hit rate, eviction, remote fetches, and corruption rejections."]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheStats {
    #[doc = " Block lookups satisfied from the cache after SHA-256 verification."]
    pub hits: u64,
    #[doc = " Block lookups that missed the cache (including externally deleted or corrupted files)."]
    pub misses: u64,
    #[doc = " Cached blocks evicted to stay within `max_bytes`."]
    pub evictions: u64,
    #[doc = " Remote range GET requests issued to [`ObjectStore`]."]
    pub remote_gets: u64,
    #[doc = " Total bytes fetched from remote [`ObjectStore`]."]
    pub remote_bytes: u64,
    #[doc = " Current resident byte count in the cache."]
    pub cached_bytes: u64,
    #[doc = " Cached blocks discarded because local bytes failed SHA-256 verification."]
    pub corrupt_rejections: u64,
}

#[derive(Debug)]
struct CacheEntry {
    size: u64,
    last_access: u64,
    data: Option<Vec<u8>>,
}

#[derive(Debug, Default)]
struct CacheInner {
    entries: BTreeMap<BlockKey, CacheEntry>,
    lru_order: BTreeMap<u64, BlockKey>,
    next_tick: u64,
    stats: CacheStats,
}

impl CacheInner {
    fn next_access_tick(&mut self) -> u64 {
        self.next_tick = self.next_tick.saturating_add(1);
        self.next_tick
    }

    fn touch(&mut self, key: &BlockKey) {
        let Some(old_tick) = self.entries.get(key).map(|entry| entry.last_access) else {
            return;
        };
        self.lru_order.remove(&old_tick);
        let tick = self.next_access_tick();
        if let Some(entry) = self.entries.get_mut(key) {
            entry.last_access = tick;
            self.lru_order.insert(tick, key.clone());
        }
    }

    fn remove_entry(&mut self, key: &BlockKey) {
        if let Some(entry) = self.entries.remove(key) {
            self.lru_order.remove(&entry.last_access);
            self.stats.cached_bytes = self.stats.cached_bytes.saturating_sub(entry.size);
        }
    }

    fn evict_to_fit(&mut self, incoming_bytes: u64, max_bytes: u64) -> Vec<BlockKey> {
        let mut evicted = Vec::new();
        while self.stats.cached_bytes.saturating_add(incoming_bytes) > max_bytes {
            let Some((_tick, victim_key)) = self.lru_order.pop_first() else {
                break;
            };
            if let Some(victim) = self.entries.remove(&victim_key) {
                self.stats.cached_bytes = self.stats.cached_bytes.saturating_sub(victim.size);
                self.stats.evictions = self.stats.evictions.saturating_add(1);
                evicted.push(victim_key);
            }
        }
        evicted
    }
}

#[doc = " Content-addressed, disposable local disk or in-memory read-through block cache"]
#[doc = " with strict `max_bytes` LRU eviction and fail-closed SHA-256 verification on read."]
#[derive(Debug)]
pub struct DisposableBlockCache {
    cache_dir: Option<PathBuf>,
    max_bytes: u64,
    inner: Mutex<CacheInner>,
}

impl DisposableBlockCache {
    #[doc = " Create a [`DisposableBlockCache`] bounded to `max_bytes`."]
    #[doc = ""]
    #[doc = " When `cache_dir` is `Some(path)`, blocks are stored atomically on disk at"]
    #[doc = " `{cache_dir}/{whole_sha256}/{block_index}-{block_sha256}.blk`. Any stale files left in"]
    #[doc = " the disposable cache directory from a prior run are cleared on open so disk usage always"]
    #[doc = " stays strictly within `max_bytes`. When `None`, blocks are kept strictly in memory."]
    pub fn new(cache_dir: Option<PathBuf>, max_bytes: u64) -> Result<Self, LakeStoreError> {
        if let Some(dir) = &cache_dir {
            std::fs::create_dir_all(dir)?;
            clear_cache_dir(dir)?;
        }
        Ok(Self {
            cache_dir,
            max_bytes,
            inner: Mutex::new(CacheInner::default()),
        })
    }

    #[doc = " Return the configured maximum resident byte capacity."]
    #[must_use]
    pub const fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    #[doc = " Return the local disk cache root directory, if disk-backed."]
    #[must_use]
    pub fn cache_dir(&self) -> Option<&Path> {
        self.cache_dir.as_deref()
    }

    #[doc = " Return a snapshot of cache counters."]
    #[must_use]
    pub fn stats(&self) -> CacheStats {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.stats
    }

    #[doc = " Return the on-disk path `{cache_dir}/{whole_sha256}/{block_index}-{block_sha256}.blk`"]
    #[doc = " when disk-backed."]
    pub fn block_file_path(
        &self,
        whole_sha256: &str,
        block_index: u64,
        block_sha256: &str,
    ) -> Result<Option<PathBuf>, LakeStoreError> {
        validate_sha256_hex(whole_sha256, "whole_sha256")?;
        validate_sha256_hex(block_sha256, "block_sha256")?;
        Ok(self
            .cache_dir
            .as_ref()
            .map(|dir| disk_block_path(dir, whole_sha256, block_index, block_sha256)))
    }

    #[doc = " Look up a cached block and verify its SHA-256 digest against `expected_block_sha256`."]
    #[doc = ""]
    #[doc = " Corrupted or externally removed local entries are evicted and treated as cache misses."]
    pub fn get(
        &self,
        whole_sha256: &str,
        block_index: u64,
        expected_block_sha256: &str,
    ) -> Result<Option<Vec<u8>>, LakeStoreError> {
        validate_sha256_hex(whole_sha256, "whole_sha256")?;
        validate_sha256_hex(expected_block_sha256, "expected_block_sha256")?;
        let key = (
            whole_sha256.to_owned(),
            block_index,
            expected_block_sha256.to_owned(),
        );
        if let Some(dir) = &self.cache_dir {
            self.get_from_disk(dir, &key, expected_block_sha256)
        } else {
            Ok(self.get_in_memory(&key, expected_block_sha256))
        }
    }

    fn get_in_memory(&self, key: &BlockKey, expected_sha: &str) -> Option<Vec<u8>> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(bytes) = inner.entries.get(key).and_then(|entry| entry.data.clone()) else {
            inner.stats.misses = inner.stats.misses.saturating_add(1);
            return None;
        };
        if sha256_hex(&bytes) != expected_sha {
            inner.remove_entry(key);
            inner.stats.corrupt_rejections = inner.stats.corrupt_rejections.saturating_add(1);
            inner.stats.misses = inner.stats.misses.saturating_add(1);
            return None;
        }
        inner.touch(key);
        inner.stats.hits = inner.stats.hits.saturating_add(1);
        Some(bytes)
    }

    fn get_from_disk(
        &self,
        dir: &Path,
        key: &BlockKey,
        expected_sha: &str,
    ) -> Result<Option<Vec<u8>>, LakeStoreError> {
        {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if !inner.entries.contains_key(key) {
                inner.stats.misses = inner.stats.misses.saturating_add(1);
                return Ok(None);
            }
        }
        let path = disk_block_path(dir, &key.0, key.1, &key.2);
        let bytes = match std::fs::read(&path) {
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                inner.remove_entry(key);
                inner.stats.misses = inner.stats.misses.saturating_add(1);
                return Ok(None);
            }
            Err(err) => return Err(LakeStoreError::Io(err)),
        };
        if sha256_hex(&bytes) != expected_sha {
            {
                let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                inner.remove_entry(key);
                inner.stats.corrupt_rejections = inner.stats.corrupt_rejections.saturating_add(1);
                inner.stats.misses = inner.stats.misses.saturating_add(1);
            }
            remove_file_best_effort(&path);
            return Ok(None);
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.touch(key);
        inner.stats.hits = inner.stats.hits.saturating_add(1);
        Ok(Some(bytes))
    }

    #[doc = " Insert a verified block into the cache, evicting LRU entries to enforce `max_bytes`."]
    pub fn put(
        &self,
        whole_sha256: &str,
        block_index: u64,
        bytes: &[u8],
    ) -> Result<(), LakeStoreError> {
        validate_sha256_hex(whole_sha256, "whole_sha256")?;
        let size = u64::try_from(bytes.len()).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("block length overflows u64".to_owned())
        })?;
        if size > self.max_bytes {
            return Ok(());
        }
        let block_sha256 = sha256_hex(bytes);
        if let Some(dir) = &self.cache_dir {
            write_block_atomically(dir, whole_sha256, block_index, &block_sha256, bytes)?;
        }
        let key = (whole_sha256.to_owned(), block_index, block_sha256);
        let evicted = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.remove_entry(&key);
            let evicted = inner.evict_to_fit(size, self.max_bytes);
            let tick = inner.next_access_tick();
            let data = self.cache_dir.is_none().then(|| bytes.to_vec());
            inner.entries.insert(
                key.clone(),
                CacheEntry {
                    size,
                    last_access: tick,
                    data,
                },
            );
            inner.lru_order.insert(tick, key);
            inner.stats.cached_bytes = inner.stats.cached_bytes.saturating_add(size);
            evicted
        };
        if let Some(dir) = &self.cache_dir {
            for (sha, idx, blk_sha) in evicted {
                remove_file_best_effort(&disk_block_path(dir, &sha, idx, &blk_sha));
            }
        }
        Ok(())
    }

    #[doc = " Remove all cached blocks from memory and disk while preserving the cache root directory."]
    pub fn wipe(&self) -> Result<(), LakeStoreError> {
        {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.entries.clear();
            inner.lru_order.clear();
            inner.stats.cached_bytes = 0;
        }
        if let Some(dir) = &self.cache_dir
            && dir.exists()
        {
            clear_cache_dir(dir)?;
        }
        Ok(())
    }

    pub(crate) fn record_remote_fetch(&self, bytes: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.stats.remote_gets = inner.stats.remote_gets.saturating_add(1);
        inner.stats.remote_bytes = inner.stats.remote_bytes.saturating_add(bytes);
    }
}

#[doc = " Authenticated read-through byte-range store backed by [`ObjectStore`] and [`DisposableBlockCache`]."]
#[derive(Debug, Clone)]
pub struct AuthenticatedRangeStore {
    store: Arc<dyn ObjectStore>,
    scope_prefix: Option<String>,
    cache: Arc<DisposableBlockCache>,
}

impl AuthenticatedRangeStore {
    #[doc = " Create an [`AuthenticatedRangeStore`] reading descriptor paths directly from `store`."]
    #[must_use]
    pub fn new(store: Arc<dyn ObjectStore>, cache: Arc<DisposableBlockCache>) -> Self {
        Self {
            store,
            scope_prefix: None,
            cache,
        }
    }

    #[doc = " Create an [`AuthenticatedRangeStore`] resolving descriptor `object_path` values"]
    #[doc = " relative to a validated `scope_prefix`."]
    pub fn with_scope_prefix(
        store: Arc<dyn ObjectStore>,
        scope_prefix: impl Into<String>,
        cache: Arc<DisposableBlockCache>,
    ) -> Result<Self, LakeStoreError> {
        let scope_prefix = scope_prefix.into();
        validate_relative_path(&scope_prefix)?;
        Ok(Self {
            store,
            scope_prefix: Some(scope_prefix),
            cache,
        })
    }

    #[doc = " Return current [`CacheStats`] from the underlying [`DisposableBlockCache`]."]
    #[must_use]
    pub fn stats(&self) -> CacheStats {
        self.cache.stats()
    }

    #[doc = " Return a cloned handle to the underlying [`DisposableBlockCache`]."]
    #[must_use]
    pub fn cache(&self) -> Arc<DisposableBlockCache> {
        Arc::clone(&self.cache)
    }

    #[doc = " Read the verified byte slice `[start, end)` from `desc`."]
    #[doc = ""]
    #[doc = " Serves cached blocks after verifying their SHA-256 digest, coalesces contiguous missing"]
    #[doc = " blocks into a single remote `ObjectStoreExt::get_range` request, verifies every fetched"]
    #[doc = " block before caching it, and returns the exact requested byte range."]
    pub async fn read_verified_range(
        &self,
        desc: &SegmentDescriptor,
        start: u64,
        end: u64,
    ) -> Result<Vec<u8>, LakeStoreError> {
        desc.index.validate()?;
        let path = self.resolve_path(desc)?;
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
            self.fetch_and_verify_run(&path, desc, run_start, run_end, &mut blocks)
                .await?;
        }
        assemble_range(&desc.index, &blocks, first_block, last_block, start, end)
    }

    fn resolve_path(&self, desc: &SegmentDescriptor) -> Result<ObjectPath, LakeStoreError> {
        validate_relative_path(&desc.object_path)?;
        let full = self.scope_prefix.as_deref().map_or_else(
            || desc.object_path.clone(),
            |prefix| format!("{prefix}/{}", desc.object_path),
        );
        ObjectPath::parse(&full).map_err(|_err| LakeStoreError::InvalidPath {
            path: full,
            reason: "object_store rejected normalized path",
        })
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
            if let Some(bytes) =
                self.cache
                    .get(&desc.index.whole_sha256, block_idx, expected_sha)?
            {
                blocks.insert(block_idx, bytes);
            } else {
                missing.push(block_idx);
            }
        }
        Ok((blocks, missing))
    }

    async fn fetch_and_verify_run(
        &self,
        path: &ObjectPath,
        desc: &SegmentDescriptor,
        run_start: u64,
        run_end: u64,
        blocks: &mut BTreeMap<u64, Vec<u8>>,
    ) -> Result<(), LakeStoreError> {
        let (run_byte_start, _) = block_range_or_err(&desc.index, run_start)?;
        let (_, run_byte_end) = block_range_or_err(&desc.index, run_end)?;
        let expected_run_len = checked_sub(run_byte_end, run_byte_start)?;
        let fetched = self
            .store
            .get_range(path, run_byte_start..run_byte_end)
            .await
            .map_err(|err| LakeStoreError::Storage(err.to_string()))?;
        let fetched_len = u64::try_from(fetched.len()).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("fetched range length overflows u64".to_owned())
        })?;
        self.cache.record_remote_fetch(fetched_len);
        if fetched_len != expected_run_len {
            return Err(LakeStoreError::DigestMismatch {
                context: format!(
                    "remote range [{run_byte_start}, {run_byte_end}) (expected {expected_run_len} bytes, got {fetched_len} bytes)"
                ),
                expected: desc.index.whole_sha256.clone(),
                actual: sha256_hex(fetched.as_ref()),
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
            verified.push((block_idx, slice.to_vec()));
        }
        for (block_idx, block_bytes) in verified {
            self.cache
                .put(&desc.index.whole_sha256, block_idx, &block_bytes)?;
            blocks.insert(block_idx, block_bytes);
        }
        Ok(())
    }
}

fn assemble_range(
    index: &BlockDigestIndex,
    blocks: &BTreeMap<u64, Vec<u8>>,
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

fn clear_cache_dir(dir: &Path) -> Result<(), LakeStoreError> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            std::fs::remove_dir_all(path)?;
        } else {
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn disk_block_path(
    cache_dir: &Path,
    whole_sha256: &str,
    block_index: u64,
    block_sha256: &str,
) -> PathBuf {
    cache_dir
        .join(whole_sha256)
        .join(format!("{block_index}-{block_sha256}.blk"))
}

fn write_block_atomically(
    cache_dir: &Path,
    whole_sha256: &str,
    block_index: u64,
    block_sha256: &str,
    bytes: &[u8],
) -> Result<(), LakeStoreError> {
    let seg_dir = cache_dir.join(whole_sha256);
    std::fs::create_dir_all(&seg_dir)?;
    let target = seg_dir.join(format!("{block_index}-{block_sha256}.blk"));
    let mut tmp = NamedTempFile::new_in(&seg_dir)?;
    tmp.as_file_mut().write_all(bytes)?;
    tmp.as_file().sync_data()?;
    let _persisted = tmp.persist(&target).map_err(|err| err.error)?;
    Ok(())
}

fn remove_file_best_effort(path: &Path) {
    if let Err(err) = std::fs::remove_file(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::debug!(path = %path.display(), error = %err, "failed to remove cached block");
    }
}
