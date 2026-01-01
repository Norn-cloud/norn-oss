use std::collections::BTreeMap;
use std::fs::File;
#[cfg(not(unix))]
use std::fs::{Metadata, OpenOptions};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

#[cfg(unix)]
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, openat, statat};
#[cfg(unix)]
use rustix::io::Errno;

use crate::vfs::{
    INTRINSICS_VIRTUAL_PREFIX, MAX_PINNED_FILE_BYTES, MAX_PINNED_FILES, MAX_PINNED_TOTAL_BYTES,
    PINNED_EFFECT_VIRTUAL_PREFIX, path_under_prefix, prefixes_overlap,
};
use crate::{
    AuthoringError, BoundedVfs, PINNED_EFFECT_VIRTUAL_ROOT, Profile, normalize_virtual_path,
};

const MAX_MOUNT_DEPTH: usize = 64;

pub(crate) struct StagedMount {
    pub(crate) prefix_with_slash: String,
    pub(crate) files: BTreeMap<String, String>,
    pub(crate) total_count: usize,
    pub(crate) next_total_bytes: usize,
    pub(crate) include_intrinsics: bool,
}

impl BoundedVfs {
    /// Loads `package.json` and declaration files (`*.d.ts`, `*.d.mts`,
    /// `*.d.cts`) from a host package directory into `virtual_root` in memory.
    ///
    /// Canonicalizes `disk_dir` once (so package-manager symlinks at the
    /// package root resolve cleanly), acquires the root and traverses every
    /// subdirectory and declaration file via fd-relative `openat` with
    /// `O_NOFOLLOW | O_NONBLOCK` on Unix so no internal symlinks or concurrent
    /// ancestor swaps can redirect traversal, enforces bounded streaming reads,
    /// and atomically replaces any prior mount at the exact `virtual_root` only
    /// if the entire load succeeds.
    ///
    /// Rejects any `virtual_root` overlapping `/@norn/authoring/` or
    /// `/node_modules/effect/` (use [`Self::mount_pinned_effect_dir`] for the
    /// version-pinned `effect` package), as well as any strict ancestor/child
    /// overlap with an existing reserved pinned namespace.
    ///
    /// # Errors
    ///
    /// Returns [`AuthoringError::Io`], [`AuthoringError::InvalidPath`], or
    /// [`AuthoringError::VfsQuotaExceeded`] if reading, validation, or mounting
    /// fails. On error, `self` is left unmodified.
    pub fn mount_pinned_package_dir(
        &mut self,
        virtual_root: &str,
        disk_dir: &Path,
    ) -> Result<usize, AuthoringError> {
        let staged = self.stage_pinned_package_dir(virtual_root, disk_dir, false, None)?;
        let count = staged.files.len();
        self.commit_staged_mount(staged);
        Ok(count)
    }

    /// Atomically loads `disk_dir`, validates that the exact staged
    /// `package.json` matches the profile's pinned `effect` version, and
    /// replaces all mounted declarations under [`PINNED_EFFECT_VIRTUAL_ROOT`].
    ///
    /// # Errors
    ///
    /// Returns [`AuthoringError::PinMismatch`] if the package version differs
    /// from [`Profile::pins`], or [`AuthoringError::Io`] /
    /// [`AuthoringError::VfsQuotaExceeded`] / [`AuthoringError::InvalidPath`]
    /// if loading fails. On error, `self` is left unmodified.
    pub fn mount_pinned_effect_dir(
        &mut self,
        disk_dir: &Path,
        profile: &Profile,
    ) -> Result<usize, AuthoringError> {
        self.mount_effect(disk_dir, profile, None)
    }

    /// [`Self::mount_pinned_effect_dir`] for a confined caller: `disk_dir` must still resolve
    /// inside `boundary` (an already-resolved absolute root) after canonicalization, so a link
    /// swapped in after the caller checked the path cannot mount a package from outside it.
    /// Refused off Unix, where the walk cannot open without following links.
    ///
    /// # Errors
    ///
    /// As [`Self::mount_pinned_effect_dir`], plus [`AuthoringError::InvalidPath`] when
    /// `disk_dir` resolves outside `boundary`.
    pub fn mount_pinned_effect_dir_within(
        &mut self,
        disk_dir: &Path,
        profile: &Profile,
        boundary: &Path,
    ) -> Result<usize, AuthoringError> {
        self.mount_effect(disk_dir, profile, Some(boundary))
    }

    fn mount_effect(
        &mut self,
        disk_dir: &Path,
        profile: &Profile,
        boundary: Option<&Path>,
    ) -> Result<usize, AuthoringError> {
        let staged =
            self.stage_pinned_package_dir(PINNED_EFFECT_VIRTUAL_ROOT, disk_dir, true, boundary)?;
        let manifest_path = format!("{PINNED_EFFECT_VIRTUAL_ROOT}/package.json");
        let Some(pkg_text) = staged.files.get(&manifest_path) else {
            return Err(AuthoringError::Io {
                path: disk_dir.join("package.json").display().to_string(),
                reason: "staged effect package is missing regular file package.json".to_owned(),
            });
        };
        let pkg_json: serde_json::Value =
            serde_json::from_str(pkg_text).map_err(|err| AuthoringError::Io {
                path: disk_dir.join("package.json").display().to_string(),
                reason: err.to_string(),
            })?;
        let actual_version = pkg_json
            .get("version")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if actual_version != profile.pins.effect.version {
            return Err(AuthoringError::PinMismatch {
                package: "effect".to_owned(),
                expected: profile.pins.effect.version.clone(),
                actual: actual_version.to_owned(),
            });
        }
        let count = staged.files.len();
        self.commit_staged_mount(staged);
        Ok(count)
    }

    fn stage_pinned_package_dir(
        &self,
        virtual_root: &str,
        disk_dir: &Path,
        allow_effect_root: bool,
        boundary: Option<&Path>,
    ) -> Result<StagedMount, AuthoringError> {
        if self.quota_breached() {
            return Err(AuthoringError::VfsQuotaExceeded(
                "virtual filesystem is locked after an earlier quota breach".to_owned(),
            ));
        }
        let root_virtual = normalize_virtual_path(virtual_root)?;
        let prefix_with_slash = format!("{root_virtual}/");
        self.validate_mount_root(&root_virtual, &prefix_with_slash, allow_effect_root)?;

        // Compute pinned quotas excluding any prior files under `prefix_with_slash`
        // that this exact-prefix mount will atomically replace on commit.
        let mut retained_count: usize = 0;
        let mut retained_bytes: usize = 0;
        for (existing_path, existing_content) in &self.pinned_files {
            if !path_under_prefix(existing_path, &prefix_with_slash) {
                retained_count = retained_count.saturating_add(1);
                retained_bytes = retained_bytes.saturating_add(existing_content.len());
            }
        }

        let canonical_root = std::fs::canonicalize(disk_dir).map_err(|err| AuthoringError::Io {
            path: disk_dir.display().to_string(),
            reason: err.to_string(),
        })?;
        // The walk below opens `canonical_root` without following links, so checking the
        // resolved root here leaves no window for a swap to redirect the mount. `bound` is the
        // caller's already-resolved root and is not re-resolved.
        if let Some(bound) = boundary {
            // Off Unix the walk is by pathname, so a confined mount cannot be made safe.
            if cfg!(not(unix)) {
                return Err(AuthoringError::InvalidPath {
                    path: disk_dir.display().to_string(),
                    reason: "confined package mounts need no-follow opens, supported only on Unix"
                        .to_owned(),
                });
            }
            if !canonical_root.starts_with(bound) {
                return Err(AuthoringError::InvalidPath {
                    path: disk_dir.display().to_string(),
                    reason: "resolves outside the workspace boundary".to_owned(),
                });
            }
        }

        let mut staged = StagedMount {
            prefix_with_slash,
            files: BTreeMap::new(),
            total_count: retained_count,
            next_total_bytes: retained_bytes,
            include_intrinsics: self.include_intrinsics,
        };

        #[cfg(unix)]
        {
            let root_fd = open_unix_root_dir(&canonical_root)?;
            walk_unix_dir(&root_fd, &canonical_root, &root_virtual, 0, &mut staged)?;
        }

        #[cfg(not(unix))]
        {
            walk_non_unix_root(&canonical_root, &root_virtual, &mut staged)?;
        }

        Ok(staged)
    }

    pub(crate) fn validate_mount_root(
        &self,
        root_virtual: &str,
        prefix_with_slash: &str,
        allow_effect_root: bool,
    ) -> Result<(), AuthoringError> {
        if self.include_intrinsics && prefixes_overlap(prefix_with_slash, INTRINSICS_VIRTUAL_PREFIX)
        {
            return Err(AuthoringError::InvalidPath {
                path: root_virtual.to_owned(),
                reason: "reserved for pinned @norn/authoring declarations".to_owned(),
            });
        }
        if !allow_effect_root && prefixes_overlap(prefix_with_slash, PINNED_EFFECT_VIRTUAL_PREFIX) {
            return Err(AuthoringError::InvalidPath {
                path: root_virtual.to_owned(),
                reason: "use mount_pinned_effect_dir to mount the version-pinned effect package"
                    .to_owned(),
            });
        }
        for reserved in &self.reserved_prefixes {
            if reserved != prefix_with_slash && prefixes_overlap(prefix_with_slash, reserved) {
                return Err(AuthoringError::InvalidPath {
                    path: root_virtual.to_owned(),
                    reason: format!("overlaps existing reserved pinned namespace `{reserved}`"),
                });
            }
        }
        if self
            .files
            .keys()
            .any(|existing| path_under_prefix(existing, prefix_with_slash))
        {
            return Err(AuthoringError::InvalidPath {
                path: root_virtual.to_owned(),
                reason: "cannot mount pinned package over existing caller files".to_owned(),
            });
        }
        Ok(())
    }

    pub(crate) fn commit_staged_mount(&mut self, staged: StagedMount) {
        self.pinned_files
            .retain(|path, _| !path_under_prefix(path, &staged.prefix_with_slash));
        self.reserved_prefixes.insert(staged.prefix_with_slash);
        self.pinned_total_bytes = staged.next_total_bytes;
        for (path, content) in staged.files {
            self.pinned_files.insert(path, content);
        }
        self.rebuild_directories();
    }
}

pub(crate) fn stage_file_content(
    next_virtual: &str,
    content: String,
    staged: &mut StagedMount,
) -> Result<(), AuthoringError> {
    let normalized = normalize_virtual_path(next_virtual)?;
    if staged.include_intrinsics && path_under_prefix(&normalized, INTRINSICS_VIRTUAL_PREFIX) {
        return Err(AuthoringError::InvalidPath {
            path: normalized,
            reason: "reserved for pinned @norn/authoring declarations".to_owned(),
        });
    }
    let existing_len = staged.files.get(&normalized).map_or(0, String::len);
    if !staged.files.contains_key(&normalized) {
        let next_count = staged.total_count.saturating_add(1);
        staged.total_count = next_count;
        if next_count > MAX_PINNED_FILES {
            return Err(AuthoringError::VfsQuotaExceeded(format!(
                "pinned file count {next_count} exceeds pinned cap ({MAX_PINNED_FILES})"
            )));
        }
    }
    let reduced = staged.next_total_bytes.saturating_sub(existing_len);
    let Some(updated) = reduced.checked_add(content.len()) else {
        return Err(AuthoringError::VfsQuotaExceeded(
            "pinned byte count overflowed usize".to_owned(),
        ));
    };
    if updated > MAX_PINNED_TOTAL_BYTES {
        return Err(AuthoringError::VfsQuotaExceeded(format!(
            "pinned total size {updated} bytes exceeds pinned cap ({MAX_PINNED_TOTAL_BYTES})"
        )));
    }
    staged.next_total_bytes = updated;
    staged.files.insert(normalized, content);
    Ok(())
}

fn read_opened_regular_file_bounded(
    opened: File,
    display_path: &Path,
    max_bytes: usize,
) -> Result<String, AuthoringError> {
    let meta = opened.metadata().map_err(|err| AuthoringError::Io {
        path: display_path.display().to_string(),
        reason: err.to_string(),
    })?;
    if !meta.file_type().is_file() {
        return Err(AuthoringError::Io {
            path: display_path.display().to_string(),
            reason: "expected regular file inside pinned package".to_owned(),
        });
    }
    let max_u64 = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    if meta.len() > max_u64 {
        return Err(AuthoringError::VfsQuotaExceeded(format!(
            "pinned file `{}` is {} bytes, exceeding pinned cap ({max_bytes})",
            display_path.display(),
            meta.len()
        )));
    }
    let limit = max_u64.saturating_add(1);
    let mut bytes = Vec::new();
    opened
        .take(limit)
        .read_to_end(&mut bytes)
        .map_err(|err| AuthoringError::Io {
            path: display_path.display().to_string(),
            reason: err.to_string(),
        })?;
    if bytes.len() > max_bytes {
        return Err(AuthoringError::VfsQuotaExceeded(format!(
            "pinned file `{}` exceeded pinned cap ({max_bytes} bytes) while reading",
            display_path.display()
        )));
    }
    String::from_utf8(bytes).map_err(|err| AuthoringError::Io {
        path: display_path.display().to_string(),
        reason: format!("invalid UTF-8: {err}"),
    })
}

#[cfg(unix)]
fn open_unix_root_dir(canonical_root: &Path) -> Result<File, AuthoringError> {
    let mut components = canonical_root.components();
    if components.next() != Some(Component::RootDir) {
        return Err(AuthoringError::Io {
            path: canonical_root.display().to_string(),
            reason: "canonical pinned package root is not absolute".to_owned(),
        });
    }
    let mut segments = Vec::new();
    for component in components {
        let Component::Normal(segment) = component else {
            return Err(AuthoringError::Io {
                path: canonical_root.display().to_string(),
                reason: "unexpected non-normal path component in canonical root".to_owned(),
            });
        };
        segments.push(segment);
    }

    #[cfg(any(target_os = "linux", target_os = "android", target_os = "freebsd"))]
    let ancestor_base = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "freebsd")))]
    let ancestor_base = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let final_base = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;

    if segments.is_empty() {
        return openat(CWD, "/", final_base, Mode::empty())
            .map(File::from)
            .map_err(|err| AuthoringError::Io {
                path: "/".to_owned(),
                reason: err.to_string(),
            });
    }

    let mut current = openat(CWD, "/", ancestor_base, Mode::empty())
        .map(File::from)
        .map_err(|err| AuthoringError::Io {
            path: "/".to_owned(),
            reason: err.to_string(),
        })?;
    let mut walked = PathBuf::from("/");
    for (idx, segment) in segments.iter().enumerate() {
        let is_final = idx.saturating_add(1) == segments.len();
        let flags = if is_final { final_base } else { ancestor_base };
        walked.push(segment);
        current = openat(&current, *segment, flags, Mode::empty())
            .map(File::from)
            .map_err(|err| AuthoringError::Io {
                path: walked.display().to_string(),
                reason: err.to_string(),
            })?;
    }
    Ok(current)
}

#[cfg(unix)]
struct UnixDirCtx<'a> {
    fd: &'a File,
    display: &'a Path,
    virtual_prefix: &'a str,
    depth: usize,
}

#[cfg(unix)]
fn walk_unix_dir(
    dir_fd: &File,
    dir_display: &Path,
    virtual_prefix: &str,
    depth: usize,
    staged: &mut StagedMount,
) -> Result<(), AuthoringError> {
    if depth > MAX_MOUNT_DEPTH {
        return Err(AuthoringError::VfsQuotaExceeded(format!(
            "pinned package directory nesting at `{}` exceeds {MAX_MOUNT_DEPTH}",
            dir_display.display()
        )));
    }
    let mut entries = Vec::new();
    let dir_iter = Dir::read_from(dir_fd).map_err(|err| AuthoringError::Io {
        path: dir_display.display().to_string(),
        reason: err.to_string(),
    })?;
    for entry_res in dir_iter {
        let entry = entry_res.map_err(|err| AuthoringError::Io {
            path: dir_display.display().to_string(),
            reason: err.to_string(),
        })?;
        let name = entry.file_name().to_owned();
        if name.as_bytes() == b"." || name.as_bytes() == b".." {
            continue;
        }
        entries.push((name, entry.file_type()));
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));

    let ctx = UnixDirCtx {
        fd: dir_fd,
        display: dir_display,
        virtual_prefix,
        depth,
    };
    for (entry_name, entry_type) in entries {
        visit_unix_entry(&ctx, &entry_name, entry_type, staged)?;
    }
    Ok(())
}

#[cfg(unix)]
fn visit_unix_entry(
    ctx: &UnixDirCtx<'_>,
    entry_name: &std::ffi::CStr,
    entry_type: FileType,
    staged: &mut StagedMount,
) -> Result<(), AuthoringError> {
    let Ok(name) = entry_name.to_str() else {
        return Ok(());
    };
    if name == "node_modules" {
        return Ok(());
    }
    let child_display = ctx.display.join(name);
    let next_virtual = format!("{}/{name}", ctx.virtual_prefix);
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file_flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;

    // On filesystems without `d_type`, inspect the entry with `statat(AT_SYMLINK_NOFOLLOW)`
    // before opening so special files (FIFOs, devices, sockets, symlinks) never reach `openat`.
    let resolved_type = if entry_type == FileType::Unknown {
        let st = statat(ctx.fd, entry_name, AtFlags::SYMLINK_NOFOLLOW).map_err(|err| {
            AuthoringError::Io {
                path: child_display.display().to_string(),
                reason: err.to_string(),
            }
        })?;
        FileType::from_raw_mode(st.st_mode)
    } else {
        entry_type
    };

    match resolved_type {
        FileType::Symlink
        | FileType::CharacterDevice
        | FileType::BlockDevice
        | FileType::Fifo
        | FileType::Socket
        | FileType::Unknown => Ok(()),
        FileType::RegularFile => {
            if !is_declaration_or_manifest(name) {
                return Ok(());
            }
            let Some(opened) = open_unix_or_skip(ctx.fd, entry_name, file_flags, &child_display)?
            else {
                return Ok(());
            };
            let meta = opened.metadata().map_err(|err| AuthoringError::Io {
                path: child_display.display().to_string(),
                reason: err.to_string(),
            })?;
            if meta.file_type().is_file() {
                let content = read_opened_regular_file_bounded(
                    opened,
                    &child_display,
                    MAX_PINNED_FILE_BYTES,
                )?;
                stage_file_content(&next_virtual, content, staged)?;
            }
            Ok(())
        }
        FileType::Directory => {
            let Some(opened) = open_unix_or_skip(ctx.fd, entry_name, dir_flags, &child_display)?
            else {
                return Ok(());
            };
            let meta = opened.metadata().map_err(|err| AuthoringError::Io {
                path: child_display.display().to_string(),
                reason: err.to_string(),
            })?;
            if meta.file_type().is_dir() {
                walk_unix_dir(
                    &opened,
                    &child_display,
                    &next_virtual,
                    ctx.depth.saturating_add(1),
                    staged,
                )?;
            }
            Ok(())
        }
    }
}

#[cfg(unix)]
fn open_unix_or_skip(
    dir_fd: &File,
    entry_name: &std::ffi::CStr,
    flags: OFlags,
    child_display: &Path,
) -> Result<Option<File>, AuthoringError> {
    match openat(dir_fd, entry_name, flags, Mode::empty()) {
        Ok(fd) => Ok(Some(File::from(fd))),
        Err(err) => {
            if err == Errno::LOOP
                || err == Errno::NXIO
                || err == Errno::OPNOTSUPP
                || (flags.contains(OFlags::DIRECTORY) && err == Errno::NOTDIR)
            {
                return Ok(None);
            }
            Err(AuthoringError::Io {
                path: child_display.display().to_string(),
                reason: err.to_string(),
            })
        }
    }
}

#[cfg(not(unix))]
fn verify_no_internal_symlinks(canonical_root: &Path, target: &Path) -> Result<(), AuthoringError> {
    let rel = target
        .strip_prefix(canonical_root)
        .map_err(|err| AuthoringError::Io {
            path: target.display().to_string(),
            reason: format!("path escaped pinned root: {err}"),
        })?;
    let mut cursor = canonical_root.to_path_buf();
    for component in rel.components() {
        let Component::Normal(segment) = component else {
            return Err(AuthoringError::Io {
                path: target.display().to_string(),
                reason: "unexpected non-normal path component inside pinned root".to_owned(),
            });
        };
        cursor.push(segment);
        let meta = std::fs::symlink_metadata(&cursor).map_err(|err| AuthoringError::Io {
            path: cursor.display().to_string(),
            reason: err.to_string(),
        })?;
        if meta.file_type().is_symlink() {
            return Err(AuthoringError::Io {
                path: cursor.display().to_string(),
                reason: "symlinks inside pinned package directories are forbidden".to_owned(),
            });
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn verify_same_regular_file(
    full_path: &Path,
    lstat: &Metadata,
    file: &File,
) -> Result<(), AuthoringError> {
    let fstat = file.metadata().map_err(|err| AuthoringError::Io {
        path: full_path.display().to_string(),
        reason: err.to_string(),
    })?;
    if !fstat.file_type().is_file() {
        return Err(AuthoringError::Io {
            path: full_path.display().to_string(),
            reason: "opened path is no longer a regular file".to_owned(),
        });
    }
    // Stable Rust std does not expose Windows file-index/volume-serial without `unsafe`;
    // compare size and modification time between `lstat` and `fstat` as a best-effort check.
    if lstat.len() != fstat.len() || lstat.modified().ok() != fstat.modified().ok() {
        return Err(AuthoringError::Io {
            path: full_path.display().to_string(),
            reason: "file metadata changed concurrently while opening".to_owned(),
        });
    }
    Ok(())
}

#[cfg(not(unix))]
fn walk_non_unix_root(
    canonical_root: &Path,
    root_virtual: &str,
    staged: &mut StagedMount,
) -> Result<(), AuthoringError> {
    let root_meta =
        std::fs::symlink_metadata(canonical_root).map_err(|err| AuthoringError::Io {
            path: canonical_root.display().to_string(),
            reason: err.to_string(),
        })?;
    if !root_meta.file_type().is_dir() {
        return Err(AuthoringError::Io {
            path: canonical_root.display().to_string(),
            reason: "pinned package root is not a directory".to_owned(),
        });
    }
    let mut stack: Vec<(PathBuf, String, usize)> =
        vec![(canonical_root.to_path_buf(), root_virtual.to_owned(), 0)];
    while let Some((dir_path, virtual_prefix, depth)) = stack.pop() {
        if depth > MAX_MOUNT_DEPTH {
            return Err(AuthoringError::VfsQuotaExceeded(format!(
                "pinned package directory nesting at `{}` exceeds {MAX_MOUNT_DEPTH}",
                dir_path.display()
            )));
        }
        verify_no_internal_symlinks(canonical_root, &dir_path)?;
        let entries = read_non_unix_dir_entries(&dir_path)?;
        for (name, full_path, is_dir) in entries {
            let next_virtual = format!("{virtual_prefix}/{name}");
            if is_dir {
                stack.push((full_path, next_virtual, depth.saturating_add(1)));
            } else {
                verify_no_internal_symlinks(canonical_root, &full_path)?;
                let lstat =
                    std::fs::symlink_metadata(&full_path).map_err(|err| AuthoringError::Io {
                        path: full_path.display().to_string(),
                        reason: err.to_string(),
                    })?;
                if !lstat.file_type().is_file() {
                    continue;
                }
                let max_u64 = u64::try_from(MAX_PINNED_FILE_BYTES).unwrap_or(u64::MAX);
                if lstat.len() > max_u64 {
                    return Err(AuthoringError::VfsQuotaExceeded(format!(
                        "pinned file `{}` is {} bytes, exceeding pinned cap ({MAX_PINNED_FILE_BYTES})",
                        full_path.display(),
                        lstat.len()
                    )));
                }
                let opened = OpenOptions::new()
                    .read(true)
                    .open(&full_path)
                    .map_err(|err| AuthoringError::Io {
                        path: full_path.display().to_string(),
                        reason: err.to_string(),
                    })?;
                verify_same_regular_file(&full_path, &lstat, &opened)?;
                let content =
                    read_opened_regular_file_bounded(opened, &full_path, MAX_PINNED_FILE_BYTES)?;
                stage_file_content(&next_virtual, content, staged)?;
            }
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn read_non_unix_dir_entries(
    dir_path: &Path,
) -> Result<Vec<(String, PathBuf, bool)>, AuthoringError> {
    let mut entries = Vec::new();
    let read_dir = std::fs::read_dir(dir_path).map_err(|err| AuthoringError::Io {
        path: dir_path.display().to_string(),
        reason: err.to_string(),
    })?;
    for entry_res in read_dir {
        let entry = entry_res.map_err(|err| AuthoringError::Io {
            path: dir_path.display().to_string(),
            reason: err.to_string(),
        })?;
        let file_type = entry.file_type().map_err(|err| AuthoringError::Io {
            path: entry.path().display().to_string(),
            reason: err.to_string(),
        })?;
        if file_type.is_symlink() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if file_type.is_dir() && name != "node_modules" {
            entries.push((name, entry.path(), true));
        } else if file_type.is_file() && is_declaration_or_manifest(&name) {
            entries.push((name, entry.path(), false));
        }
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(entries)
}

fn is_declaration_or_manifest(name: &str) -> bool {
    name == "package.json"
        || name.ends_with(".d.ts")
        || name.ends_with(".d.mts")
        || name.ends_with(".d.cts")
}
