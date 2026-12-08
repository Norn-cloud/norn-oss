use std::io::Read as _;
use std::path::{Path, PathBuf};

use transparency_sha2::{Digest as _, Sha256};

use super::{Outcome, engine_error, refusal};
use norn_cell::analytics::hex;

fn io<T>(value: std::io::Result<T>) -> Outcome<T> {
    value.map_err(|error| engine_error(error.to_string()))
}

/// One mirror segment: the rows of one sync batch of one table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Segment {
    /// Its order among the table's segments of its world.
    pub seq: u64,
    /// Its object.
    pub path: PathBuf,
    /// Its digest.
    pub sha256: String,
}

/// One mirrored link edge (METRIC-GRAIN-LINK-1): its state after its last change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Edge {
    /// The source object.
    pub source: String,
    /// The target object.
    pub target: String,
    /// Whether the edge is live.
    pub live: bool,
    /// The commit of its last change.
    pub commit: u64,
}

#[path = "catalog_kv.rs"]
mod kv_store;

pub(super) use kv_store::{
    Catalog, CatalogTx, FILE_NAME, add_segment, clear_mirror, clear_segments, get, named,
    next_segment, put_edge, segments, set,
};

/// A frontier record as a number (absent: 0).
pub(super) fn frontier(tx: &CatalogTx<'_>, world: &str) -> Outcome<u64> {
    Ok(get(tx, &format!("frontier:{world}"))?
        .and_then(|value| value.parse().ok())
        .unwrap_or(0))
}

/// Remove every object in `objects` no record names: what a reset
/// unnamed, and what a crash or a refused publish left installed. Run only
/// after the commit that unnamed them, and while the tenant is held, so no
/// object being installed is swept; the number removed.
pub(super) fn sweep(tx: &CatalogTx<'_>, objects: &Path) -> Outcome<usize> {
    let Ok(entries) = std::fs::read_dir(objects) else {
        return Ok(0);
    };
    let mut removed = 0_usize;
    for entry in entries {
        let path = io(entry)?.path();
        let object = path
            .extension()
            .is_some_and(|extension| extension == "parquet" || extension == "vortex");
        if object && !named(tx, &path)? {
            io(std::fs::remove_file(&path))?;
            removed = removed.saturating_add(1);
        }
    }
    Ok(removed)
}

/// Generate a unique 64-character lowercase hex suffix backed by OS entropy.
pub(super) fn unique_suffix() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher as _, Hasher as _};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut hasher = Sha256::new();
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(seq.to_le_bytes());
    for _ in 0..4 {
        hasher.update(RandomState::new().build_hasher().finish().to_le_bytes());
    }
    hex(&hasher.finalize())
}

/// Create a fresh private directory under `parent` with a unique `prefix`-prefixed name.
pub(super) fn create_private_temp_dir(parent: &Path, prefix: &str) -> Outcome<PathBuf> {
    for _ in 0..16 {
        let candidate = parent.join(format!("{prefix}{}", unique_suffix()));
        match std::fs::create_dir(&candidate) {
            Ok(()) => {
                private_dir(&candidate)?;
                return Ok(candidate);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(engine_error(error.to_string())),
        }
    }
    Err(engine_error("could not allocate a unique directory"))
}

/// A private staging directory removed automatically when dropped.
pub(super) struct ScopedDir(PathBuf);

impl ScopedDir {
    /// Allocate a fresh scoped staging directory inside `parent`.
    pub(super) fn new_in(parent: &Path, prefix: &str) -> Outcome<Self> {
        create_private_temp_dir(parent, prefix).map(Self)
    }

    /// The directory path.
    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScopedDir {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

/// MANIFEST-02: create `dir` if missing and make it this process's alone.
pub(super) fn private_dir(dir: &Path) -> Outcome<()> {
    io(std::fs::create_dir_all(dir))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        io(std::fs::set_permissions(
            dir,
            std::fs::Permissions::from_mode(0o700),
        ))?;
    }
    Ok(())
}

/// MANIFEST-02: create `path`, which must not exist, for this process alone.
pub(super) fn create_new(path: &Path) -> Outcome<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    io(options.open(path))
}

/// MANIFEST-02: make a written file read-only before it is hashed.
pub(super) fn seal(path: &Path) -> Outcome<()> {
    let failed = |error: std::io::Error| refusal("bulk.unreadable", error.to_string());
    let mut permissions = std::fs::metadata(path).map_err(failed)?.permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(path, permissions).map_err(failed)
}

/// The SHA-256 and length of a file.
pub(in super::super) fn sha256_file(path: &Path) -> std::io::Result<(String, u64)> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1 << 20];
    let mut bytes = 0_u64;
    loop {
        if super::cancellation::check().is_err() {
            return Err(std::io::Error::from(std::io::ErrorKind::Interrupted));
        }
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(buffer.get(..read).unwrap_or_default());
        bytes = bytes.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
    }
    Ok((hex(&hasher.finalize()), bytes))
}

/// A kept object must hash to its digest before it is read.
pub(super) fn verify_object(path: &Path, sha256: &str) -> Outcome<()> {
    let (digest, _bytes) =
        sha256_file(path).map_err(|error| refusal("bulk.unreadable", error.to_string()))?;
    if digest == sha256 {
        Ok(())
    } else {
        Err(refusal(
            "bulk.digest_mismatch",
            "a kept dataset file is not the one its manifest records",
        ))
    }
}

/// Make the directory entry of everything renamed or linked into `dir` durable.
pub(super) fn sync_dir(dir: &Path) -> Outcome<()> {
    io(std::fs::File::open(dir).and_then(|dir| dir.sync_all()))
}

/// Install a finished, synced file as the object of its digest in
/// `objects`: sealed, hashed, then linked without clobbering (an object
/// already there must be the same bytes), and the directory synced. The
/// staged name is removed. Nothing names the object until a catalog commit.
pub(super) fn install(staged: &Path, objects: &Path) -> Outcome<(PathBuf, String, u64)> {
    seal(staged)?;
    let (sha256, bytes) = io(sha256_file(staged))?;
    let extension = if staged.extension().is_some_and(|ext| ext == "vortex") {
        "vortex"
    } else {
        "parquet"
    };
    let target = objects.join(format!("{sha256}.{extension}"));
    match std::fs::hard_link(staged, &target) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            verify_object(&target, &sha256)?;
        }
        Err(error) => return Err(engine_error(error.to_string())),
    }
    io(std::fs::remove_file(staged))?;
    sync_dir(objects)?;
    Ok((target, sha256, bytes))
}

/// A path the scan may read: a regular file (never a link) inside `dir`.
pub(super) fn confined(path: &Path, dir: &Path) -> Outcome<PathBuf> {
    let escape = || refusal("analytics.invalid", "a file outside the tenant's objects");
    let metadata = std::fs::symlink_metadata(path).map_err(|_missing| {
        refusal(
            super::DATASET_COLD,
            "the dataset's files are not kept by this engine",
        )
    })?;
    if !metadata.file_type().is_file() {
        return Err(escape());
    }
    let (file, root) = (
        io(std::fs::canonicalize(path))?,
        io(std::fs::canonicalize(dir))?,
    );
    if file.starts_with(&root) {
        Ok(file)
    } else {
        Err(escape())
    }
}
