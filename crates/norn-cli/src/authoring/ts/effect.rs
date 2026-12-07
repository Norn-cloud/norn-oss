//! Pinned Effect packages and their compile cache fingerprints.

use std::path::Path;

use super::{AuthoringFailure, BoundedVfs, Profile, cache};

#[cfg(unix)]
use std::os::fd::{AsFd as _, BorrowedFd};

#[cfg(unix)]
use rustix::fs::{AtFlags, Dir, FileType, Mode, Stat, fstat, openat, statat};

#[cfg(unix)]
use super::super::fs_io::final_dir_flags;
#[cfg(unix)]
use super::{InvocationBudget, TrustedDir, sha256_hex};

#[cfg(unix)]
const FINGERPRINT_BUF_CAP: usize = 98_304;

pub(super) fn mount(
    vfs: &mut BoundedVfs,
    profile: &Profile,
    effect_dir: Option<&Path>,
    boundary_root: Option<&Path>,
) -> Result<(), AuthoringFailure> {
    let Some(effect_dir) = effect_dir else {
        vfs.mount_embedded_effect_stub(profile).map_err(|err| {
            AuthoringFailure::Io(format!(
                "failed to mount embedded offline `effect` declarations: {err} (pass --tool-root pointing to tools/norn-ts)"
            ))
        })?;
        return Ok(());
    };
    let _stage = cache::stage("mount_effect");
    if !effect_dir.join("package.json").is_file() {
        return Err(AuthoringFailure::Io(format!(
            "{}: missing pinned effect package manifest (pass --tool-root pointing to tools/norn-ts)",
            effect_dir.display()
        )));
    }
    let mounted = match boundary_root {
        Some(bound) => vfs.mount_pinned_effect_dir_within(effect_dir, profile, bound),
        None => vfs.mount_pinned_effect_dir(effect_dir, profile),
    };
    mounted.map_err(|err| {
        AuthoringFailure::Io(format!(
            "{err} (pass --tool-root pointing to tools/norn-ts with pinned effect {})",
            profile.pins.effect.version
        ))
    })?;
    Ok(())
}

#[cfg(unix)]
trait StatWord {
    fn push_le(self, buf: &mut Vec<u8>);
}

#[cfg(unix)]
macro_rules! impl_stat_word {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl StatWord for $ty {
                fn push_le(self, buf: &mut Vec<u8>) {
                    buf.extend_from_slice(&self.to_le_bytes());
                }
            }
        )+
    };
}

#[cfg(unix)]
impl_stat_word!(u16, u32, u64, i32, i64);

#[cfg(unix)]
fn push_bytes(buf: &mut Vec<u8>, bytes: &[u8]) -> Option<()> {
    let len = u64::try_from(bytes.len()).ok()?;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(bytes);
    Some(())
}

#[cfg(unix)]
fn push_stat(buf: &mut Vec<u8>, meta: &Stat) {
    meta.st_dev.push_le(buf);
    meta.st_ino.push_le(buf);
    meta.st_mode.push_le(buf);
    meta.st_size.push_le(buf);
    meta.st_mtime.push_le(buf);
    meta.st_mtime_nsec.push_le(buf);
    meta.st_ctime.push_le(buf);
    meta.st_ctime_nsec.push_le(buf);
}

#[cfg(unix)]
pub(super) fn fingerprint(effect_dir: &Path) -> Option<String> {
    let canonical = std::fs::canonicalize(effect_dir).ok()?;
    let root = TrustedDir::open(&canonical).ok()?;
    let manifest = root
        .try_read_regular_file_rel(Path::new("package.json"), &mut InvocationBudget::new())
        .ok()??;
    let mut buf = Vec::with_capacity(FINGERPRINT_BUF_CAP);
    push_bytes(&mut buf, canonical.as_os_str().as_encoded_bytes())?;
    push_bytes(&mut buf, manifest.as_bytes())?;
    let mut remaining = 16_384;
    collect(root.as_fd(), 0, &mut remaining, &mut buf)?;
    Some(sha256_hex(&buf))
}

#[cfg(not(unix))]
pub(super) fn fingerprint(_effect_dir: &Path) -> Option<String> {
    None
}

#[cfg(unix)]
fn collect(
    fd: BorrowedFd<'_>,
    depth: usize,
    remaining: &mut usize,
    buf: &mut Vec<u8>,
) -> Option<()> {
    if depth > 64 {
        return None;
    }
    push_stat(buf, &fstat(fd).ok()?);
    let mut entries = Vec::new();
    for entry in Dir::read_from(fd).ok()? {
        *remaining = remaining.checked_sub(1)?;
        let entry = entry.ok()?;
        let raw_name = entry.file_name();
        let Ok(name) = raw_name.to_str() else {
            continue;
        };
        if matches!(name, "." | ".." | "node_modules") {
            continue;
        }
        let kind = entry.file_type();
        let keep = matches!(kind, FileType::Directory | FileType::Unknown)
            || (kind == FileType::RegularFile && is_mounted(name));
        if !keep {
            continue;
        }
        entries.push((raw_name.to_owned(), kind));
    }
    entries.sort_unstable_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    for (raw_name, raw_kind) in entries {
        let Ok(name) = raw_name.to_str() else {
            continue;
        };
        let stat = if raw_kind == FileType::Unknown {
            Some(statat(fd, raw_name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW).ok()?)
        } else {
            None
        };
        let kind = stat
            .as_ref()
            .map_or(raw_kind, |meta| FileType::from_raw_mode(meta.st_mode));
        if kind == FileType::Directory {
            let child = openat(fd, raw_name.as_c_str(), final_dir_flags(), Mode::empty()).ok()?;
            buf.push(b'D');
            push_bytes(buf, name.as_bytes())?;
            collect(child.as_fd(), depth.saturating_add(1), remaining, buf)?;
            buf.push(b'E');
        } else if kind == FileType::RegularFile && is_mounted(name) {
            let meta =
                stat.or_else(|| statat(fd, raw_name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW).ok())?;
            buf.push(b'F');
            push_bytes(buf, name.as_bytes())?;
            push_stat(buf, &meta);
        }
    }
    Some(())
}

#[cfg(unix)]
fn is_mounted(name: &str) -> bool {
    name == "package.json"
        || name.ends_with(".d.ts")
        || name.ends_with(".d.mts")
        || name.ends_with(".d.cts")
}
