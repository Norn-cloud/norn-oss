use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use transparency_sha2::{Digest as _, Sha256};

use super::{Outcome, engine_error, refusal};
use norn_cell::analytics::hex;

pub(super) const FILE_NAME: &str = "catalog.json";

fn io<T>(value: std::io::Result<T>) -> Outcome<T> {
    value.map_err(|e| engine_error(e.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Segment {
    pub seq: u64,
    pub path: PathBuf,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Edge {
    pub source: String,
    pub target: String,
    pub live: bool,
    pub commit: u64,
}

type EdgeMap = BTreeMap<String, BTreeMap<String, BTreeMap<String, BTreeMap<String, Edge>>>>;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(super) struct CatalogState {
    pub meta: BTreeMap<String, String>,
    pub segments: BTreeMap<String, BTreeMap<String, Vec<Segment>>>,
    pub edges: EdgeMap,
}

pub(super) struct Catalog {
    path: PathBuf,
    state: CatalogState,
    #[cfg(feature = "fault-injection")]
    refuse_file: PathBuf,
}

pub(super) struct CatalogTx<'a> {
    pub(super) state: &'a mut CatalogState,
    #[cfg(feature = "fault-injection")]
    refuse_file: &'a Path,
}

impl Catalog {
    pub(super) fn open(path: &Path) -> Outcome<Self> {
        let state = match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| engine_error(e.to_string()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => CatalogState::default(),
            Err(e) => return Err(engine_error(e.to_string())),
        };
        Ok(Self {
            #[cfg(feature = "fault-injection")]
            refuse_file: path.with_file_name(".refuse-meta"),
            path: path.to_path_buf(),
            state,
        })
    }

    pub(super) fn write<T>(
        &mut self,
        f: impl FnOnce(&mut CatalogTx<'_>) -> Outcome<T>,
    ) -> Outcome<T> {
        let mut draft = self.state.clone();
        let value = f(&mut CatalogTx {
            state: &mut draft,
            #[cfg(feature = "fault-injection")]
            refuse_file: &self.refuse_file,
        })?;
        let bytes = serde_json::to_string(&draft)
            .map(String::into_bytes)
            .map_err(|e| engine_error(e.to_string()))?;
        let parent = self
            .path
            .parent()
            .ok_or_else(|| engine_error("catalog path has no parent"))?;
        let tmp = parent.join(format!(".catalog-{}.tmp", unique_suffix()));
        let mut file = create_new(&tmp)?;
        io(file.write_all(&bytes).and_then(|()| file.sync_all()))?;
        drop(file);
        if let Err(e) = std::fs::rename(&tmp, &self.path) {
            let _rm = std::fs::remove_file(&tmp);
            return Err(engine_error(e.to_string()));
        }
        io(std::fs::File::open(parent).and_then(|d| d.sync_all()))?;
        self.state = draft;
        Ok(value)
    }

    pub(super) fn read<T>(&self, f: impl FnOnce(&CatalogState) -> Outcome<T>) -> Outcome<T> {
        f(&self.state)
    }
    pub(super) fn meta(&self, key: &str) -> Option<String> {
        self.state.meta.get(key).cloned()
    }
    pub(super) fn segments(&self, table: &str, world: &str) -> Vec<Segment> {
        segments_of(&self.state, table, world)
    }
    pub(super) fn edges(&self, link: &str, world: &str) -> Vec<Edge> {
        self.state
            .edges
            .get(link)
            .and_then(|w| w.get(world))
            .map_or_default(|s| s.values().flat_map(|t| t.values().cloned()).collect())
    }
}

#[cfg_attr(
    not(feature = "fault-injection"),
    allow(clippy::unnecessary_wraps, reason = "fallible under fault-injection")
)]
pub(super) fn set(tx: &mut CatalogTx<'_>, key: &str, value: &str) -> Outcome<()> {
    #[cfg(feature = "fault-injection")]
    if let Ok(blocked) = std::fs::read_to_string(tx.refuse_file)
        && blocked.lines().any(|line| line == key)
    {
        return Err(engine_error("refused"));
    }
    tx.state.meta.insert(key.to_owned(), value.to_owned());
    Ok(())
}

pub(super) fn frontier(state: &CatalogState, world: &str) -> u64 {
    state
        .meta
        .get(&format!("frontier:{world}"))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

pub(super) fn segments_of(state: &CatalogState, table: &str, world: &str) -> Vec<Segment> {
    state
        .segments
        .get(table)
        .and_then(|w| w.get(world))
        .cloned()
        .unwrap_or_default()
}

pub(super) fn add_segment(
    tx: &mut CatalogTx<'_>,
    table: &str,
    world: &str,
    seg: &Segment,
) -> Outcome<()> {
    let list = tx
        .state
        .segments
        .entry(table.to_owned())
        .or_default()
        .entry(world.to_owned())
        .or_default();
    if list.iter().any(|existing| existing.seq == seg.seq) {
        return Err(engine_error("duplicate segment sequence"));
    }
    list.push(seg.clone());
    list.sort_by_key(|item| item.seq);
    Ok(())
}

pub(super) fn clear_mirror(tx: &mut CatalogTx<'_>) {
    tx.state.segments.clear();
    tx.state.edges.clear();
    tx.state.meta.retain(|k, _| {
        !(k.starts_with("frontier:")
            || k.starts_with("pin:")
            || k.starts_with("schema:")
            || k == "model_pin"
            || k == "links")
    });
}

pub(super) fn named(state: &CatalogState, path: &Path) -> bool {
    let text = path.to_string_lossy();
    let in_segs = state
        .segments
        .values()
        .flat_map(BTreeMap::values)
        .flatten()
        .any(|s| s.path.to_string_lossy() == text);
    // norn-guard: allow-perf-antipattern — substring match on a single catalog JSON record
    in_segs || state.meta.values().any(|val| val.contains(text.as_ref()))
}

pub(super) fn sweep(state: &CatalogState, objects: &Path) -> Outcome<usize> {
    let Ok(entries) = std::fs::read_dir(objects) else {
        return Ok(0);
    };
    let mut removed = 0_usize;
    for entry in entries {
        let path = io(entry)?.path();
        if path.extension().is_some_and(|e| e == "parquet") && !named(state, &path) {
            io(std::fs::remove_file(&path))?;
            removed = removed.saturating_add(1);
        }
    }
    Ok(removed)
}

pub(super) fn unique_suffix() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher as _, Hasher as _};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = Sha256::new();
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(COUNTER.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    for _ in 0..4 {
        hasher.update(RandomState::new().build_hasher().finish().to_le_bytes());
    }
    hex(&hasher.finalize())
}

pub(super) fn create_private_temp_dir(parent: &Path, prefix: &str) -> Outcome<PathBuf> {
    for _ in 0..16 {
        let path = parent.join(format!("{prefix}{}", unique_suffix()));
        match std::fs::create_dir(&path) {
            Ok(()) => {
                private_dir(&path)?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(engine_error(e.to_string())),
        }
    }
    Err(engine_error("could not allocate a unique directory"))
}

pub(super) struct ScopedDir(pub PathBuf);
impl Drop for ScopedDir {
    fn drop(&mut self) {
        let _rm = std::fs::remove_dir_all(&self.0);
    }
}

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

pub(super) fn create_new(path: &Path) -> Outcome<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    io(opts.open(path))
}

pub(super) fn seal(path: &Path) -> Outcome<()> {
    let fail = |e: std::io::Error| refusal("bulk.unreadable", e.to_string());
    let mut perms = std::fs::metadata(path).map_err(fail)?.permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(path, perms).map_err(fail)
}

pub(super) fn sha256_file(path: &Path) -> std::io::Result<(String, u64)> {
    let mut file = std::fs::File::open(path)?;
    let (mut hasher, mut buf, mut bytes) = (Sha256::new(), vec![0_u8; 1 << 20], 0_u64);
    loop {
        if super::cancellation::check().is_err() {
            return Err(std::io::Error::from(std::io::ErrorKind::Interrupted));
        }
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(buf.get(..read).unwrap_or_default());
        bytes = bytes.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
    }
    Ok((hex(&hasher.finalize()), bytes))
}

pub(super) fn verify_object(path: &Path, sha256: &str) -> Outcome<()> {
    let (digest, _) = sha256_file(path).map_err(|e| refusal("bulk.unreadable", e.to_string()))?;
    (digest == sha256).then_some(()).ok_or_else(|| {
        refusal(
            "bulk.digest_mismatch",
            "a kept dataset file is not the one its manifest records",
        )
    })
}

pub(super) fn install(staged: &Path, objects: &Path) -> Outcome<(PathBuf, String, u64)> {
    seal(staged)?;
    let (sha256, bytes) = io(sha256_file(staged))?;
    let target = objects.join(format!("{sha256}.parquet"));
    match std::fs::hard_link(staged, &target) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => verify_object(&target, &sha256)?,
        Err(e) => return Err(engine_error(e.to_string())),
    }
    io(std::fs::remove_file(staged))?;
    io(std::fs::File::open(objects).and_then(|d| d.sync_all()))?;
    Ok((target, sha256, bytes))
}

pub(super) fn confined(path: &Path, dir: &Path) -> Outcome<PathBuf> {
    let esc = || refusal("analytics.invalid", "a file outside the tenant's objects");
    let meta = std::fs::symlink_metadata(path).map_err(|_e| {
        refusal(
            super::DATASET_COLD,
            "the dataset's files are not kept by this engine",
        )
    })?;
    if !meta.file_type().is_file() {
        return Err(esc());
    }
    let (file, root) = (
        io(std::fs::canonicalize(path))?,
        io(std::fs::canonicalize(dir))?,
    );
    file.starts_with(&root).then_some(file).ok_or_else(esc)
}
