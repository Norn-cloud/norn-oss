//! Disaggregated object storage abstraction and disposable verified byte cache.
//!
//! Provides a portable async [`DisaggregatedBlobStore`] trait backed by either
//! [`InMemoryBlobStore`] or [`LocalFsBlobStore`], plus a bounded LRU
//! [`DisposableByteCache`] that re-verifies `SHA-256` digests on every read.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use norn_cell::lake_store::manifest::{ReaderPinRegistry, sha256_hex};
use serde::{Deserialize, Serialize};

/// Optimistic concurrency version token returned by [`DisaggregatedBlobStore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectVersion {
    /// Opaque `ETag` identifying a specific object revision for `CAS` updates.
    pub e_tag: String,
}

/// Errors returned by [`DisaggregatedBlobStore`] and [`DisposableByteCache`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlobError {
    /// Target object key does not exist.
    NotFound(String),
    /// Conditional create failed because the key already exists.
    AlreadyExists(String),
    /// Compare-and-swap update failed because the stored `ETag` changed concurrently.
    PreconditionFailed(String),
    /// Object key or path segment failed safety validation.
    InvalidPath {
        /// Rejected path string.
        path: String,
        /// Validation failure reason.
        reason: &'static str,
    },
    /// Storage backend I/O or range failure.
    Io(String),
    /// Internal invariant or digest verification failure.
    Internal(String),
}

impl fmt::Display for BlobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(key) => write!(f, "blob not found: {key}"),
            Self::AlreadyExists(key) => write!(f, "blob already exists: {key}"),
            Self::PreconditionFailed(detail) => {
                write!(f, "blob CAS precondition failed: {detail}")
            }
            Self::InvalidPath { path, reason } => {
                write!(f, "invalid blob path `{path}`: {reason}")
            }
            Self::Io(detail) => write!(f, "blob storage I/O error: {detail}"),
            Self::Internal(detail) => write!(f, "blob internal error: {detail}"),
        }
    }
}

impl std::error::Error for BlobError {}

const OWNER_FILE: &str = ".norn-owner";

#[derive(Debug, Default)]
struct TenantPins(Mutex<BTreeMap<String, Arc<StorageScope>>>);

/// Coordination shared by all services using the same store and prefix.
#[derive(Debug, Default)]
pub struct StorageScope {
    pub(crate) pins: ReaderPinRegistry,
    pub(crate) gate: tokio::sync::RwLock<()>,
    pub(crate) revision: std::sync::atomic::AtomicU64,
}

impl TenantPins {
    fn registry(&self, prefix: &str) -> Arc<StorageScope> {
        Arc::clone(
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(prefix.to_owned())
                .or_default(),
        )
    }

    fn invalidate(&self, key: &str) {
        if let Some(prefix) = key.strip_suffix("/manifest.json") {
            self.registry(prefix)
                .revision
                .fetch_add(1, std::sync::atomic::Ordering::Release);
        }
    }
}

/// Disaggregated object storage contract shared by specialized Rivet actors.
#[async_trait::async_trait]
pub trait DisaggregatedBlobStore: Send + Sync + fmt::Debug {
    /// All services sharing a lake prefix must coordinate readers and GC through this registry.
    fn storage_scope(&self, prefix: &str) -> Arc<StorageScope>;

    /// Publish an immutable object only if `key` does not already exist.
    ///
    /// # Errors
    /// Returns [`BlobError::AlreadyExists`] if `key` already exists,
    /// [`BlobError::InvalidPath`] if `key` fails validation, or [`BlobError::Io`].
    async fn put_create(&self, key: &str, bytes: Vec<u8>) -> Result<ObjectVersion, BlobError>;

    /// Atomically create (`expected == None`) or compare-and-swap update (`expected == Some`)
    /// the object at `key`.
    ///
    /// # Errors
    /// Returns [`BlobError::AlreadyExists`] or [`BlobError::PreconditionFailed`] on `CAS`
    /// conflict, [`BlobError::InvalidPath`] if `key` fails validation, or [`BlobError::Io`].
    async fn put_cas(
        &self,
        key: &str,
        expected: Option<&ObjectVersion>,
        bytes: Vec<u8>,
    ) -> Result<ObjectVersion, BlobError>;

    /// Fetch the complete object payload and current [`ObjectVersion`] at `key`.
    ///
    /// # Errors
    /// Returns [`BlobError::NotFound`] if absent, [`BlobError::InvalidPath`] if invalid,
    /// or [`BlobError::Io`].
    async fn get(&self, key: &str) -> Result<(Vec<u8>, ObjectVersion), BlobError>;

    /// Fetch the exact byte range `[start, end)` from `key`.
    ///
    /// # Errors
    /// Returns [`BlobError::NotFound`] if absent, [`BlobError::InvalidPath`] if invalid,
    /// or [`BlobError::Io`] if the range is inverted or out of bounds.
    async fn get_range(&self, key: &str, start: u64, end: u64) -> Result<Vec<u8>, BlobError>;

    /// Delete the object at `key`, returning whether it existed.
    ///
    /// # Errors
    /// Returns [`BlobError::InvalidPath`] if `key` fails validation, or [`BlobError::Io`].
    async fn delete(&self, key: &str) -> Result<bool, BlobError>;
}

/// Validate a normalized relative blob key with no leading/trailing `/`, empty segments,
/// backslashes, `.` / `..` traversal components, control characters, or non-ASCII bytes.
///
/// # Errors
/// Returns [`BlobError::InvalidPath`] when `key` violates path safety rules.
pub fn validate_blob_key(key: &str) -> Result<(), BlobError> {
    let invalid = |reason: &'static str| BlobError::InvalidPath {
        path: key.to_owned(),
        reason,
    };
    if key.is_empty() {
        return Err(invalid("path must not be empty"));
    }
    if key.starts_with('/') || key.ends_with('/') {
        return Err(invalid("path must not start or end with '/'"));
    }
    if key
        .bytes()
        .any(|b| !b.is_ascii() || b == b'\\' || b.is_ascii_control())
    {
        return Err(invalid(
            "path must contain only printable ASCII without backslashes",
        ));
    }
    for segment in key.split('/') {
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

/// Validate a single safe path segment (`org_id`, `environment_id`, `repo_id`, `segment_id`).
///
/// # Errors
/// Returns [`BlobError::InvalidPath`] if `value` is empty, exceeds 128 bytes, equals `.`, `..`,
/// or `manifest.json`, or contains slashes, backslashes, non-ASCII, or control characters.
pub fn validate_safe_segment(label: &str, value: &str) -> Result<(), BlobError> {
    let invalid = |reason: &'static str| BlobError::InvalidPath {
        path: format!("{label}={value}"),
        reason,
    };
    if value.is_empty() || value.len() > 128 {
        return Err(invalid("segment must be 1..=128 ASCII bytes"));
    }
    if value == "." || value == ".." || value == "manifest.json" {
        return Err(invalid("segment uses reserved name"));
    }
    if value
        .bytes()
        .any(|b| !b.is_ascii() || b == b'/' || b == b'\\' || b.is_ascii_control())
    {
        return Err(invalid("segment contains disallowed characters"));
    }
    Ok(())
}

#[derive(Debug, Default)]
struct InMemoryState {
    objects: BTreeMap<String, (Vec<u8>, ObjectVersion)>,
    next_version: u64,
}

impl InMemoryState {
    fn alloc_version(&mut self) -> ObjectVersion {
        self.next_version = self.next_version.saturating_add(1);
        ObjectVersion {
            e_tag: format!("mem-v{}", self.next_version),
        }
    }
}

/// Lock-safe in-memory [`DisaggregatedBlobStore`] with monotonic `ETag`s and atomic `CAS`.
#[derive(Debug, Default)]
pub struct InMemoryBlobStore {
    inner: Mutex<InMemoryState>,
    pins: TenantPins,
}

impl InMemoryBlobStore {
    /// Count successful creates and replacements, including objects subsequently deleted.
    #[must_use]
    pub fn write_count(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .next_version
    }

    /// Create an empty [`InMemoryBlobStore`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait::async_trait]
impl DisaggregatedBlobStore for InMemoryBlobStore {
    fn storage_scope(&self, prefix: &str) -> Arc<StorageScope> {
        self.pins.registry(prefix)
    }

    async fn put_create(&self, key: &str, bytes: Vec<u8>) -> Result<ObjectVersion, BlobError> {
        validate_blob_key(key)?;
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if state.objects.contains_key(key) {
            return Err(BlobError::AlreadyExists(key.to_owned()));
        }
        self.pins.invalidate(key);
        let version = state.alloc_version();
        state
            .objects
            .insert(key.to_owned(), (bytes, version.clone()));
        Ok(version)
    }

    async fn put_cas(
        &self,
        key: &str,
        expected: Option<&ObjectVersion>,
        bytes: Vec<u8>,
    ) -> Result<ObjectVersion, BlobError> {
        validate_blob_key(key)?;
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(exp) = expected {
            let Some((_, current_ver)) = state.objects.get(key) else {
                return Err(BlobError::PreconditionFailed(format!(
                    "key `{key}` does not exist for expected ETag `{}`",
                    exp.e_tag
                )));
            };
            if current_ver.e_tag != exp.e_tag {
                return Err(BlobError::PreconditionFailed(format!(
                    "key `{key}` expected ETag `{}`, found `{}`",
                    exp.e_tag, current_ver.e_tag
                )));
            }
        } else if state.objects.contains_key(key) {
            return Err(BlobError::AlreadyExists(key.to_owned()));
        }
        self.pins.invalidate(key);
        let version = state.alloc_version();
        state
            .objects
            .insert(key.to_owned(), (bytes, version.clone()));
        Ok(version)
    }

    async fn get(&self, key: &str) -> Result<(Vec<u8>, ObjectVersion), BlobError> {
        validate_blob_key(key)?;
        let state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        state
            .objects
            .get(key)
            .cloned()
            .ok_or_else(|| BlobError::NotFound(key.to_owned()))
    }

    async fn get_range(&self, key: &str, start: u64, end: u64) -> Result<Vec<u8>, BlobError> {
        validate_blob_key(key)?;
        let state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let (bytes, _) = state
            .objects
            .get(key)
            .ok_or_else(|| BlobError::NotFound(key.to_owned()))?;
        slice_verified_range(bytes, start, end)
    }

    async fn delete(&self, key: &str) -> Result<bool, BlobError> {
        validate_blob_key(key)?;
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        self.pins.invalidate(key);
        Ok(state.objects.remove(key).is_some())
    }
}

/// Local filesystem [`DisaggregatedBlobStore`] with atomic temp-file renames, strict root
/// containment, and serialized compare-and-swap updates.
#[derive(Debug)]
pub struct LocalFsBlobStore {
    root: PathBuf,
    write_lock: Mutex<u64>,
    pins: TenantPins,
    _owner: std::fs::File,
}

impl LocalFsBlobStore {
    /// Open or create a [`LocalFsBlobStore`] rooted at `root`.
    ///
    /// # Errors
    /// Returns [`BlobError::Io`] if the directory cannot be opened or is already owned.
    /// Share the open store via `Arc` so all writers and readers use the same locks.
    pub fn open(root: PathBuf) -> Result<Self, BlobError> {
        std::fs::create_dir_all(&root).map_err(|err| BlobError::Io(err.to_string()))?;
        let canonical =
            std::fs::canonicalize(root).map_err(|err| BlobError::Io(err.to_string()))?;
        // The lock file must stay in place across owners. Dropping the handle releases the OS lock.
        let owner = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(canonical.join(OWNER_FILE))
            .map_err(|err| BlobError::Io(err.to_string()))?;
        owner
            .try_lock()
            .map_err(|err| BlobError::Io(format!("cannot own blob root: {err}")))?;
        if canonical
            .join(OWNER_FILE.to_ascii_uppercase())
            .try_exists()
            .map_err(|err| BlobError::Io(err.to_string()))?
        {
            return Err(BlobError::Io(
                "lake root must distinguish case-sensitive paths".to_owned(),
            ));
        }
        Ok(Self {
            _owner: owner,
            pins: TenantPins::default(),
            root: canonical,
            write_lock: Mutex::new(0),
        })
    }

    /// Return the canonical root directory path.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn resolve_path(&self, key: &str) -> Result<PathBuf, BlobError> {
        validate_blob_key(key)?;
        if key
            .split('/')
            .next()
            .is_some_and(|part| part.eq_ignore_ascii_case(OWNER_FILE))
        {
            return Err(BlobError::InvalidPath {
                path: key.to_owned(),
                reason: "reserved store ownership path",
            });
        }
        let mut full = self.root.clone();
        for segment in key.split('/') {
            full.push(segment);
        }
        if !full.starts_with(&self.root) {
            return Err(BlobError::InvalidPath {
                path: key.to_owned(),
                reason: "resolved path escapes store root",
            });
        }
        Ok(full)
    }

    fn write_atomic(target: &Path, seq: u64, bytes: &[u8]) -> Result<ObjectVersion, BlobError> {
        let parent = target
            .parent()
            .ok_or_else(|| BlobError::Io("target path missing parent directory".to_owned()))?;
        std::fs::create_dir_all(parent).map_err(|err| BlobError::Io(err.to_string()))?;
        let pid = std::process::id();
        let tmp_name = format!(".norn-blob-{pid}-{seq}.tmp");
        let tmp_path = parent.join(tmp_name);
        let mut file =
            std::fs::File::create_new(&tmp_path).map_err(|err| BlobError::Io(err.to_string()))?;
        let written = file.write_all(bytes).and_then(|()| file.sync_data());
        drop(file);
        if let Err(err) = written.and_then(|()| std::fs::rename(&tmp_path, target)) {
            let _cleanup = std::fs::remove_file(tmp_path);
            return Err(BlobError::Io(err.to_string()));
        }
        Ok(content_etag(bytes))
    }
}

#[async_trait::async_trait]
impl DisaggregatedBlobStore for LocalFsBlobStore {
    fn storage_scope(&self, prefix: &str) -> Arc<StorageScope> {
        self.pins.registry(prefix)
    }

    async fn put_create(&self, key: &str, bytes: Vec<u8>) -> Result<ObjectVersion, BlobError> {
        let target = self.resolve_path(key)?;
        let mut seq = self
            .write_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if target.exists() {
            return Err(BlobError::AlreadyExists(key.to_owned()));
        }
        *seq = seq.saturating_add(1);
        let version = Self::write_atomic(&target, *seq, &bytes)?;
        self.pins.invalidate(key);
        Ok(version)
    }

    async fn put_cas(
        &self,
        key: &str,
        expected: Option<&ObjectVersion>,
        bytes: Vec<u8>,
    ) -> Result<ObjectVersion, BlobError> {
        let target = self.resolve_path(key)?;
        let mut seq = self
            .write_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(exp) = expected {
            let current_bytes = match std::fs::read(&target) {
                Ok(data) => data,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Err(BlobError::PreconditionFailed(format!(
                        "key `{key}` does not exist for expected ETag `{}`",
                        exp.e_tag
                    )));
                }
                Err(err) => return Err(BlobError::Io(err.to_string())),
            };
            let current_ver = content_etag(&current_bytes);
            if current_ver.e_tag != exp.e_tag {
                return Err(BlobError::PreconditionFailed(format!(
                    "key `{key}` expected ETag `{}`, found `{}`",
                    exp.e_tag, current_ver.e_tag
                )));
            }
        } else if target.exists() {
            return Err(BlobError::AlreadyExists(key.to_owned()));
        }
        *seq = seq.saturating_add(1);
        let version = Self::write_atomic(&target, *seq, &bytes)?;
        self.pins.invalidate(key);
        Ok(version)
    }

    async fn get(&self, key: &str) -> Result<(Vec<u8>, ObjectVersion), BlobError> {
        let target = self.resolve_path(key)?;
        let bytes = match std::fs::read(target) {
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(BlobError::NotFound(key.to_owned()));
            }
            Err(err) => return Err(BlobError::Io(err.to_string())),
        };
        let version = content_etag(&bytes);
        Ok((bytes, version))
    }

    async fn get_range(&self, key: &str, start: u64, end: u64) -> Result<Vec<u8>, BlobError> {
        let path = self.resolve_path(key)?;
        tokio::task::spawn_blocking(move || {
            let io = |err: std::io::Error| BlobError::Io(err.to_string());
            let mut file = std::fs::File::open(&path).map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    BlobError::NotFound(path.display().to_string())
                } else {
                    io(err)
                }
            })?;
            let metadata = file.metadata().map_err(io)?;
            if !metadata.is_file() {
                return Err(BlobError::Io("blob is not a regular file".to_owned()));
            }
            let total = metadata.len();
            if start > end || end > total {
                return Err(BlobError::Io(format!(
                    "byte range [{start}, {end}) out of bounds for {total} bytes"
                )));
            }
            let len = usize::try_from(end.saturating_sub(start))
                .map_err(|err| BlobError::Io(format!("range length overflow: {err}")))?;
            file.seek(SeekFrom::Start(start)).map_err(io)?;
            let mut bytes = vec![0; len];
            file.read_exact(&mut bytes).map_err(io)?;
            Ok(bytes)
        })
        .await
        .map_err(|err| BlobError::Internal(err.to_string()))?
    }

    async fn delete(&self, key: &str) -> Result<bool, BlobError> {
        let target = self.resolve_path(key)?;
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match std::fs::remove_file(target) {
            Ok(()) => {
                self.pins.invalidate(key);
                Ok(true)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(BlobError::Io(err.to_string())),
        }
    }
}

fn content_etag(bytes: &[u8]) -> ObjectVersion {
    ObjectVersion {
        e_tag: format!("sha256:{}", sha256_hex(bytes)),
    }
}

fn slice_verified_range(bytes: &[u8], start: u64, end: u64) -> Result<Vec<u8>, BlobError> {
    let total = u64::try_from(bytes.len())
        .map_err(|_err| BlobError::Internal("object byte length overflows u64".to_owned()))?;
    if start > end || end > total {
        return Err(BlobError::Io(format!(
            "byte range [{start}, {end}) out of bounds for {total} bytes"
        )));
    }
    if start == end {
        return Ok(Vec::new());
    }
    let start_idx = usize::try_from(start)
        .map_err(|_err| BlobError::Internal("range start overflows usize".to_owned()))?;
    let end_idx = usize::try_from(end)
        .map_err(|_err| BlobError::Internal("range end overflows usize".to_owned()))?;
    let slice = bytes
        .get(start_idx..end_idx)
        .ok_or_else(|| BlobError::Io(format!("range [{start}, {end}) out of bounds")))?;
    Ok(slice.to_vec())
}

static BLOB_STORE: OnceLock<Arc<dyn DisaggregatedBlobStore>> = OnceLock::new();

/// Install the process-wide [`DisaggregatedBlobStore`] used by specialized actors.
pub fn install_blob_store(store: Arc<dyn DisaggregatedBlobStore>) {
    let _installed = BLOB_STORE.set(store);
}

/// Return the process-wide [`DisaggregatedBlobStore`], defaulting to a shared [`InMemoryBlobStore`].
#[must_use]
pub fn blob_store() -> Arc<dyn DisaggregatedBlobStore> {
    Arc::clone(BLOB_STORE.get_or_init(|| Arc::new(InMemoryBlobStore::new())))
}

/// Counters tracking [`DisposableByteCache`] hit rate, evictions, and digest rejections.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ByteCacheStats {
    /// Lookups satisfied from the cache after `SHA-256` verification.
    pub hits: u64,
    /// Lookups that missed the cache (including evicted or corrupted entries).
    pub misses: u64,
    /// Entries evicted by `LRU` policy to enforce `max_bytes`.
    pub evictions: u64,
    /// Cached entries evicted because stored bytes failed `SHA-256` verification.
    pub corrupt_rejections: u64,
    /// Total resident payload bytes currently held in the cache.
    pub cached_bytes: u64,
    /// Total resident entry count currently held in the cache.
    pub entry_count: u64,
}

#[derive(Debug)]
struct CachedBytes {
    bytes: Arc<[u8]>,
    size: u64,
    last_access: u64,
}

#[derive(Debug, Default)]
struct ByteCacheInner {
    entries: BTreeMap<String, CachedBytes>,
    lru_order: BTreeMap<u64, String>,
    next_tick: u64,
    stats: ByteCacheStats,
}

impl ByteCacheInner {
    fn tick(&mut self) -> u64 {
        self.next_tick = self.next_tick.saturating_add(1);
        self.next_tick
    }

    fn touch(&mut self, key: &str) {
        let Some(old_tick) = self.entries.get(key).map(|entry| entry.last_access) else {
            return;
        };
        let _removed = self.lru_order.remove(&old_tick);
        let next = self.tick();
        if let Some(entry) = self.entries.get_mut(key) {
            entry.last_access = next;
            let _prev = self.lru_order.insert(next, key.to_owned());
        }
    }

    fn remove_entry(&mut self, key: &str) {
        if let Some(entry) = self.entries.remove(key) {
            let _removed = self.lru_order.remove(&entry.last_access);
            self.stats.cached_bytes = self.stats.cached_bytes.saturating_sub(entry.size);
            self.stats.entry_count = u64::try_from(self.entries.len()).unwrap_or(u64::MAX);
        }
    }

    fn evict_to_fit(&mut self, incoming: u64, max_bytes: u64) {
        while self.stats.cached_bytes.saturating_add(incoming) > max_bytes {
            let Some((_tick, victim_key)) = self.lru_order.pop_first() else {
                break;
            };
            if let Some(victim) = self.entries.remove(&victim_key) {
                self.stats.cached_bytes = self.stats.cached_bytes.saturating_sub(victim.size);
                self.stats.evictions = self.stats.evictions.saturating_add(1);
                self.stats.entry_count = u64::try_from(self.entries.len()).unwrap_or(u64::MAX);
            }
        }
    }
}

/// Bounded memory-backed `LRU` cache that verifies `SHA-256` on every [`Self::get_verified`].
#[derive(Debug)]
pub struct DisposableByteCache {
    max_bytes: u64,
    inner: Mutex<ByteCacheInner>,
}

impl DisposableByteCache {
    /// Construct a bounded [`DisposableByteCache`] holding at most `max_bytes`.
    #[must_use]
    pub fn new(max_bytes: u64) -> Self {
        Self {
            max_bytes,
            inner: Mutex::new(ByteCacheInner::default()),
        }
    }

    /// Return the configured maximum resident byte capacity.
    #[must_use]
    pub const fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Return a snapshot of current cache telemetry counters.
    #[must_use]
    pub fn stats(&self) -> ByteCacheStats {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.stats
    }

    /// Look up `key` and verify its `SHA-256` digest matches `expected_sha256`.
    ///
    /// Corrupt entries are evicted immediately and counted as misses.
    #[must_use]
    pub fn get_verified(&self, key: &str, expected_sha256: &str) -> Option<Vec<u8>> {
        self.shared_verified(key, expected_sha256)
            .map(|bytes| bytes.to_vec())
    }

    pub(crate) fn shared_verified(&self, key: &str, expected_sha256: &str) -> Option<Arc<[u8]>> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(bytes) = inner.entries.get(key).map(|entry| Arc::clone(&entry.bytes)) else {
            inner.stats.misses = inner.stats.misses.saturating_add(1);
            return None;
        };
        if sha256_hex(&bytes) != expected_sha256 {
            inner.remove_entry(key);
            inner.stats.corrupt_rejections = inner.stats.corrupt_rejections.saturating_add(1);
            inner.stats.misses = inner.stats.misses.saturating_add(1);
            return None;
        }
        inner.touch(key);
        inner.stats.hits = inner.stats.hits.saturating_add(1);
        Some(bytes)
    }

    /// Verify `bytes` against `expected_sha256` before inserting into the cache.
    ///
    /// # Errors
    /// Returns [`BlobError::Internal`] if the digest of `bytes` does not match `expected_sha256`.
    pub fn put_verified(
        &self,
        key: &str,
        expected_sha256: &str,
        bytes: &[u8],
    ) -> Result<(), BlobError> {
        let actual = sha256_hex(bytes);
        if actual != expected_sha256 {
            return Err(BlobError::Internal(format!(
                "cache insert digest mismatch for `{key}`: expected `{expected_sha256}`, got `{actual}`"
            )));
        }
        self.put(key, bytes);
        Ok(())
    }

    /// Insert `bytes` under `key`, evicting `LRU` entries as needed to stay within `max_bytes`.
    pub fn put(&self, key: &str, bytes: &[u8]) {
        let Ok(size) = u64::try_from(bytes.len()) else {
            return;
        };
        if self.max_bytes == 0 || size > self.max_bytes {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.remove_entry(key);
        inner.evict_to_fit(size, self.max_bytes);
        let tick = inner.tick();
        inner.entries.insert(
            key.to_owned(),
            CachedBytes {
                bytes: Arc::from(bytes),
                size,
                last_access: tick,
            },
        );
        let _prev = inner.lru_order.insert(tick, key.to_owned());
        inner.stats.cached_bytes = inner.stats.cached_bytes.saturating_add(size);
        inner.stats.entry_count = u64::try_from(inner.entries.len()).unwrap_or(u64::MAX);
    }

    /// Evict all cached entries to simulate or perform a cold restart.
    pub fn wipe(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.entries.clear();
        inner.lru_order.clear();
        inner.stats.cached_bytes = 0;
        inner.stats.entry_count = 0;
    }

    /// Remove a single cached entry if present.
    pub fn remove(&self, key: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.remove_entry(key);
    }
}

pub(crate) fn parse_tenant_actor_key(
    key: &rivetkit::ActorKey,
) -> Result<norn_api::scope::CellScope, String> {
    let parts = collect_actor_key_parts(key)?;
    let (org_id, environment_id) = match parts.as_slice() {
        [combined] => {
            let mut split = combined.split('/');
            let Some(org) = split.next() else {
                return Err("actor key missing org_id".to_owned());
            };
            let Some(env) = split.next() else {
                return Err("actor key missing environment_id".to_owned());
            };
            if split.next().is_some() {
                return Err(format!(
                    "unexpected extra segments in actor key `{combined}`"
                ));
            }
            (org.to_owned(), env.to_owned())
        }
        [org, env] => (org.clone(), env.clone()),
        _ => return Err("actor key must have format `{org}/{env}`".to_owned()),
    };
    validate_safe_segment("org_id", &org_id).map_err(|err| err.to_string())?;
    validate_safe_segment("environment_id", &environment_id).map_err(|err| err.to_string())?;
    Ok(norn_api::scope::CellScope {
        org_id,
        environment_id,
    })
}

pub(crate) fn parse_repo_actor_key(
    key: &rivetkit::ActorKey,
) -> Result<(norn_api::scope::CellScope, String), String> {
    let parts = collect_actor_key_parts(key)?;
    let (org_id, environment_id, repo_id) = match parts.as_slice() {
        [combined] => {
            let mut split = combined.split('/');
            let Some(org) = split.next() else {
                return Err("git actor key missing org_id".to_owned());
            };
            let Some(env) = split.next() else {
                return Err("git actor key missing environment_id".to_owned());
            };
            let Some(repo) = split.next() else {
                return Err("git actor key missing repo_id".to_owned());
            };
            if split.next().is_some() {
                return Err(format!(
                    "unexpected extra segments in git actor key `{combined}`"
                ));
            }
            (org.to_owned(), env.to_owned(), repo.to_owned())
        }
        [org, env, repo] => (org.clone(), env.clone(), repo.clone()),
        _ => return Err("git actor key must have format `{org}/{env}/{repo}`".to_owned()),
    };
    validate_safe_segment("org_id", &org_id).map_err(|err| err.to_string())?;
    validate_safe_segment("environment_id", &environment_id).map_err(|err| err.to_string())?;
    validate_safe_segment("repo_id", &repo_id).map_err(|err| err.to_string())?;
    Ok((
        norn_api::scope::CellScope {
            org_id,
            environment_id,
        },
        repo_id,
    ))
}

fn collect_actor_key_parts(key: &rivetkit::ActorKey) -> Result<Vec<String>, String> {
    let mut parts = Vec::with_capacity(key.len());
    for segment in key {
        match segment {
            rivetkit::ActorKeySegment::String(value) => parts.push(value.clone()),
            rivetkit::ActorKeySegment::Number(_) => {
                return Err("numeric actor key segments are not supported".to_owned());
            }
        }
    }
    Ok(parts)
}

pub(crate) fn json_rivet_response(status: u16, body: String) -> rivetkit::Response {
    let headers = std::collections::HashMap::from([(
        "content-type".to_owned(),
        "application/json".to_owned(),
    )]);
    rivetkit::Response::from_parts(status, headers, body.into_bytes())
        .unwrap_or_else(|_err| rivetkit::Response::new(Vec::new()))
}

pub(crate) fn json_refusal_rivet_response(
    status: u16,
    code: &str,
    message: &str,
) -> rivetkit::Response {
    let retryable = status >= 500;
    let body = serde_json::json!({
        "format": "norn/refusal@2",
        "code": code,
        "message": message,
        "explanation": message,
        "retryable": retryable,
    })
    .to_string();
    json_rivet_response(status, body)
}

pub(crate) async fn collect_body(
    req: &mut rivetkit::Request,
    limit: usize,
) -> Option<rivetkit::Response> {
    if req.body().len() > limit {
        return Some(json_refusal_rivet_response(
            413,
            "request.too_large",
            &format!("submissions are at most {limit} bytes"),
        ));
    }
    if let Some(mut stream) = req.take_body_stream() {
        loop {
            match stream.recv().await {
                Ok(Some(chunk)) if chunk.len() <= limit.saturating_sub(req.body().len()) => {
                    req.body_mut().extend_from_slice(&chunk);
                }
                Ok(Some(_)) => {
                    return Some(json_refusal_rivet_response(
                        413,
                        "request.too_large",
                        &format!("submissions are at most {limit} bytes"),
                    ));
                }
                Ok(None) => break,
                Err(_) => {
                    return Some(json_refusal_rivet_response(
                        400,
                        "request.interrupted",
                        "the request body was interrupted",
                    ));
                }
            }
        }
    }
    None
}
