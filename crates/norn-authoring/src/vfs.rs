use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use tsrs_vfs::{Entries, FS, FileInfo, FileMode, bundled};

use crate::AuthoringError;

const BUNDLED_SCHEME: &str = "bundled:///";

/// Hard resource ceilings enforced by [`BoundedVfs`] on caller-supplied files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VfsLimits {
    /// Maximum number of caller-supplied files admitted into the virtual filesystem.
    pub max_files: usize,
    /// Maximum cumulative `UTF-8` byte length across all caller-supplied files.
    pub max_total_bytes: usize,
    /// Maximum `UTF-8` byte length of any single caller-supplied file.
    pub max_file_bytes: usize,
    /// Maximum `UTF-8` byte length of any virtual file path.
    pub max_path_bytes: usize,
    /// Maximum number of path segments (directory nesting depth plus filename).
    pub max_path_depth: usize,
}

impl Default for VfsLimits {
    fn default() -> Self {
        Self {
            max_files: 1_024,
            max_total_bytes: 32_usize.saturating_mul(1_024).saturating_mul(1_024),
            max_file_bytes: 4_usize.saturating_mul(1_024).saturating_mul(1_024),
            max_path_bytes: 512,
            max_path_depth: 32,
        }
    }
}

/// Normalizes a caller-supplied virtual path to a canonical POSIX absolute path.
///
/// Rejects empty paths, NUL bytes, and parent-directory traversal (`..`) so the
/// virtual filesystem stays strictly confined and symlink-free.
///
/// # Errors
///
/// Returns [`AuthoringError::InvalidPath`] if `path` is empty, contains NUL
/// bytes, or contains a `..` path component.
pub fn normalize_virtual_path(path: &str) -> Result<String, AuthoringError> {
    if path.is_empty() {
        return Err(AuthoringError::InvalidPath {
            path: path.to_owned(),
            reason: "path must not be empty".to_owned(),
        });
    }
    if path.bytes().any(|byte| byte == 0) {
        return Err(AuthoringError::InvalidPath {
            path: path.to_owned(),
            reason: "path must not contain NUL bytes".to_owned(),
        });
    }
    let replaced = path.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for segment in replaced.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return Err(AuthoringError::InvalidPath {
                path: path.to_owned(),
                reason: "parent directory traversal (`..`) is forbidden".to_owned(),
            });
        }
        parts.push(segment);
    }
    if parts.is_empty() {
        return Err(AuthoringError::InvalidPath {
            path: path.to_owned(),
            reason: "path must name a file, not root `/`".to_owned(),
        });
    }
    let mut normalized = String::new();
    for part in parts {
        normalized.push('/');
        normalized.push_str(part);
    }
    Ok(normalized)
}

fn normalize_lookup_path(path: &str) -> Option<Cow<'_, str>> {
    if path.is_empty() || path.as_bytes().contains(&0) {
        return None;
    }
    if path == "/"
        || path.strip_prefix('/').is_some_and(|tail| {
            !tail.contains('\\')
                && tail
                    .split('/')
                    .all(|segment| !matches!(segment, "" | "." | ".."))
        })
    {
        return Some(Cow::Borrowed(path));
    }
    let mut normalized = String::new();
    for segment in path.split(['/', '\\']) {
        match segment {
            "" | "." => {}
            ".." => return None,
            segment => {
                normalized.push('/');
                normalized.push_str(segment);
            }
        }
    }
    if normalized.is_empty() {
        Some(Cow::Borrowed("/"))
    } else {
        Some(Cow::Owned(normalized))
    }
}

fn record_ancestor_dirs(path: &str, dirs: &mut BTreeSet<String>) {
    let mut current = path;
    while let Some((parent, _)) = current.rsplit_once('/') {
        let parent = if parent.is_empty() { "/" } else { parent };
        if !dirs.insert(parent.to_owned()) || parent == "/" {
            break;
        }
        current = parent;
    }
}

fn file_basename(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Read-only, symlink-free, quota-bounded in-memory [`tsrs_vfs::FS`].
///
/// Serves embedded TypeScript standard libraries (`bundled:///libs/lib.*.d.ts`)
/// and caller-supplied files admitted under [`VfsLimits`]. Any quota breach
/// permanently marks the filesystem as breached and fails closed.
#[derive(Debug)]
pub struct BoundedVfs {
    limits: VfsLimits,
    files: BTreeMap<String, String>,
    directories: BTreeSet<String>,
    total_bytes: usize,
    quota_breached: AtomicBool,
}

impl BoundedVfs {
    /// Creates an empty bounded VFS.
    #[must_use]
    pub fn new(limits: VfsLimits) -> Self {
        let mut directories = BTreeSet::new();
        directories.insert("/".to_owned());
        Self {
            limits,
            files: BTreeMap::new(),
            directories,
            total_bytes: 0,
            quota_breached: AtomicBool::new(false),
        }
    }

    /// Returns the configured resource limits.
    #[must_use]
    pub fn limits(&self) -> VfsLimits {
        self.limits
    }

    /// Returns the number of caller-supplied files currently stored.
    #[must_use]
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Returns the cumulative `UTF-8` byte length of caller-supplied files.
    #[must_use]
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Returns `true` if any quota limit was breached; when `true`, the VFS
    /// fails closed on every subsequent mutation and read.
    #[must_use]
    pub fn quota_breached(&self) -> bool {
        self.quota_breached.load(Ordering::Acquire)
    }

    /// Inserts or replaces a caller-supplied virtual file under [`VfsLimits`].
    ///
    /// # Errors
    ///
    /// Returns [`AuthoringError::InvalidPath`] if `path` is invalid, or
    /// [`AuthoringError::VfsQuotaExceeded`] if a quota has been or would be exceeded.
    pub fn add_file(
        &mut self,
        path: &str,
        content: impl Into<String>,
    ) -> Result<String, AuthoringError> {
        if self.quota_breached() {
            return Err(AuthoringError::VfsQuotaExceeded(
                "virtual filesystem is locked after an earlier quota breach".to_owned(),
            ));
        }

        if path.len() > self.limits.max_path_bytes {
            self.quota_breached.store(true, Ordering::Release);
            return Err(AuthoringError::VfsQuotaExceeded(format!(
                "path length {} bytes exceeds max_path_bytes ({})",
                path.len(),
                self.limits.max_path_bytes
            )));
        }

        let normalized = normalize_virtual_path(path)?;
        if normalized.len() > self.limits.max_path_bytes {
            self.quota_breached.store(true, Ordering::Release);
            return Err(AuthoringError::VfsQuotaExceeded(format!(
                "normalized path `{normalized}` is {} bytes, exceeding max_path_bytes ({})",
                normalized.len(),
                self.limits.max_path_bytes
            )));
        }

        let depth = normalized
            .split('/')
            .filter(|segment| !segment.is_empty())
            .count();
        if depth > self.limits.max_path_depth {
            self.quota_breached.store(true, Ordering::Release);
            return Err(AuthoringError::VfsQuotaExceeded(format!(
                "path depth {depth} exceeds max_path_depth ({})",
                self.limits.max_path_depth
            )));
        }

        let text = content.into();
        let new_len = text.len();
        if new_len > self.limits.max_file_bytes {
            self.quota_breached.store(true, Ordering::Release);
            return Err(AuthoringError::VfsQuotaExceeded(format!(
                "file `{normalized}` is {new_len} bytes, exceeding max_file_bytes ({})",
                self.limits.max_file_bytes
            )));
        }

        let existing_len = self.files.get(&normalized).map_or(0, String::len);
        let next_file_count = if self.files.contains_key(&normalized) {
            self.files.len()
        } else {
            self.files.len().saturating_add(1)
        };
        if next_file_count > self.limits.max_files {
            self.quota_breached.store(true, Ordering::Release);
            return Err(AuthoringError::VfsQuotaExceeded(format!(
                "file count {next_file_count} exceeds max_files ({})",
                self.limits.max_files
            )));
        }

        let reduced_total = self.total_bytes.saturating_sub(existing_len);
        let Some(next_total) = reduced_total.checked_add(new_len) else {
            self.quota_breached.store(true, Ordering::Release);
            return Err(AuthoringError::VfsQuotaExceeded(
                "total byte count overflowed usize".to_owned(),
            ));
        };
        if next_total > self.limits.max_total_bytes {
            self.quota_breached.store(true, Ordering::Release);
            return Err(AuthoringError::VfsQuotaExceeded(format!(
                "total size {next_total} bytes exceeds max_total_bytes ({})",
                self.limits.max_total_bytes
            )));
        }

        self.total_bytes = next_total;
        record_ancestor_dirs(&normalized, &mut self.directories);
        self.files.insert(normalized.clone(), text);
        Ok(normalized)
    }
}

impl Default for BoundedVfs {
    fn default() -> Self {
        Self::new(VfsLimits::default())
    }
}

impl FS for BoundedVfs {
    fn use_case_sensitive_file_names(&self) -> bool {
        true
    }

    fn file_exists(&self, path: &str) -> bool {
        if self.quota_breached() {
            return false;
        }
        if bundled::is_bundled(path) {
            return bundled::embedded_file(path).is_some();
        }
        normalize_lookup_path(path).is_some_and(|norm| self.files.contains_key(norm.as_ref()))
    }

    fn read_file(&self, path: &str) -> Option<String> {
        if self.quota_breached() {
            return None;
        }
        if bundled::is_bundled(path) {
            return bundled::embedded_file(path).map(str::to_owned);
        }
        let norm = normalize_lookup_path(path)?;
        self.files.get(norm.as_ref()).cloned()
    }

    fn write_file(&self, _path: &str, _data: &str) -> Result<(), String> {
        Err("BoundedVfs is read-only".to_owned())
    }

    fn append_file(&self, _path: &str, _data: &str) -> Result<(), String> {
        Err("BoundedVfs is read-only".to_owned())
    }

    fn remove(&self, _path: &str) -> Result<(), String> {
        Err("BoundedVfs is read-only".to_owned())
    }

    fn chtimes(&self, _path: &str, _a_time: SystemTime, _m_time: SystemTime) -> Result<(), String> {
        Err("BoundedVfs is read-only".to_owned())
    }

    fn directory_exists(&self, path: &str) -> bool {
        if self.quota_breached() {
            return false;
        }
        if let Some(rest) = path.strip_prefix(BUNDLED_SCHEME) {
            return rest.is_empty() || rest == "libs";
        }
        normalize_lookup_path(path).is_some_and(|norm| self.directories.contains(norm.as_ref()))
    }

    fn get_accessible_entries(&self, path: &str) -> Entries {
        if self.quota_breached() {
            return Entries::default();
        }
        if let Some(rest) = path.strip_prefix(BUNDLED_SCHEME) {
            let mut entries = Entries::default();
            if rest.is_empty() {
                entries.directories.push("libs".to_owned());
            } else if rest == "libs" {
                entries.files = bundled::LIB_NAMES
                    .iter()
                    .copied()
                    .map(str::to_owned)
                    .collect();
            }
            return entries;
        }

        let Some(dir) = normalize_lookup_path(path) else {
            return Entries::default();
        };
        if !self.directories.contains(dir.as_ref()) {
            return Entries::default();
        }

        let prefix = if dir == "/" {
            "/".to_owned()
        } else {
            format!("{dir}/")
        };

        let mut files = BTreeSet::new();
        let mut directories = BTreeSet::new();

        for file_path in self.files.keys() {
            if let Some(rest) = file_path.strip_prefix(&prefix)
                && !rest.contains('/')
            {
                files.insert(rest.to_owned());
            }
        }

        for dir_path in &self.directories {
            if let Some(rest) = dir_path.strip_prefix(&prefix)
                && !rest.is_empty()
                && !rest.contains('/')
            {
                directories.insert(rest.to_owned());
            }
        }

        Entries {
            files: files.into_iter().collect(),
            directories: directories.into_iter().collect(),
            symlinks: None,
        }
    }

    fn stat(&self, path: &str) -> Option<FileInfo> {
        if self.quota_breached() {
            return None;
        }
        if let Some(rest) = path.strip_prefix(BUNDLED_SCHEME) {
            if rest.is_empty() || rest == "libs" {
                return Some(FileInfo {
                    name: rest.to_owned(),
                    size: 0,
                    mode: FileMode::Dir,
                    mod_time: None,
                });
            }
            let lib = bundled::embedded_file(path)?;
            let name = rest.strip_prefix("libs/").unwrap_or(rest).to_owned();
            return Some(FileInfo {
                name,
                size: i64::try_from(lib.len()).unwrap_or(i64::MAX),
                mode: FileMode::None,
                mod_time: None,
            });
        }

        let norm = normalize_lookup_path(path)?;
        if let Some(content) = self.files.get(norm.as_ref()) {
            return Some(FileInfo {
                name: file_basename(&norm).to_owned(),
                size: i64::try_from(content.len()).unwrap_or(i64::MAX),
                mode: FileMode::None,
                mod_time: None,
            });
        }
        if self.directories.contains(norm.as_ref()) {
            return Some(FileInfo {
                name: file_basename(&norm).to_owned(),
                size: 0,
                mode: FileMode::Dir,
                mod_time: None,
            });
        }
        None
    }

    fn realpath(&self, path: &str) -> String {
        if bundled::is_bundled(path) {
            return path.to_owned();
        }
        normalize_lookup_path(path).map_or_else(|| path.to_owned(), Cow::into_owned)
    }
}
