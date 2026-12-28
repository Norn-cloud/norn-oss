use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use norn_cell::lake_store::manifest::{ReaderPinRegistry, sha256_hex};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct ObjectVersion`"]
pub struct ObjectVersion {
    #[doc = "`pub e_tag: String`"]
    pub e_tag: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[doc = "`pub enum BlobError`"]
pub enum BlobError {
    #[doc = "`NotFound(String)`"]
    NotFound(String),
    #[doc = "`AlreadyExists(String)`"]
    AlreadyExists(String),
    #[doc = "`PreconditionFailed(String)`"]
    PreconditionFailed(String),
    #[doc = "`InvalidPath`"]
    InvalidPath {
        #[doc = "`path: String`"]
        path: String,
        #[doc = "`reason: &'static str`"]
        reason: &'static str,
    },
    #[doc = "`Io(String)`"]
    Io(String),
    #[doc = "`Internal(String)`"]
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

pub(crate) const OWNER_FILE: &str = ".norn-owner";

#[derive(Debug, Default)]
struct TenantPins(Mutex<BTreeMap<String, Arc<StorageScope>>>);

#[derive(Debug, Default)]
#[doc = "`pub struct StorageScope`"]
pub struct StorageScope {
    pub(crate) pins: ReaderPinRegistry,
    pub(crate) gate: tokio::sync::RwLock<()>,
    pub(crate) reclaimed_before: std::sync::atomic::AtomicU64,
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

#[async_trait::async_trait]
#[doc = "`pub trait DisaggregatedBlobStore: Send + Sync + fmt::Debug`"]
pub trait DisaggregatedBlobStore: Send + Sync + fmt::Debug {
    #[doc = "`fn storage_scope(&self, prefix: &str) -> Arc<StorageScope>`"]
    fn storage_scope(&self, prefix: &str) -> Arc<StorageScope>;

    #[doc = "`async fn put_create(&self, key: &str, bytes: Vec<u8>) -> Result<ObjectVersion, BlobError>`\n\n# Errors\n\n`Result<ObjectVersion, BlobError>`"]
    async fn put_create(&self, key: &str, bytes: Vec<u8>) -> Result<ObjectVersion, BlobError>;

    #[doc = "`async fn put_cas(&self, key: &str, expected: Option<&ObjectVersion>, bytes: Vec<u8>) -> Result<ObjectVersion, BlobError>`\n\n# Errors\n\n`Result<ObjectVersion, BlobError>`"]
    async fn put_cas(
        &self,
        key: &str,
        expected: Option<&ObjectVersion>,
        bytes: Vec<u8>,
    ) -> Result<ObjectVersion, BlobError>;

    #[doc = "`async fn get(&self, key: &str) -> Result<(Vec<u8>, ObjectVersion), BlobError>`\n\n# Errors\n\n`Result<(Vec<u8>, ObjectVersion), BlobError>`"]
    async fn get(&self, key: &str) -> Result<(Vec<u8>, ObjectVersion), BlobError>;

    #[doc = "`async fn get_range(&self, key: &str, start: u64, end: u64) -> Result<Vec<u8>, BlobError>`\n\n# Errors\n\n`Result<Vec<u8>, BlobError>`"]
    async fn get_range(&self, key: &str, start: u64, end: u64) -> Result<Vec<u8>, BlobError>;

    #[doc = "`async fn delete(&self, key: &str) -> Result<bool, BlobError>`\n\n# Errors\n\n`Result<bool, BlobError>`"]
    async fn delete(&self, key: &str) -> Result<bool, BlobError>;
}

#[doc = "`pub fn validate_blob_key(key: &str) -> Result<(), BlobError>`\n\n# Errors\n\n`Result<(), BlobError>`"]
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

#[doc = "`pub fn validate_safe_segment(label: &str, value: &str) -> Result<(), BlobError>`\n\n# Errors\n\n`Result<(), BlobError>`"]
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

#[derive(Debug, Default)]
#[doc = "`pub struct InMemoryBlobStore`"]
pub struct InMemoryBlobStore {
    inner: Mutex<InMemoryState>,
    pins: TenantPins,
}

impl InMemoryBlobStore {
    #[must_use]
    #[doc = "`pub fn write_count(&self) -> u64`"]
    pub fn write_count(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .next_version
    }

    #[must_use]
    #[doc = "`pub fn new() -> Self`"]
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

#[derive(Debug, Clone)]
#[doc = "`pub struct LocalFsBlobStore`"]
pub struct LocalFsBlobStore {
    root: PathBuf,
    write_lock: Arc<Mutex<u64>>,
    pins: Arc<TenantPins>,
    _owner: Arc<std::fs::File>,
}

impl LocalFsBlobStore {
    #[doc = "`pub fn open(root: PathBuf) -> Result<Self, BlobError>`\n\n# Errors\n\n`Result<Self, BlobError>`"]
    pub fn open(root: PathBuf) -> Result<Self, BlobError> {
        std::fs::create_dir_all(&root).map_err(|err| BlobError::Io(err.to_string()))?;
        let canonical =
            std::fs::canonicalize(root).map_err(|err| BlobError::Io(err.to_string()))?;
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
            _owner: Arc::new(owner),
            pins: Arc::default(),
            root: canonical,
            write_lock: Arc::default(),
        })
    }

    #[must_use]
    #[doc = "`pub fn root(&self) -> &Path`"]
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
        let written = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        if let Err(err) = written.and_then(|()| std::fs::rename(&tmp_path, target)) {
            let _cleanup = std::fs::remove_file(tmp_path);
            return Err(BlobError::Io(err.to_string()));
        }
        sync_parents(parent)?;
        Ok(content_etag(bytes))
    }
}

#[async_trait::async_trait]
impl DisaggregatedBlobStore for LocalFsBlobStore {
    fn storage_scope(&self, prefix: &str) -> Arc<StorageScope> {
        self.pins.registry(prefix)
    }

    async fn put_create(&self, key: &str, bytes: Vec<u8>) -> Result<ObjectVersion, BlobError> {
        self.put_cas(key, None, bytes).await
    }

    async fn put_cas(
        &self,
        key: &str,
        expected: Option<&ObjectVersion>,
        bytes: Vec<u8>,
    ) -> Result<ObjectVersion, BlobError> {
        let store = self.clone();
        let owned = key.to_owned();
        let expected = expected.cloned();
        tokio::task::spawn_blocking(move || {
            let key = owned.as_str();
            let target = store.resolve_path(key)?;
            let mut seq = store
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
            let version = Self::write_atomic(&target, *seq, &bytes);
            store.pins.invalidate(key);
            version
        })
        .await
        .map_err(|err| BlobError::Internal(err.to_string()))?
    }

    async fn get(&self, key: &str) -> Result<(Vec<u8>, ObjectVersion), BlobError> {
        let store = self.clone();
        let owned = key.to_owned();

        tokio::task::spawn_blocking(move || {
            let key = owned.as_str();
            let target = store.resolve_path(key)?;
            let bytes = match std::fs::read(target) {
                Ok(data) => data,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Err(BlobError::NotFound(key.to_owned()));
                }
                Err(err) => return Err(BlobError::Io(err.to_string())),
            };
            let version = content_etag(&bytes);
            Ok((bytes, version))
        })
        .await
        .map_err(|err| BlobError::Internal(err.to_string()))?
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
        let store = self.clone();
        let owned = key.to_owned();

        tokio::task::spawn_blocking(move || {
            let key = owned.as_str();
            let target = store.resolve_path(key)?;
            let _guard = store
                .write_lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match std::fs::remove_file(&target) {
                Ok(()) => {
                    store.pins.invalidate(key);
                    if let Some(parent) = target.parent() {
                        sync_parents(parent)?;
                    }
                    Ok(true)
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(err) => Err(BlobError::Io(err.to_string())),
            }
        })
        .await
        .map_err(|err| BlobError::Internal(err.to_string()))?
    }
}

fn sync_parents(parent: &Path) -> Result<(), BlobError> {
    for dir in parent.ancestors() {
        std::fs::File::open(dir)
            .and_then(|file| file.sync_all())
            .map_err(|err| BlobError::Io(err.to_string()))?;
    }
    Ok(())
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

#[doc = "`pub fn install_blob_store(store: Arc<dyn DisaggregatedBlobStore>) -> Result<(), BlobError>`\n\n# Errors\n\n`Result<(), BlobError>`"]
pub fn install_blob_store(store: Arc<dyn DisaggregatedBlobStore>) -> Result<(), BlobError> {
    BLOB_STORE
        .set(store)
        .map_err(|_existing| BlobError::Internal("blob store already selected".to_owned()))
}

#[doc = "`pub fn blob_store() -> Result<Arc<dyn DisaggregatedBlobStore>, BlobError>`\n\n# Errors\n\n`Result<Arc<dyn DisaggregatedBlobStore>, BlobError>`"]
pub fn blob_store() -> Result<Arc<dyn DisaggregatedBlobStore>, BlobError> {
    BLOB_STORE
        .get()
        .cloned()
        .ok_or_else(|| BlobError::Internal("blob store unavailable".to_owned()))
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct ByteCacheStats`"]
pub struct ByteCacheStats {
    #[doc = "`pub hits: u64`"]
    pub hits: u64,
    #[doc = "`pub misses: u64`"]
    pub misses: u64,
    #[doc = "`pub evictions: u64`"]
    pub evictions: u64,
    #[doc = "`pub corrupt_rejections: u64`"]
    pub corrupt_rejections: u64,
    #[doc = "`pub cached_bytes: u64`"]
    pub cached_bytes: u64,
    #[doc = "`pub entry_count: u64`"]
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

#[derive(Debug)]
#[doc = "`pub struct DisposableByteCache`"]
pub struct DisposableByteCache {
    max_bytes: u64,
    inner: Mutex<ByteCacheInner>,
}

impl DisposableByteCache {
    #[must_use]
    #[doc = "`pub fn new(max_bytes: u64) -> Self`"]
    pub fn new(max_bytes: u64) -> Self {
        Self {
            max_bytes,
            inner: Mutex::new(ByteCacheInner::default()),
        }
    }

    #[must_use]
    #[doc = "`pub const fn max_bytes(&self) -> u64`"]
    pub const fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    #[must_use]
    #[doc = "`pub fn stats(&self) -> ByteCacheStats`"]
    pub fn stats(&self) -> ByteCacheStats {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.stats
    }

    #[must_use]
    #[doc = "`pub fn get_verified(&self, key: &str, expected_sha256: &str) -> Option<Vec<u8>>`"]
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

    #[doc = "`pub fn put_verified(&self, key: &str, expected_sha256: &str, bytes: &[u8]) -> Result<(), BlobError>`\n\n# Errors\n\n`Result<(), BlobError>`"]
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

    #[doc = "`pub fn put(&self, key: &str, bytes: &[u8])`"]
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

    #[doc = "`pub fn wipe(&self)`"]
    pub fn wipe(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.entries.clear();
        inner.lru_order.clear();
        inner.stats.cached_bytes = 0;
        inner.stats.entry_count = 0;
    }

    #[doc = "`pub fn remove(&self, key: &str)`"]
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

pub(crate) fn refusal_body(status: http::StatusCode, code: &str, message: &str) -> String {
    let mut refusal = norn_api::refusal::Refusal::new(status, code, message, message);
    refusal.retryable = status.is_server_error();
    norn_api::HttpResponse::refusal(&refusal).body
}

pub(crate) fn json_refusal_rivet_response(
    status: u16,
    code: &str,
    message: &str,
) -> rivetkit::Response {
    let named =
        http::StatusCode::from_u16(status).unwrap_or(http::StatusCode::INTERNAL_SERVER_ERROR);
    json_rivet_response(status, refusal_body(named, code, message))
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

pub(crate) async fn plan_cleanup(
    store: &dyn DisaggregatedBlobStore,
    manifest: &str,
    paths: &[String],
) -> Result<(), BlobError> {
    if !paths.is_empty() {
        let bytes = norn_canonical::canonical_json_of(paths)
            .map_err(|err| BlobError::Internal(err.to_string()))?;
        store
            .put_create(&format!("pending/{manifest}"), bytes)
            .await?;
    }
    Ok(())
}

pub(crate) async fn finish_cleanup(
    store: &dyn DisaggregatedBlobStore,
    manifest: &str,
    live: &std::collections::BTreeSet<String>,
) -> Result<(), BlobError> {
    let key = format!("pending/{manifest}");
    let bytes = match store.get(&key).await {
        Ok((bytes, _)) => bytes,
        Err(BlobError::NotFound(_)) => return Ok(()),
        Err(
            err @ (BlobError::AlreadyExists(_)
            | BlobError::PreconditionFailed(_)
            | BlobError::Io(_)
            | BlobError::InvalidPath { .. }
            | BlobError::Internal(_)),
        ) => return Err(err),
    };
    let prefix = manifest
        .strip_suffix("manifest.json")
        .ok_or_else(|| BlobError::Internal("invalid manifest path".to_owned()))?;
    let paths: Vec<String> =
        serde_json::from_slice(&bytes).map_err(|err| BlobError::Internal(err.to_string()))?;
    for path in paths {
        validate_blob_key(&path)?;
        if path == manifest || !path.starts_with(prefix) {
            return Err(BlobError::Internal("invalid cleanup path".to_owned()));
        }
        if !live.contains(&path) {
            store.delete(&path).await?;
        }
    }
    store.delete(&key).await?;
    Ok(())
}
