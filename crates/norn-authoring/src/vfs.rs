use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::AuthoringError;

#[doc = " Hard resource ceilings enforced by [`BoundedVfs`] on caller-supplied files."]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VfsLimits {
    #[doc = " Maximum number of caller-supplied files admitted into the virtual filesystem."]
    pub max_files: usize,
    #[doc = " Maximum cumulative `UTF-8` byte length across all caller-supplied files."]
    pub max_total_bytes: usize,
    #[doc = " Maximum `UTF-8` byte length of any single caller-supplied file."]
    pub max_file_bytes: usize,
    #[doc = " Maximum `UTF-8` byte length of any virtual file path."]
    pub max_path_bytes: usize,
    #[doc = " Maximum number of path segments (directory nesting depth plus filename)."]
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

#[doc = " Normalizes a caller-supplied virtual path to a canonical POSIX absolute path."]
#[doc = ""]
#[doc = " Rejects empty paths, NUL bytes, and parent-directory traversal (`..`) so the"]
#[doc = " virtual filesystem stays strictly confined and symlink-free."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`AuthoringError::InvalidPath`] if `path` is empty, contains NUL"]
#[doc = " bytes, or contains a `..` path component."]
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

#[doc = " Read-only, symlink-free, quota-bounded in-memory virtual filesystem."]
#[doc = ""]
#[doc = " Stores caller-supplied files admitted under [`VfsLimits`]. Any quota breach"]
#[doc = " permanently marks the filesystem as breached and fails closed."]
#[derive(Debug)]
pub struct BoundedVfs {
    limits: VfsLimits,
    files: BTreeMap<String, String>,
    directories: BTreeSet<String>,
    total_bytes: usize,
    quota_breached: AtomicBool,
}

impl BoundedVfs {
    #[doc = " Creates an empty bounded VFS."]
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

    #[doc = " Returns the configured resource limits."]
    #[must_use]
    pub fn limits(&self) -> VfsLimits {
        self.limits
    }

    #[doc = " Returns the number of caller-supplied files currently stored."]
    #[must_use]
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    #[doc = " Returns the cumulative `UTF-8` byte length of caller-supplied files."]
    #[must_use]
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[doc = " Returns `true` if any quota limit was breached; when `true`, the VFS"]
    #[doc = " fails closed on every subsequent mutation and read."]
    #[must_use]
    pub fn quota_breached(&self) -> bool {
        self.quota_breached.load(Ordering::Acquire)
    }

    #[doc = " Inserts or replaces a caller-supplied virtual file under [`VfsLimits`]."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns [`AuthoringError::InvalidPath`] if `path` is invalid, or"]
    #[doc = " [`AuthoringError::VfsQuotaExceeded`] if a quota has been or would be exceeded."]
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

    #[doc = " Returns `true` if `path` exists as a caller-supplied file in this VFS."]
    #[must_use]
    pub fn file_exists(&self, path: &str) -> bool {
        if self.quota_breached() {
            return false;
        }
        normalize_lookup_path(path).is_some_and(|norm| self.files.contains_key(norm.as_ref()))
    }

    #[doc = " Reads the contents of `path` if it exists and the VFS is not quota-breached."]
    #[must_use]
    pub fn read_file(&self, path: &str) -> Option<&str> {
        if self.quota_breached() {
            return None;
        }
        let norm = normalize_lookup_path(path)?;
        self.files.get(norm.as_ref()).map(String::as_str)
    }

    #[doc = " Returns `true` if `path` exists as a directory in this VFS."]
    #[must_use]
    pub fn directory_exists(&self, path: &str) -> bool {
        if self.quota_breached() {
            return false;
        }
        normalize_lookup_path(path).is_some_and(|norm| self.directories.contains(norm.as_ref()))
    }

    #[doc = " Lists immediate child `(files, directories)` of `path` using O(log N + K) `BTreeMap::range`."]
    #[must_use]
    pub fn list_directory(&self, path: &str) -> (Vec<String>, Vec<String>) {
        if self.quota_breached() {
            return (Vec::new(), Vec::new());
        }
        let Some(dir) = normalize_lookup_path(path) else {
            return (Vec::new(), Vec::new());
        };
        if !self.directories.contains(dir.as_ref()) {
            return (Vec::new(), Vec::new());
        }

        let prefix = if dir == "/" {
            "/".to_owned()
        } else {
            format!("{dir}/")
        };

        let mut files = Vec::new();
        for (file_path, _) in self.files.range(prefix.clone()..) {
            let Some(rest) = file_path.strip_prefix(&prefix) else {
                break;
            };
            if !rest.contains('/') {
                files.push(rest.to_owned());
            }
        }

        let mut directories = Vec::new();
        for dir_path in self.directories.range(prefix.clone()..) {
            let Some(rest) = dir_path.strip_prefix(&prefix) else {
                break;
            };
            if !rest.is_empty() && !rest.contains('/') {
                directories.push(rest.to_owned());
            }
        }

        (files, directories)
    }

    #[doc = " Consumes this VFS and yields its normalized `(path, content)` map."]
    pub(crate) fn into_files(self) -> BTreeMap<String, String> {
        self.files
    }
}

impl Default for BoundedVfs {
    fn default() -> Self {
        Self::new(VfsLimits::default())
    }
}
