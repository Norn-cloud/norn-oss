use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use norn_cell::lake_store::manifest::{ReaderPinRegistry, StreamingSha256, sha256_hex};
use norn_cell::search::Ready;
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
#[doc = "`pub trait BlobUpload: Send`"]
pub trait BlobUpload: Send {
    #[doc = "`async fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), BlobError>`\n\n# Errors\n\n`Result<(), BlobError>`"]
    async fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), BlobError>;

    #[doc = "`async fn finish(self: Box<Self>) -> Result<ObjectVersion, BlobError>`\n\n# Errors\n\n`Result<ObjectVersion, BlobError>`"]
    async fn finish(self: Box<Self>) -> Result<ObjectVersion, BlobError>;

    #[doc = "`async fn abort(self: Box<Self>) -> Result<(), BlobError>`\n\n# Errors\n\n`Result<(), BlobError>`"]
    async fn abort(self: Box<Self>) -> Result<(), BlobError>;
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

    #[doc = "`async fn len(&self, key: &str) -> Result<u64, BlobError>`\n\n# Errors\n\n`Result<u64, BlobError>`"]
    async fn len(&self, key: &str) -> Result<u64, BlobError> {
        Err(BlobError::Internal(format!(
            "metadata-only length is unsupported for `{key}`"
        )))
    }

    #[doc = "`async fn begin_upload(&self, key: &str) -> Result<Box<dyn BlobUpload>, BlobError>`\n\n# Errors\n\n`Result<Box<dyn BlobUpload>, BlobError>`"]
    async fn begin_upload(&self, key: &str) -> Result<Box<dyn BlobUpload>, BlobError> {
        Err(BlobError::Internal(format!(
            "streaming upload is unsupported for `{key}`"
        )))
    }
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
    inner: Arc<Mutex<InMemoryState>>,
    pins: Arc<TenantPins>,
}

struct InMemoryBlobUpload {
    inner: Arc<Mutex<InMemoryState>>,
    pins: Arc<TenantPins>,
    key: String,
    buffer: Vec<u8>,
}

#[async_trait::async_trait]
impl BlobUpload for InMemoryBlobUpload {
    async fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), BlobError> {
        self.buffer.extend_from_slice(chunk);
        Ok(())
    }

    async fn finish(self: Box<Self>) -> Result<ObjectVersion, BlobError> {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if state.objects.contains_key(&self.key) {
            return Err(BlobError::AlreadyExists(self.key));
        }
        self.pins.invalidate(&self.key);
        let version = state.alloc_version();
        state
            .objects
            .insert(self.key, (self.buffer, version.clone()));
        Ok(version)
    }

    async fn abort(mut self: Box<Self>) -> Result<(), BlobError> {
        self.buffer.clear();
        Ok(())
    }
}

impl InMemoryBlobStore {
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

    async fn len(&self, key: &str) -> Result<u64, BlobError> {
        validate_blob_key(key)?;
        let state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let (bytes, _) = state
            .objects
            .get(key)
            .ok_or_else(|| BlobError::NotFound(key.to_owned()))?;
        u64::try_from(bytes.len())
            .map_err(|_err| BlobError::Internal("object byte length overflows u64".to_owned()))
    }

    async fn begin_upload(&self, key: &str) -> Result<Box<dyn BlobUpload>, BlobError> {
        validate_blob_key(key)?;
        {
            let state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if state.objects.contains_key(key) {
                return Err(BlobError::AlreadyExists(key.to_owned()));
            }
        }
        Ok(Box::new(InMemoryBlobUpload {
            inner: Arc::clone(&self.inner),
            pins: Arc::clone(&self.pins),
            key: key.to_owned(),
            buffer: Vec::new(),
        }))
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
        sweep_stale_temp_files(&canonical)?;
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
        for part in key.split('/') {
            if crate::blob_upload_core::is_reserved_temp_name(part) {
                return Err(BlobError::InvalidPath {
                    path: key.to_owned(),
                    reason: "reserved temporary upload path",
                });
            }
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

    fn write_atomic(
        target: &Path,
        seq: u64,
        bytes: &[u8],
        rollback_on_sync_err: bool,
    ) -> Result<ObjectVersion, BlobError> {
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
        if let Err(err) = sync_parents(parent) {
            rollback_created_blob(target, rollback_on_sync_err);
            return Err(err);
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
            let is_create = expected.is_none();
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
            let version = Self::write_atomic(&target, *seq, &bytes, is_create);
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

    async fn len(&self, key: &str) -> Result<u64, BlobError> {
        let path = self.resolve_path(key)?;
        let owned = key.to_owned();
        tokio::task::spawn_blocking(move || {
            let metadata = std::fs::metadata(&path).map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    BlobError::NotFound(owned)
                } else {
                    BlobError::Io(err.to_string())
                }
            })?;
            if !metadata.is_file() {
                return Err(BlobError::Io("blob is not a regular file".to_owned()));
            }
            Ok(metadata.len())
        })
        .await
        .map_err(|err| BlobError::Internal(err.to_string()))?
    }

    async fn begin_upload(&self, key: &str) -> Result<Box<dyn BlobUpload>, BlobError> {
        let store = self.clone();
        let owned = key.to_owned();
        let (target, temp) = tokio::task::spawn_blocking(move || {
            let target = store.resolve_path(&owned)?;
            let parent = target
                .parent()
                .ok_or_else(|| BlobError::Io("target path missing parent directory".to_owned()))?;
            let seq = {
                let mut guard = store
                    .write_lock
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if target.exists() {
                    return Err(BlobError::AlreadyExists(owned));
                }
                *guard = guard.saturating_add(1);
                *guard
            };
            std::fs::create_dir_all(parent).map_err(|err| BlobError::Io(err.to_string()))?;
            let pid = std::process::id();
            let tmp_path = parent.join(format!(".norn-upload-{pid}-{seq}.tmp"));
            let file = std::fs::File::create_new(&tmp_path)
                .map_err(|err| BlobError::Io(err.to_string()))?;
            Ok((
                target,
                TempUploadFile {
                    path: tmp_path,
                    file: Some(file),
                    armed: true,
                    _owner: Arc::clone(&store._owner),
                },
            ))
        })
        .await
        .map_err(|err| BlobError::Internal(err.to_string()))??;
        Ok(Box::new(LocalFsBlobUpload {
            temp,
            store: self.clone(),
            key: key.to_owned(),
            target,
            hasher: StreamingSha256::new(),
            poisoned: false,
        }))
    }
}

fn rollback_created_blob(target: &Path, created: bool) {
    if !crate::blob_upload_core::may_rollback_created(created) {
        return;
    }
    let _cleanup = std::fs::remove_file(target);
}

fn remove_staged_temp_file(path: &Path, armed: bool) -> Result<(), BlobError> {
    if !crate::blob_upload_core::may_remove_temp(armed) {
        return Ok(());
    }
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(BlobError::Io(err.to_string())),
    }
}

fn sweep_stale_temp_files(root: &Path) -> Result<(), BlobError> {
    let mut dirs = Vec::new();
    for prefix in ["lake", "search", "pending"] {
        let candidate = root.join(prefix);
        match std::fs::symlink_metadata(&candidate) {
            Ok(meta) if meta.is_dir() => dirs.push(candidate),
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(BlobError::Io(err.to_string())),
        }
    }
    while let Some(dir) = dirs.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|err| BlobError::Io(err.to_string()))?;
        for entry in entries {
            let entry = entry.map_err(|err| BlobError::Io(err.to_string()))?;
            let file_type = entry
                .file_type()
                .map_err(|err| BlobError::Io(err.to_string()))?;
            let path = entry.path();
            if file_type.is_dir() {
                dirs.push(path);
            } else if file_type.is_file()
                && let Some(name) = entry.file_name().to_str()
                && crate::blob_upload_core::is_reserved_temp_name(name)
            {
                std::fs::remove_file(&path).map_err(|err| BlobError::Io(err.to_string()))?;
            }
        }
    }
    Ok(())
}

struct TempUploadFile {
    path: PathBuf,
    file: Option<std::fs::File>,
    armed: bool,
    _owner: Arc<std::fs::File>,
}

impl Drop for TempUploadFile {
    fn drop(&mut self) {
        let armed = self.armed;
        self.armed = false;
        self.file = None;
        let _cleanup = remove_staged_temp_file(&self.path, armed);
    }
}

struct LocalFsBlobUpload {
    temp: TempUploadFile,
    store: LocalFsBlobStore,
    key: String,
    target: PathBuf,
    hasher: StreamingSha256,
    poisoned: bool,
}

#[async_trait::async_trait]
impl BlobUpload for LocalFsBlobUpload {
    async fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), BlobError> {
        if !crate::blob_upload_core::may_write_chunk(
            self.poisoned,
            self.temp.file.is_some(),
            chunk.len(),
        ) {
            if self.poisoned {
                return Err(BlobError::Io(
                    "upload stream poisoned after prior write error".to_owned(),
                ));
            }
            if chunk.is_empty() {
                return Ok(());
            }
            return Err(BlobError::Internal(
                "upload stream already closed".to_owned(),
            ));
        }
        let mut file = self
            .temp
            .file
            .take()
            .ok_or_else(|| BlobError::Internal("upload stream already closed".to_owned()))?;
        let owned = chunk.to_vec();
        let outcome = tokio::task::spawn_blocking(move || {
            let result = file.write_all(&owned);
            (file, result)
        })
        .await;
        match outcome {
            Ok((file, Ok(()))) => {
                self.temp.file = Some(file);
                self.hasher.update(chunk);
                Ok(())
            }
            Ok((_file, Err(err))) => {
                self.poisoned = true;
                Err(BlobError::Io(err.to_string()))
            }
            Err(err) => {
                self.poisoned = true;
                Err(BlobError::Internal(err.to_string()))
            }
        }
    }

    async fn finish(mut self: Box<Self>) -> Result<ObjectVersion, BlobError> {
        let poisoned = self.poisoned;
        if !crate::blob_upload_core::may_sync_upload(poisoned, self.temp.file.is_some()) {
            if poisoned {
                return Err(BlobError::Io(
                    "upload stream poisoned after prior write error".to_owned(),
                ));
            }
            return Err(BlobError::Internal(
                "upload stream already closed".to_owned(),
            ));
        }
        let file = self
            .temp
            .file
            .take()
            .ok_or_else(|| BlobError::Internal("upload stream already closed".to_owned()))?;
        let tmp_path = self.temp.path.clone();
        self.temp.armed = false;
        let store = self.store.clone();
        let owner = Arc::clone(&store._owner);
        let key = self.key.clone();
        let target = self.target.clone();
        let hasher = std::mem::take(&mut self.hasher);
        tokio::task::spawn_blocking(move || {
            let mut guard = TempUploadFile {
                path: tmp_path,
                file: Some(file),
                armed: true,
                _owner: owner,
            };
            let handle = guard
                .file
                .take()
                .ok_or_else(|| BlobError::Internal("missing temp upload handle".to_owned()))?;
            let sync_result = handle.sync_all();
            drop(handle);
            sync_result.map_err(|err| BlobError::Io(err.to_string()))?;
            let _lock = store
                .write_lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if !crate::blob_upload_core::may_publish_temp(poisoned, target.exists()) {
                return Err(BlobError::AlreadyExists(key));
            }
            std::fs::rename(&guard.path, &target).map_err(|err| BlobError::Io(err.to_string()))?;
            guard.armed = false;
            if let Some(parent) = target.parent()
                && let Err(err) = sync_parents(parent)
            {
                rollback_created_blob(&target, true);
                return Err(err);
            }
            store.pins.invalidate(&key);
            Ok(ObjectVersion {
                e_tag: format!("sha256:{}", hasher.finish_hex()),
            })
        })
        .await
        .map_err(|err| BlobError::Internal(err.to_string()))?
    }

    async fn abort(mut self: Box<Self>) -> Result<(), BlobError> {
        self.temp.file = None;
        let tmp_path = self.temp.path.clone();
        let armed = self.temp.armed;
        self.temp.armed = false;
        let owner = Arc::clone(&self.store._owner);
        tokio::task::spawn_blocking(move || {
            let result = remove_staged_temp_file(&tmp_path, armed);
            drop(owner);
            result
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

const PROCESS_BYTES: u64 = 201_326_592;
const TENANT_BYTES: u64 = 67_108_864;
const ENTRY_OVERHEAD: u64 = 256;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct ActorScope {
    namespace: &'static str,
    sub_scope: String,
    backend: usize,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct BlockKey {
    object: Box<str>,
    range: Option<(u64, u64)>,
    digest: Box<str>,
}

impl BlockKey {
    pub(crate) fn range(object: &str, start: u64, end: u64, digest: &str) -> Self {
        Self {
            object: object.into(),
            range: Some((start, end)),
            digest: digest.into(),
        }
    }

    pub(crate) fn whole(object: &str, digest: &str) -> Self {
        Self {
            object: object.into(),
            range: None,
            digest: digest.into(),
        }
    }

    pub(crate) fn part(object: &str, digest: &str, part: &str) -> Self {
        Self {
            object: object.into(),
            range: None,
            digest: format!("{digest}:{part}").into(),
        }
    }
}

#[derive(Clone)]
enum Held {
    Bytes(Arc<[u8]>),
    Ready(Ready),
}

struct CachedBytes {
    held: Held,
    size: u64,
    last_access: u64,
}

#[derive(Default)]
struct ByteCacheInner {
    views: usize,
    hits: Arc<AtomicU64>,
    entries: BTreeMap<Arc<BlockKey>, CachedBytes>,
    lru: BTreeMap<u64, Arc<BlockKey>>,
    stats: ByteCacheStats,
}

impl ByteCacheInner {
    fn remove(&mut self, key: &BlockKey, retired: &mut Vec<Held>) {
        if let Some(entry) = self.entries.remove(key) {
            retired.push(entry.held);
            self.lru.remove(&entry.last_access);
            self.stats.cached_bytes = self.stats.cached_bytes.saturating_sub(entry.size);
            self.stats.entry_count = self.stats.entry_count.saturating_sub(1);
        }
    }

    fn evict(&mut self, retired: &mut Vec<Held>) -> bool {
        let Some((_, key)) = self.lru.pop_first() else {
            return false;
        };
        self.remove(&key, retired);
        self.stats.evictions = self.stats.evictions.saturating_add(1);
        true
    }

    fn lookup(&mut self, key: &BlockKey, tick: u64) -> Option<Held> {
        let Some(entry) = self.entries.get_mut(key) else {
            self.stats.misses = self.stats.misses.saturating_add(1);
            return None;
        };
        if let Some(owned) = self.lru.remove(&entry.last_access) {
            self.lru.insert(tick, owned);
        }
        entry.last_access = tick;
        Some(entry.held.clone())
    }
}

#[derive(Default)]
struct TenantCache {
    bytes: u64,
    tick: u64,
    actors: BTreeMap<ActorScope, ByteCacheInner>,
}

impl TenantCache {
    fn update<T>(
        &mut self,
        scope: &ActorScope,
        f: impl FnOnce(&mut ByteCacheInner) -> T,
    ) -> Option<T> {
        let actor = self.actors.get_mut(scope)?;
        let before = actor.stats.cached_bytes;
        let result = f(actor);
        self.bytes = self
            .bytes
            .saturating_sub(before)
            .saturating_add(actor.stats.cached_bytes);
        Some(result)
    }

    fn evict_lru(&mut self, retired: &mut Vec<Held>) -> bool {
        let Some(victim) = self
            .actors
            .iter()
            .filter_map(|(id, actor)| actor.lru.first_key_value().map(|(tick, _)| (*tick, id)))
            .min()
            .map(|(_, id)| id.clone())
        else {
            return false;
        };
        self.update(&victim, |actor| actor.evict(retired)) == Some(true)
    }

    fn insert(
        &mut self,
        scope: &ActorScope,
        key: BlockKey,
        entry: CachedBytes,
        limit: u64,
        available: u64,
        retired: &mut Vec<Held>,
    ) {
        self.update(scope, |actor| {
            actor.remove(&key, retired);
            while actor.stats.cached_bytes > limit.saturating_sub(entry.size)
                && actor.evict(retired)
            {}
        });
        while self.bytes > available.saturating_sub(entry.size) {
            if !self.evict_lru(retired) {
                retired.push(entry.held);
                return;
            }
        }
        self.update(scope, |actor| {
            let key = Arc::new(key);
            actor.stats.cached_bytes = actor.stats.cached_bytes.saturating_add(entry.size);
            actor.stats.entry_count = actor.stats.entry_count.saturating_add(1);
            actor.lru.insert(entry.last_access, Arc::clone(&key));
            actor.entries.insert(key, entry);
        });
    }
}

#[derive(Default)]
struct CachePool {
    bytes: u64,
    tenants: BTreeMap<(String, String), TenantCache>,
}

impl CachePool {
    fn reclaim(&mut self, budget: u64, share: u64, retired: &mut Vec<Held>) {
        while self.bytes > budget {
            let Some(donor) = self
                .tenants
                .values_mut()
                .filter(|tenant| tenant.bytes > share)
                .max_by_key(|tenant| tenant.bytes)
            else {
                break;
            };
            let before = donor.bytes;
            if !donor.evict_lru(retired) {
                break;
            }
            self.bytes = self
                .bytes
                .saturating_sub(before.saturating_sub(donor.bytes));
        }
    }
}

struct SharedByteCache {
    budget: u64,
    quota: u64,
    pool: Mutex<CachePool>,
}

impl SharedByteCache {
    fn new(budget: u64, quota: u64) -> Self {
        Self {
            budget,
            quota: quota.min(budget),
            pool: Mutex::default(),
        }
    }

    fn scoped(
        self: &Arc<Self>,
        namespace: &'static str,
        scope: &norn_api::scope::CellScope,
        sub_scope: &str,
        backend: Arc<StorageScope>,
        max_bytes: u64,
    ) -> DisposableByteCache {
        let actor = ActorScope {
            namespace,
            sub_scope: sub_scope.to_owned(),
            backend: Arc::as_ptr(&backend).addr(),
        };
        let tenant = (scope.org_id.clone(), scope.environment_id.clone());
        let max_bytes = max_bytes.min(self.quota);
        let hits = if max_bytes == 0 {
            Arc::default()
        } else {
            let mut pool = self.pool.lock().unwrap_or_else(PoisonError::into_inner);
            let bucket = pool
                .tenants
                .entry(tenant.clone())
                .or_default()
                .actors
                .entry(actor.clone())
                .or_default();
            bucket.views = bucket.views.saturating_add(1);
            Arc::clone(&bucket.hits)
        };
        DisposableByteCache {
            shared: Arc::clone(self),
            tenant,
            actor,
            _backend: backend,
            hits,
            max_bytes,
        }
    }
}

static BYTE_CACHE: OnceLock<Arc<SharedByteCache>> = OnceLock::new();

#[doc = "`pub struct DisposableByteCache`"]
pub struct DisposableByteCache {
    shared: Arc<SharedByteCache>,
    tenant: (String, String),
    actor: ActorScope,
    _backend: Arc<StorageScope>,
    hits: Arc<AtomicU64>,
    max_bytes: u64,
}

impl fmt::Debug for DisposableByteCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DisposableByteCache")
            .field("max_bytes", &self.max_bytes)
            .finish_non_exhaustive()
    }
}

impl Drop for DisposableByteCache {
    fn drop(&mut self) {
        if self.max_bytes == 0 {
            return;
        }
        let mut pool = self
            .shared
            .pool
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(tenant) = pool.tenants.get_mut(&self.tenant) else {
            return;
        };
        let Some(bucket) = tenant.actors.get_mut(&self.actor) else {
            return;
        };
        bucket.views = bucket.views.saturating_sub(1);
        if bucket.views != 0 {
            return;
        }
        let removed = bucket.stats.cached_bytes;
        let retired = tenant.actors.remove(&self.actor);
        tenant.bytes = tenant.bytes.saturating_sub(removed);
        if tenant.actors.is_empty() {
            pool.tenants.remove(&self.tenant);
        }
        pool.bytes = pool.bytes.saturating_sub(removed);
        drop(pool);
        drop(retired);
    }
}

impl DisposableByteCache {
    pub(crate) fn scoped(
        namespace: &'static str,
        scope: &norn_api::scope::CellScope,
        sub_scope: &str,
        backend: Arc<StorageScope>,
        max_bytes: u64,
    ) -> Self {
        BYTE_CACHE
            .get_or_init(|| Arc::new(SharedByteCache::new(PROCESS_BYTES, TENANT_BYTES)))
            .scoped(namespace, scope, sub_scope, backend, max_bytes)
    }

    #[must_use]
    #[doc = "`pub fn new(max_bytes: u64) -> Self`"]
    pub fn new(max_bytes: u64) -> Self {
        Arc::new(SharedByteCache::new(max_bytes, max_bytes)).scoped(
            "standalone",
            &norn_api::scope::CellScope {
                org_id: String::new(),
                environment_id: String::new(),
            },
            "",
            Arc::default(),
            max_bytes,
        )
    }

    fn with_tenant<T>(&self, f: impl FnOnce(&mut TenantCache) -> T) -> Option<T> {
        if self.max_bytes == 0 {
            return None;
        }
        let mut pool = self
            .shared
            .pool
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let total = pool.bytes;
        let tenant = pool.tenants.get_mut(&self.tenant)?;
        let others = total.saturating_sub(tenant.bytes);
        let result = f(tenant);
        pool.bytes = others.saturating_add(tenant.bytes);
        Some(result)
    }

    #[must_use]
    #[doc = "`pub const fn max_bytes(&self) -> u64`"]
    pub const fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    #[must_use]
    #[doc = "`pub fn stats(&self) -> ByteCacheStats`"]
    pub fn stats(&self) -> ByteCacheStats {
        self.with_tenant(|tenant| {
            tenant.actors.get(&self.actor).map(|actor| ByteCacheStats {
                hits: self.hits.load(Ordering::Relaxed),
                ..actor.stats
            })
        })
        .flatten()
        .unwrap_or_default()
    }

    #[must_use]
    #[doc = "`pub fn get_verified(&self, key: &str, expected_sha256: &str) -> Option<Arc<[u8]>>`"]
    pub fn get_verified(&self, key: &str, expected_sha256: &str) -> Option<Arc<[u8]>> {
        self.shared_verified(&BlockKey::whole(key, expected_sha256))
    }

    pub(crate) fn shared_verified(&self, key: &BlockKey) -> Option<Arc<[u8]>> {
        self.read_with_digest(key, sha256_hex)
    }

    pub(crate) fn ready(&self, key: &BlockKey) -> Option<Ready> {
        let Held::Ready(value) = self.look_up(key)? else {
            return None;
        };
        self.hits.fetch_add(1, Ordering::Relaxed);
        Some(value)
    }

    fn look_up(&self, key: &BlockKey) -> Option<Held> {
        self.with_tenant(|tenant| {
            tenant.tick = tenant.tick.saturating_add(1);
            tenant.actors.get_mut(&self.actor)?.lookup(key, tenant.tick)
        })?
    }

    fn read_with_digest(
        &self,
        key: &BlockKey,
        digest: impl FnOnce(&[u8]) -> String,
    ) -> Option<Arc<[u8]>> {
        let Held::Bytes(bytes) = self.look_up(key)? else {
            return None;
        };
        if digest(&bytes) == key.digest.as_ref() {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Some(bytes);
        }
        let mut retired = Vec::new();
        self.with_tenant(|tenant| {
            tenant.update(&self.actor, |actor| {
                if actor.entries.get(key).is_some_and(
                    |entry| matches!(&entry.held, Held::Bytes(held) if Arc::ptr_eq(&bytes, held)),
                ) {
                    actor.remove(key, &mut retired);
                }
                actor.stats.corrupt_rejections = actor.stats.corrupt_rejections.saturating_add(1);
                actor.stats.misses = actor.stats.misses.saturating_add(1);
            })
        });
        None
    }

    #[doc = "`pub fn put(&self, key: &str, bytes: &[u8])`"]
    pub fn put(&self, key: &str, bytes: &[u8]) {
        if u64::try_from(bytes.len()).is_ok_and(|size| size < self.max_bytes) {
            self.insert(BlockKey::whole(key, &sha256_hex(bytes)), Arc::from(bytes));
        }
    }

    pub(crate) fn insert(&self, key: BlockKey, bytes: Arc<[u8]>) {
        self.keep(key, bytes.len(), Held::Bytes(bytes));
    }

    pub(crate) fn insert_ready(&self, key: BlockKey, bytes: usize, value: Ready) {
        self.keep(key, bytes, Held::Ready(value));
    }

    fn keep(&self, key: BlockKey, bytes: usize, held: Held) {
        let size = [
            self.tenant.0.len(),
            self.tenant.1.len(),
            self.actor.namespace.len(),
            self.actor.sub_scope.len(),
            key.object.len(),
            key.digest.len(),
            bytes,
        ]
        .into_iter()
        .fold(ENTRY_OVERHEAD, |acc, n| {
            acc.saturating_add(u64::try_from(n).unwrap_or(u64::MAX))
        });
        if size > self.max_bytes {
            return;
        }
        let mut retired = Vec::new();
        let mut pool = self
            .shared
            .pool
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let active = u64::try_from(pool.tenants.len()).unwrap_or(u64::MAX);
        let share = self
            .shared
            .budget
            .checked_div(active)
            .unwrap_or_default()
            .min(self.shared.quota);
        let total = pool.bytes;
        let Some(tenant) = pool.tenants.get_mut(&self.tenant) else {
            return;
        };
        let others = total.saturating_sub(tenant.bytes);
        let available = self
            .shared
            .budget
            .saturating_sub(others)
            .max(share)
            .min(self.shared.quota);
        if size > available {
            return;
        }
        tenant.tick = tenant.tick.saturating_add(1);
        let entry = CachedBytes {
            held,
            size,
            last_access: tenant.tick,
        };
        tenant.insert(
            &self.actor,
            key,
            entry,
            self.max_bytes,
            available,
            &mut retired,
        );
        pool.bytes = others.saturating_add(tenant.bytes);
        pool.reclaim(self.shared.budget, share, &mut retired);
        drop(pool);
        drop(retired);
    }

    #[doc = "`pub fn wipe(&self)`"]
    pub fn wipe(&self) {
        let retired = self.with_tenant(|tenant| {
            tenant.update(&self.actor, |actor| {
                actor.stats.cached_bytes = 0;
                actor.stats.entry_count = 0;
                (
                    std::mem::take(&mut actor.entries),
                    std::mem::take(&mut actor.lru),
                )
            })
        });
        drop(retired);
    }

    #[doc = "`pub fn remove(&self, key: &str)`"]
    pub fn remove(&self, key: &str) {
        let mut retired = Vec::new();
        self.with_tenant(|tenant| {
            tenant.update(&self.actor, |actor| {
                let keys: Vec<_> = actor
                    .entries
                    .keys()
                    .filter(|k| k.object.as_ref() == key)
                    .cloned()
                    .collect();
                for owned in keys {
                    actor.remove(&owned, &mut retired);
                }
            })
        });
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

#[cfg(test)]
mod cache_tests {
    use super::{Arc, BlockKey, DisposableByteCache, SharedByteCache, StorageScope, sha256_hex};
    use norn_api::scope::CellScope;

    #[test]
    fn identical_objects_are_isolated_by_tenant_repository_backend_range_and_digest() {
        let pool = Arc::new(SharedByteCache::new(4096, 2048));
        let backend = Arc::<StorageScope>::default();
        let scoped = |org: &str, env: &str, namespace, index: &str, store| {
            pool.scoped(
                namespace,
                &CellScope {
                    org_id: org.into(),
                    environment_id: env.into(),
                },
                index,
                store,
                2048,
            )
        };
        let a = scoped("a", "dev", "search", "one", Arc::clone(&backend));
        let replica = scoped("a", "dev", "search", "one", Arc::clone(&backend));
        let b = scoped("b", "dev", "search", "one", Arc::clone(&backend));
        let digest = sha256_hex(b"ok");
        let key = || BlockKey::range("same", 0, 2, &digest);
        let payload = Arc::<[u8]>::from(&b"ok"[..]);
        a.insert(key(), Arc::clone(&payload));
        assert!(
            replica
                .shared_verified(&key())
                .is_some_and(|hit| Arc::ptr_eq(&hit, &payload))
        );
        for isolated in [
            &b,
            &scoped("a", "prod", "search", "one", Arc::clone(&backend)),
            &scoped("a", "dev", "lake", "one", Arc::clone(&backend)),
            &scoped("a", "dev", "search", "two", backend),
            &scoped("a", "dev", "search", "one", Arc::default()),
        ] {
            assert!(isolated.shared_verified(&key()).is_none());
        }
        assert!(
            a.shared_verified(&BlockKey::range("same", 2, 4, &digest))
                .is_none()
        );
        assert!(
            a.shared_verified(&BlockKey::range("same", 0, 2, &sha256_hex(b"no")))
                .is_none()
        );
        assert!(
            a.shared_verified(&BlockKey::range("other", 0, 2, &digest))
                .is_none()
        );
        b.insert(key(), Arc::clone(&payload));
        a.insert(key(), Arc::from(&b"xx"[..]));
        assert!(replica.shared_verified(&key()).is_none());
        assert_eq!(a.stats().corrupt_rejections, 1);
        assert_eq!(a.stats().cached_bytes, 0);
        a.insert(key(), payload);
        a.wipe();
        assert!(replica.shared_verified(&key()).is_none());
        assert!(b.shared_verified(&key()).is_some());
    }

    #[test]
    fn verification_releases_the_pool_and_rejects_only_the_corrupt_generation() {
        let pool = Arc::new(SharedByteCache::new(4096, 2048));
        let cache = pool.scoped(
            "search",
            &CellScope {
                org_id: "a".into(),
                environment_id: "dev".into(),
            },
            "index",
            Arc::default(),
            2048,
        );
        let key = BlockKey::whole("layer", &sha256_hex(b"good"));
        cache.insert(key.clone(), Arc::from(b"bad".as_slice()));
        let rejected = cache.read_with_digest(&key, |bytes| {
            assert!(pool.pool.try_lock().is_ok());
            cache.put("layer", b"good");
            sha256_hex(bytes)
        });
        assert!(rejected.is_none());
        assert_eq!(cache.stats().hits, 0);
        assert_eq!(cache.stats().misses, 1);
        assert_eq!(cache.stats().corrupt_rejections, 1);
        let accepted = cache.read_with_digest(&key, |bytes| {
            assert!(pool.pool.try_lock().is_ok());
            sha256_hex(bytes)
        });
        assert_eq!(accepted.as_deref(), Some(b"good".as_slice()));
        assert_eq!(cache.stats().hits, 1);
    }

    #[test]
    fn saturated_pool_shares_capacity_among_four_then_ten_tenants() {
        const BUDGET: u64 = 60 * 512;
        const QUOTA: u64 = 20 * 512;
        let pool = Arc::new(SharedByteCache::new(BUDGET, QUOTA));
        let mut tenants = Vec::new();
        let payload = [7_u8; 174];
        let digest = sha256_hex(&payload);
        for id in 0..10 {
            let cache = pool.scoped(
                "search",
                &CellScope {
                    org_id: id.to_string(),
                    environment_id: "dev".into(),
                },
                "index",
                Arc::default(),
                QUOTA,
            );
            for block in 0..20 {
                cache.put(&format!("k{block:02}"), &payload);
            }
            assert!(cache.get_verified("k19", &digest).is_some());
            tenants.push(cache);
            let total: u64 = tenants.iter().map(|view| view.stats().cached_bytes).sum();
            if tenants.len() >= 3 {
                assert_eq!(total, BUDGET);
            }
            if tenants.len() == 3 {
                for view in &tenants {
                    assert_eq!(view.stats().cached_bytes, QUOTA);
                    assert!(view.get_verified("k00", &digest).is_some());
                }
            }
            if matches!(tenants.len(), 4 | 10) {
                let expected: u64 = if tenants.len() == 4 { 15 } else { 6 };
                for view in &tenants {
                    assert_eq!(view.stats().entry_count, expected);
                    assert_eq!(view.stats().cached_bytes, expected.saturating_mul(512));
                    assert!(view.get_verified("k19", &digest).is_some());
                }
                for view in tenants.iter().take(3) {
                    assert!(view.get_verified("k00", &digest).is_some());
                    assert!(view.get_verified("k01", &digest).is_none());
                }
            }
        }
        if let Some(noisy) = tenants.pop() {
            for block in 20..99 {
                noisy.put(&format!("k{block:02}"), &payload);
            }
            assert_eq!(noisy.stats().entry_count, 6);
            noisy.wipe();
            assert_eq!(noisy.stats().cached_bytes, 0);
        }
        for view in &tenants {
            assert_eq!(view.stats().entry_count, 6);
            assert!(view.get_verified("k19", &digest).is_some());
        }
    }

    #[test]
    fn quota_counts_empty_blocks_across_namespaces_and_never_charges_a_peer() {
        let pool = Arc::new(SharedByteCache::new(1400, 1024));
        let scoped = |org: &str, namespace| {
            pool.scoped(
                namespace,
                &CellScope {
                    org_id: org.into(),
                    environment_id: "dev".into(),
                },
                "index",
                Arc::default(),
                1024,
            )
        };
        let a = scoped("a", "lake");
        let search = scoped("a", "search");
        let b = scoped("b", "lake");
        b.put("pinned", b"b");
        for n in 0..100 {
            a.put(&format!("item-{n}"), b"");
            search.put(&format!("item-{n}"), b"");
            let charge = a
                .stats()
                .cached_bytes
                .saturating_add(search.stats().cached_bytes);
            assert!(charge <= 1024);
            assert!(charge.saturating_add(b.stats().cached_bytes) <= 1400);
        }
        assert!(a.stats().evictions > 0);
        assert!(search.stats().cached_bytes > 0);
        assert!(b.get_verified("pinned", &sha256_hex(b"b")).is_some());
        a.wipe();
        assert!(search.stats().cached_bytes > 0);
        assert_eq!(b.stats().evictions, 0);
        let zero = DisposableByteCache::new(0);
        zero.put("anything", b"");
        assert_eq!(zero.stats().entry_count, 0);
    }

    #[test]
    fn standalone_caches_stay_isolated_from_each_other_and_process_pool() {
        let first = DisposableByteCache::new(1024);
        let second = DisposableByteCache::new(1024);
        let payload = b"isolated";
        let digest = sha256_hex(payload);
        first.put("k", payload);
        assert!(first.get_verified("k", &digest).is_some());
        assert!(second.get_verified("k", &digest).is_none());
        second.wipe();
        assert!(first.get_verified("k", &digest).is_some());
    }
}
