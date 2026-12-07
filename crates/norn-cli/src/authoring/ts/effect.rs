//! Pinned Effect packages and their compile cache fingerprints.

use std::path::Path;

use super::{AuthoringFailure, BoundedVfs, Profile, cache};

#[cfg(unix)]
use std::collections::BTreeMap;

#[cfg(unix)]
use rustix::fs::{AtFlags, Dir, FileType, Stat, fstat, statat};

#[cfg(unix)]
use super::{InvocationBudget, TrustedDir, sha256_hex};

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
pub(super) fn fingerprint(effect_dir: &Path) -> Option<String> {
    let canonical = std::fs::canonicalize(effect_dir).ok()?;
    let root = TrustedDir::open(&canonical).ok()?;
    let manifest = root
        .try_read_regular_file_rel(Path::new("package.json"), &mut InvocationBudget::new())
        .ok()??;
    let mut files = BTreeMap::new();
    let mut remaining = 16_384;
    collect(&root, "", 0, &mut remaining, &mut files)?;
    let stamps: Vec<_> = files
        .iter()
        .map(|(path, meta)| {
            (
                path,
                meta.st_dev,
                meta.st_ino,
                meta.st_mode,
                meta.st_size,
                meta.st_mtime,
                meta.st_mtime_nsec,
                meta.st_ctime,
                meta.st_ctime_nsec,
            )
        })
        .collect();
    let key = serde_json::to_string(&(canonical.as_os_str().as_encoded_bytes(), manifest, stamps))
        .ok()?;
    Some(sha256_hex(key.as_bytes()))
}

#[cfg(not(unix))]
pub(super) fn fingerprint(_effect_dir: &Path) -> Option<String> {
    None
}

#[cfg(unix)]
fn collect(
    dir: &TrustedDir,
    prefix: &str,
    depth: usize,
    remaining: &mut usize,
    files: &mut BTreeMap<String, Stat>,
) -> Option<()> {
    if depth > 64 {
        return None;
    }
    let fd = dir.as_fd();
    files.insert(prefix.to_owned(), fstat(fd).ok()?);
    for entry in Dir::read_from(fd).ok()? {
        *remaining = remaining.checked_sub(1)?;
        let entry = entry.ok()?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if matches!(name, "." | ".." | "node_modules") {
            continue;
        }
        let stat = if entry.file_type() == FileType::Unknown {
            Some(statat(fd, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW).ok()?)
        } else {
            None
        };
        let kind = stat.as_ref().map_or_else(
            || entry.file_type(),
            |meta| FileType::from_raw_mode(meta.st_mode),
        );
        if kind == FileType::Directory {
            let child = dir.open_subdir_rel(Path::new(name)).ok()?;
            collect(
                &child,
                &format!("{prefix}/{name}"),
                depth.saturating_add(1),
                remaining,
                files,
            )?;
        } else if kind == FileType::RegularFile && is_mounted(name) {
            let meta =
                stat.or_else(|| statat(fd, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW).ok())?;
            files.insert(format!("{prefix}/{name}"), meta);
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
