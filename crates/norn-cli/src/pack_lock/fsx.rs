use norn_pack_lock::{Files, MAX_FILE_BYTES as MAX_BYTES, checked_relative};
use std::path::{Path, PathBuf};

const MAX_FILES: usize = 10_000;
const MAX_DEPTH: usize = 32;

pub(super) struct Root {
    display: PathBuf,
    #[cfg(unix)]
    fd: std::os::fd::OwnedFd,
}

fn segments(rel: &str) -> Result<Vec<String>, String> {
    checked_relative(rel)?;
    Ok(rel.split('/').map(str::to_owned).collect())
}

#[cfg(unix)]
mod imp {
    use super::{Files, MAX_BYTES, MAX_DEPTH, MAX_FILES, Root, segments};
    use crate::authoring::{final_dir_flags, format_dir_open_error};
    use crate::pack_lock::store::render_lock;
    use norn_pack_lock::Project;
    use rustix::fs::{
        AtFlags, FileType, Mode, OFlags, mkdirat, openat, renameat, statat, unlinkat,
    };
    use rustix::io::Errno;
    use serde_json::Value;
    use std::io::{Read as _, Write as _};
    use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEMP: AtomicUsize = AtomicUsize::new(0);
    const LOCK_ATTEMPTS: u32 = 100;
    const LOCK_PAUSE_MS: u64 = 20;

    fn oversized(bytes: &[u8], shown: &str) -> Result<(), String> {
        if bytes.len() > MAX_BYTES {
            Err(format!(
                "{shown}: larger than {MAX_BYTES} bytes; pack files are limited to 64 MiB"
            ))
        } else {
            Ok(())
        }
    }

    pub(in super::super) struct Guard {
        _fd: OwnedFd,
    }

    fn kind(dir: BorrowedFd<'_>, name: &str) -> Result<Option<FileType>, Errno> {
        match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => Ok(Some(FileType::from_raw_mode(stat.st_mode))),
            Err(error) if error == Errno::NOENT => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn open_dir_at(dir: BorrowedFd<'_>, name: &str, shown: &str) -> Result<OwnedFd, String> {
        openat(dir, name, final_dir_flags(), Mode::empty())
            .map_err(|error| format!("{shown}: {error}"))
    }

    fn read_regular_at(dir: BorrowedFd<'_>, name: &str, shown: &str) -> Result<Vec<u8>, String> {
        let fd = openat(
            dir,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|error| format!("{shown}: {error}"))?;
        let mut bytes = Vec::new();
        std::fs::File::from(fd)
            .take(
                u64::try_from(MAX_BYTES)
                    .unwrap_or(u64::MAX)
                    .saturating_add(1),
            )
            .read_to_end(&mut bytes)
            .map_err(|error| format!("{shown}: {error}"))?;
        oversized(&bytes, shown)?;
        Ok(bytes)
    }

    impl Root {
        pub(in super::super) fn open(path: &Path) -> Result<Self, String> {
            let canonical = path
                .canonicalize()
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let fd = crate::authoring::open_dir_components_no_follow(&canonical)?;
            Ok(Self {
                display: canonical,
                fd,
            })
        }

        fn shown(&self, rel: &str) -> String {
            self.display.join(rel).display().to_string()
        }

        fn dir(&self, parts: &[String], create: bool) -> Result<Option<OwnedFd>, String> {
            let mut current = openat(self.fd.as_fd(), ".", final_dir_flags(), Mode::empty())
                .map_err(|error| format!("{}: {error}", self.display.display()))?;
            let mut walked = self.display.clone();
            for part in parts {
                walked.push(part);
                match kind(current.as_fd(), part) {
                    Ok(None) if create => {
                        mkdirat(
                            current.as_fd(),
                            part.as_str(),
                            Mode::RWXU | Mode::RGRP | Mode::XGRP | Mode::ROTH | Mode::XOTH,
                        )
                        .map_err(|error| format!("{}: {error}", walked.display()))?;
                    }
                    Ok(None) => return Ok(None),
                    Ok(Some(FileType::Directory)) => {}
                    Ok(Some(FileType::Symlink)) => {
                        return Err(format!("{}: symlinks are refused", walked.display()));
                    }
                    Ok(Some(
                        FileType::RegularFile
                        | FileType::Fifo
                        | FileType::Socket
                        | FileType::CharacterDevice
                        | FileType::BlockDevice
                        | FileType::Unknown,
                    )) => return Err(format!("{}: not a directory", walked.display())),
                    Err(error) => return Err(format!("{}: {error}", walked.display())),
                }
                current = openat(
                    current.as_fd(),
                    part.as_str(),
                    final_dir_flags(),
                    Mode::empty(),
                )
                .map_err(|error| {
                    format_dir_open_error(
                        current.as_fd(),
                        std::ffi::OsStr::new(part.as_str()),
                        &walked,
                        error,
                    )
                })?;
            }
            Ok(Some(current))
        }

        fn parent(&self, rel: &str, create: bool) -> Result<Option<(OwnedFd, String)>, String> {
            let mut parts = segments(rel)?;
            let name = parts
                .pop()
                .ok_or_else(|| format!("`{rel}` names no file"))?;
            Ok(self.dir(&parts, create)?.map(|fd| (fd, name)))
        }

        pub(in super::super) fn write(&self, rel: &str, bytes: &[u8]) -> Result<(), String> {
            let (dir, name) = self
                .parent(rel, true)?
                .ok_or_else(|| format!("{}: cannot create its directory", self.shown(rel)))?;
            if let Some(found) =
                kind(dir.as_fd(), &name).map_err(|error| format!("{}: {error}", self.shown(rel)))?
                && found != FileType::RegularFile
            {
                return Err(format!(
                    "{}: exists and is not a regular file",
                    self.shown(rel)
                ));
            }
            let temp = format!(
                ".{name}.norn-pack-{}-{}",
                std::process::id(),
                TEMP.fetch_add(1, Ordering::Relaxed)
            );
            let fd = openat(
                dir.as_fd(),
                temp.as_str(),
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::ROTH,
            )
            .map_err(|error| format!("{}: {error}", self.shown(rel)))?;
            let written = std::fs::File::from(fd).write_all(bytes);
            let renamed = written
                .map_err(|error| format!("{}: {error}", self.shown(rel)))
                .and_then(|()| {
                    renameat(dir.as_fd(), temp.as_str(), dir.as_fd(), name.as_str())
                        .map_err(|error| format!("{}: {error}", self.shown(rel)))
                });
            if renamed.is_err()
                && let Err(_cleanup) = unlinkat(dir.as_fd(), temp.as_str(), AtFlags::empty())
            {
            }
            renamed
        }
    }

    impl Project for Root {
        type Guard = Guard;

        fn lock(&self) -> Result<Guard, String> {
            let (dir, name) = self.parent(".norn/pack.lock", true)?.ok_or_else(|| {
                format!(
                    "{}: cannot create its directory",
                    self.shown(".norn/pack.lock")
                )
            })?;
            let fd = openat(
                dir.as_fd(),
                name.as_str(),
                OFlags::CREATE | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::ROTH,
            )
            .map_err(|error| format!("{}: {error}", self.shown(".norn/pack.lock")))?;
            for _attempt in 0..LOCK_ATTEMPTS {
                match rustix::fs::flock(&fd, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
                    Ok(()) => return Ok(Guard { _fd: fd }),
                    Err(error) if error == Errno::WOULDBLOCK => {
                        std::thread::sleep(std::time::Duration::from_millis(LOCK_PAUSE_MS));
                    }
                    Err(error) => {
                        return Err(format!("{}: {error}", self.shown(".norn/pack.lock")));
                    }
                }
            }
            Err(format!(
                "another norn pack command holds {}; wait for it to finish",
                self.shown(".norn/pack.lock")
            ))
        }

        fn read(&self, rel: &str) -> Result<Option<Vec<u8>>, String> {
            let Some((dir, name)) = self.parent(rel, false)? else {
                return Ok(None);
            };
            match kind(dir.as_fd(), &name)
                .map_err(|error| format!("{}: {error}", self.shown(rel)))?
            {
                None => Ok(None),
                Some(found) if found != FileType::RegularFile => {
                    Err(format!("{}: not a regular file", self.shown(rel)))
                }
                Some(_regular) => read_regular_at(dir.as_fd(), &name, &self.shown(rel)).map(Some),
            }
        }

        fn write_file(&self, rel: &str, bytes: &[u8]) -> Result<(), String> {
            self.write(rel, bytes)
        }

        fn write_document(&self, rel: &str, document: &Value) -> Result<(), String> {
            self.write(rel, render_lock(document).as_bytes())
        }

        fn remove(&self, rel: &str) -> Result<(), String> {
            let Some((dir, name)) = self.parent(rel, false)? else {
                return Ok(());
            };
            match kind(dir.as_fd(), &name)
                .map_err(|error| format!("{}: {error}", self.shown(rel)))?
            {
                None => Ok(()),
                Some(found) if found != FileType::RegularFile => {
                    Err(format!("{}: not a regular file", self.shown(rel)))
                }
                Some(_regular) => unlinkat(dir.as_fd(), name.as_str(), AtFlags::empty())
                    .map_err(|error| format!("{}: {error}", self.shown(rel))),
            }
        }

        fn read_tree(&self, rel: &str) -> Result<Files, String> {
            let mut files = Files::new();
            if let Some(dir) = self.dir(&segments(rel)?, false)? {
                walk(self, &dir, rel, "", 0, &mut files)?;
            }
            Ok(files)
        }

        fn layout(&self, rel: &str) -> Result<Vec<(String, bool)>, String> {
            let mut out = Vec::new();
            if let Some(dir) = self.dir(&segments(rel)?, false)? {
                list(self, &dir, rel, "", 0, &mut out)?;
            }
            Ok(out)
        }

        fn remove_tree(&self, rel: &str) -> Result<(), String> {
            let mut parts = segments(rel)?;
            let name = parts
                .pop()
                .ok_or_else(|| format!("`{rel}` names no directory"))?;
            let Some(parent) = self.dir(&parts, false)? else {
                return Ok(());
            };
            match kind(parent.as_fd(), &name)
                .map_err(|error| format!("{}: {error}", self.shown(rel)))?
            {
                None => Ok(()),
                Some(found) if found != FileType::Directory => {
                    Err(format!("{}: not a directory", self.shown(rel)))
                }
                Some(_directory) => {
                    let dir = open_dir_at(parent.as_fd(), &name, &self.shown(rel))?;
                    clear(self, &dir, rel, 0)?;
                    unlinkat(parent.as_fd(), name.as_str(), AtFlags::REMOVEDIR)
                        .map_err(|error| format!("{}: {error}", self.shown(rel)))
                }
            }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    impl Root {
        fn verify_location(&self) -> Result<(), String> {
            let current = crate::authoring::open_dir_components_no_follow(&self.display)?;
            let held = rustix::fs::fstat(&self.fd).map_err(|e| e.to_string())?;
            let actual = rustix::fs::fstat(&current).map_err(|e| e.to_string())?;
            if (actual.st_dev, actual.st_ino) != (held.st_dev, held.st_ino) {
                return Err(format!(
                    "{} changed during project creation",
                    self.display.display()
                ));
            }
            Ok(())
        }

        fn empty_destination(&self, staging: Option<&str>) -> Result<(), String> {
            self.verify_location()?;
            let dir = crate::authoring::TrustedDir::from_fd(
                self.fd.try_clone().map_err(|e| e.to_string())?,
                self.display.clone(),
            );
            if crate::authoring::find_norn_app_root_from_dir(&dir, None)?.is_some() {
                return Err("--init cannot be used in or under an existing Norn project".to_owned());
            }
            for entry in rustix::fs::Dir::read_from(&self.fd).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let name = entry.file_name().to_bytes();
                if name != b"." && name != b".." && Some(name) != staging.map(str::as_bytes) {
                    return Err("--init requires an empty directory".to_owned());
                }
            }
            Ok(())
        }

        fn publish(&self, staged: &Self, top: &str) -> Result<(), String> {
            use rustix::fs::{RenameFlags, renameat_with};
            let move_new = |from: &Self, to: &Self, name: &str| {
                renameat_with(&from.fd, name, &to.fd, name, RenameFlags::NOREPLACE)
                    .map_err(|e| format!("{}: {e}", to.shown(name)))
            };
            let names = [top, norn_pack_lock::LOCK_FILE, "norn.json"];
            for (index, name) in names.iter().enumerate() {
                if let Err(error) = move_new(staged, self, name) {
                    for prior in names.iter().take(index).rev() {
                        move_new(self, staged, prior)
                            .map_err(|undo| format!("{error}, rollback failed: {undo}"))?;
                    }
                    return Err(error);
                }
            }
            Ok(())
        }

        pub(in super::super) fn stage_project(
            path: &Path,
            top: &str,
            build: impl FnOnce(&Self, &Path) -> Result<String, String>,
        ) -> Result<String, String> {
            let fd = crate::authoring::open_dir_components_no_follow(path)?;
            let display = path.canonicalize().map_err(|e| e.to_string())?;
            let root = Self { display, fd };
            root.empty_destination(None)?;
            let name = format!(
                ".norn-init-{}-{}",
                std::process::id(),
                TEMP.fetch_add(1, Ordering::Relaxed)
            );
            mkdirat(&root.fd, name.as_str(), Mode::RWXU)
                .map_err(|e| format!("{}: {e}", root.shown(&name)))?;
            let fd = open_dir_at(root.fd.as_fd(), &name, &root.shown(&name)).map_err(|error| {
                match unlinkat(&root.fd, name.as_str(), AtFlags::REMOVEDIR) {
                    Ok(()) => error,
                    Err(cleanup) => format!("{error}, staging cleanup failed: {cleanup}"),
                }
            })?;
            let staged = Self {
                display: root.display.join(&name),
                fd,
            };
            let result = build(&staged, &root.display).and_then(|message| {
                root.empty_destination(Some(&name))?;
                staged.verify_location()?;
                root.publish(&staged, top)?;
                Ok(message)
            });
            staged.verify_location()?;
            clear(&staged, &staged.fd, ".", 0)?;
            unlinkat(&root.fd, name.as_str(), AtFlags::REMOVEDIR)
                .map_err(|e| format!("{}: {e}", staged.display.display()))?;
            result
        }
    }

    fn entries(root: &Root, dir: &OwnedFd, shown: &str) -> Result<Vec<(String, FileType)>, String> {
        let mut out = Vec::new();
        for entry in rustix::fs::Dir::read_from(dir.as_fd())
            .map_err(|error| format!("{}: {error}", root.shown(shown)))?
        {
            let entry = entry.map_err(|error| format!("{}: {error}", root.shown(shown)))?;
            let name = entry
                .file_name()
                .to_str()
                .map_err(|error| format!("{}: {error}", root.shown(shown)))?
                .to_owned();
            if name == "." || name == ".." {
                continue;
            }
            let kind = kind(dir.as_fd(), &name)
                .map_err(|error| format!("{}: {error}", root.shown(shown)))?
                .unwrap_or(FileType::Unknown);
            out.push((name, kind));
        }
        Ok(out)
    }

    fn walk(
        root: &Root,
        dir: &OwnedFd,
        base: &str,
        prefix: &str,
        depth: usize,
        files: &mut Files,
    ) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err(format!("{}: nested too deeply", root.shown(base)));
        }
        for (name, kind) in entries(root, dir, base)? {
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            match kind {
                FileType::Directory => {
                    let child = open_dir_at(dir.as_fd(), &name, &root.shown(&relative))?;
                    walk(
                        root,
                        &child,
                        base,
                        &relative,
                        depth.saturating_add(1),
                        files,
                    )?;
                }
                FileType::RegularFile => {
                    let bytes = read_regular_at(dir.as_fd(), &name, &root.shown(&relative))?;
                    files.insert(relative, bytes);
                    if files.len() > MAX_FILES {
                        return Err(format!("{}: more than {MAX_FILES} files", root.shown(base)));
                    }
                }
                FileType::Symlink => {
                    return Err(format!(
                        "{}/{relative}: symlinks do not belong in a pack copy",
                        root.shown(base)
                    ));
                }
                FileType::Fifo
                | FileType::Socket
                | FileType::CharacterDevice
                | FileType::BlockDevice
                | FileType::Unknown => {
                    return Err(format!(
                        "{}/{relative}: not a regular file",
                        root.shown(base)
                    ));
                }
            }
        }
        Ok(())
    }

    fn list(
        root: &Root,
        dir: &OwnedFd,
        base: &str,
        prefix: &str,
        depth: usize,
        out: &mut Vec<(String, bool)>,
    ) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err(format!("{}: nested too deeply", root.shown(base)));
        }
        for (name, kind) in entries(root, dir, base)? {
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if kind == FileType::Directory {
                out.push((relative.clone(), true));
                let child = open_dir_at(dir.as_fd(), &name, &root.shown(&relative))?;
                list(root, &child, base, &relative, depth.saturating_add(1), out)?;
            } else if kind == FileType::RegularFile {
                out.push((relative, false));
            } else {
                return Err(format!(
                    "{}/{relative}: not a regular file or directory",
                    root.shown(base)
                ));
            }
            if out.len() > MAX_FILES {
                return Err(format!(
                    "{}: more than {MAX_FILES} entries",
                    root.shown(base)
                ));
            }
        }
        Ok(())
    }

    fn clear(root: &Root, dir: &OwnedFd, shown: &str, depth: usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err(format!("{}: nested too deeply", root.shown(shown)));
        }
        for (name, kind) in entries(root, dir, shown)? {
            let removed = if kind == FileType::Directory {
                let child = open_dir_at(dir.as_fd(), &name, &root.shown(shown))?;
                clear(root, &child, shown, depth.saturating_add(1))?;
                unlinkat(dir.as_fd(), name.as_str(), AtFlags::REMOVEDIR)
            } else {
                unlinkat(dir.as_fd(), name.as_str(), AtFlags::empty())
            };
            removed.map_err(|error| format!("{}: {error}", root.shown(shown)))?;
        }
        Ok(())
    }
}

#[cfg(not(unix))]
mod imp {
    use super::{Files, Root};
    use norn_pack_lock::Project;
    use serde_json::Value;
    use std::path::Path;

    const REFUSED: &str =
        "pack commands need no-follow directory handles, which this client supports only on Unix";

    pub(in super::super) struct Guard;

    impl Root {
        pub(in super::super) fn open(_path: &Path) -> Result<Self, String> {
            Err(REFUSED.to_owned())
        }
        pub(in super::super) fn write(&self, _rel: &str, _bytes: &[u8]) -> Result<(), String> {
            Err(REFUSED.to_owned())
        }
    }

    impl Project for Root {
        type Guard = Guard;

        fn lock(&self) -> Result<Guard, String> {
            Err(REFUSED.to_owned())
        }
        fn layout(&self, _rel: &str) -> Result<Vec<(String, bool)>, String> {
            Err(REFUSED.to_owned())
        }
        fn read(&self, _rel: &str) -> Result<Option<Vec<u8>>, String> {
            Err(REFUSED.to_owned())
        }
        fn remove(&self, _rel: &str) -> Result<(), String> {
            Err(REFUSED.to_owned())
        }
        fn read_tree(&self, _rel: &str) -> Result<Files, String> {
            Err(REFUSED.to_owned())
        }
        fn remove_tree(&self, _rel: &str) -> Result<(), String> {
            Err(REFUSED.to_owned())
        }
        fn write_file(&self, rel: &str, bytes: &[u8]) -> Result<(), String> {
            self.write(rel, bytes)
        }
        fn write_document(&self, _rel: &str, _document: &Value) -> Result<(), String> {
            Err(REFUSED.to_owned())
        }
    }
}

impl Root {
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    pub(super) fn stage_project(
        _path: &Path,
        _top: &str,
        _build: impl FnOnce(&Self, &Path) -> Result<String, String>,
    ) -> Result<String, String> {
        Err("project creation needs exclusive directory rename on this platform".to_owned())
    }

    pub(super) fn path(&self) -> &Path {
        &self.display
    }
}
