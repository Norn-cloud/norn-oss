use std::fs::File;
use std::path::Path;

use norn_api::cell_restore::CompanionKey;

const MAX_BYTES: u64 = 1 << 32;

fn outside(path: &Path, export: &Path) -> Result<(), String> {
    let place = |place: &Path| {
        place
            .canonicalize()
            .map_err(|error| format!("{}: {error}", place.display()))
    };
    if place(path)?.starts_with(place(export)?) {
        return Err(format!(
            "{}: keys and companion files stay outside the export directory",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn owner_only(path: &Path, opened: &File) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    let shown = path.display();
    let found = opened
        .metadata()
        .map_err(|error| format!("{shown}: {error}"))?;
    if found.permissions().mode() & 0o077 != 0 {
        return Err(format!("{shown}: must be accessible by its owner only"));
    }
    Ok(())
}

#[cfg(not(unix))]
fn owner_only(path: &Path, _opened: &File) -> Result<(), String> {
    Err(format!(
        "{}: companion keys need owner-only files, which this client supports only on Unix",
        path.display()
    ))
}

pub(crate) fn read_key(path: &Path, export: &Path) -> Result<CompanionKey, String> {
    let opened = crate::cell::open_regular_file_no_follow(path)?;
    owner_only(path, &opened)?;
    outside(path, export)?;
    CompanionKey::read(opened).map_err(|error| format!("{}: {error}", path.display()))
}

pub(crate) fn read(path: &Path) -> Result<Vec<u8>, String> {
    let opened = crate::cell::open_regular_file_no_follow(path)?;
    crate::cell::read_file_bytes_bounded(path, opened, MAX_BYTES, "companion limit")
}

pub(crate) fn place(path: &Path, export: &Path) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    outside(parent, export)
}
