#![doc = " Worktree-shared content-addressed scan cache and parallel single-pass scanner."]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use crate::ScanError;
pub use crate::ci::modules::ModNode;
pub(crate) use crate::ci::modules::{
    extract_mod_tree, resolve_mod_tree, resolve_module_declarations,
};

pub const CACHE_SCHEMA_VERSION: u32 = 24;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanStats {
    pub files_scanned: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub workers: usize,
    pub cache_dir: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileScanSummary {
    pub schema: u32,
    pub mod_tree: Vec<ModNode>,
    pub(crate) facts: crate::ci::facts::FileFacts,
}

pub type Summaries = BTreeMap<PathBuf, FileScanSummary>;

#[must_use]
pub fn resolve_cache_dir(
    root: &Path,
    explicit_dir: Option<&Path>,
    no_cache: bool,
) -> Option<PathBuf> {
    let common = (!no_cache && explicit_dir.is_none())
        .then(|| repository(root))
        .flatten();
    resolve_cache_dir_from_common(
        root,
        common.as_ref().map(|(_, d)| d.as_path()),
        explicit_dir,
        no_cache,
    )
}

#[must_use]
pub fn resolve_cache_dir_from_common(
    root: &Path,
    common: Option<&Path>,
    explicit: Option<&Path>,
    no_cache: bool,
) -> Option<PathBuf> {
    (!no_cache).then(|| {
        explicit.map_or_else(
            || {
                common.map_or_else(
                    || root.join(".norn-guard-cache/v4"),
                    |d| d.join("norn-guard-cache/v4"),
                )
            },
            Path::to_path_buf,
        )
    })
}

#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "discovers local Git repository paths"
)]
pub fn repository(cwd: &Path) -> Option<(PathBuf, PathBuf)> {
    let out = Command::new("git")
        .current_dir(cwd)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
        ])
        .output()
        .ok()?;
    let mut lines = out
        .status
        .success()
        .then(|| std::str::from_utf8(&out.stdout).ok())??
        .lines();
    Some((PathBuf::from(lines.next()?), PathBuf::from(lines.next()?)))
}

fn metadata_key(root: &Path) -> Option<String> {
    let mut manifests = vec![root.join("Cargo.lock"), root.join("Cargo.toml")];
    for (dir, depth) in [
        ("crates", 2),
        ("vendor", usize::MAX),
        ("third_party", usize::MAX),
    ] {
        let dir = root.join(dir);
        if !dir.exists() {
            continue;
        }
        for entry in walkdir::WalkDir::new(dir)
            .max_depth(depth)
            .into_iter()
            .filter_entry(|e| e.file_name() != "target" && e.file_name() != ".git")
        {
            let e = entry.ok()?;
            if !e.file_type().is_dir()
                && e.file_name() == "Cargo.toml"
                && (depth != 2 || e.depth() == 2)
            {
                manifests.push(e.into_path());
            }
        }
    }
    manifests.sort_unstable();
    let mut hash = Sha256::new();
    hash.update(root.as_os_str().as_encoded_bytes());
    hash.update([0]);
    for p in manifests {
        let bytes = std::fs::read(&p).ok()?;
        hash.update(p.strip_prefix(root).ok()?.as_os_str().as_encoded_bytes());
        hash.update([0]);
        hash.update(bytes.len().to_le_bytes());
        hash.update(bytes);
    }
    Some(hex::encode(hash.finalize()))
}

pub fn workspace_metadata(
    root: &Path,
    cache_dir: Option<&Path>,
) -> Result<cargo_metadata::Metadata, cargo_metadata::Error> {
    let entry = cache_dir.and_then(|d| {
        Some(d.join("meta").join(format!(
            "{}.json",
            metadata_key(&root.canonicalize().ok()?)?
        )))
    });
    if let Some(cached) = entry.as_deref().and_then(read_json) {
        return Ok(cached);
    }
    let out = cargo_metadata::MetadataCommand::new()
        .current_dir(root)
        .manifest_path("Cargo.toml")
        .cargo_command()
        .output()?;
    if !out.status.success() {
        return Err(cargo_metadata::Error::CargoMetadata {
            stderr: String::from_utf8(out.stderr)?,
        });
    }
    let json = std::str::from_utf8(&out.stdout)?
        .lines()
        .find(|l| l.starts_with('{'))
        .ok_or(cargo_metadata::Error::NoJson)?;
    let meta = serde_json::from_slice(json.as_bytes())?;
    if let Some(path) = entry {
        write_atomic(&path, json.as_bytes());
    }
    Ok(meta)
}

pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub(crate) fn write_json<T: Serialize>(path: &Path, value: &T) {
    if let Ok(text) = serde_json::to_string(value) {
        write_atomic(path, text.as_bytes());
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) {
    let Some(parent) = path.parent() else { return };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let tmp = parent.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, path).is_err() {
        drop(std::fs::remove_file(&tmp));
    }
}

#[must_use]
pub fn available_jobs(explicit: Option<usize>) -> usize {
    explicit
        .or_else(|| std::env::var("NORN_GUARD_JOBS").ok()?.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| {
            std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)
        })
        .max(1)
}

fn scan_list(
    root: &Path,
    files: &[PathBuf],
    cache_dir: Option<&Path>,
    jobs: Option<usize>,
) -> Result<(Summaries, ScanStats), ScanError> {
    let workers = available_jobs(jobs).min(files.len().max(1));
    let (next, hits, misses) = (
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    );
    let results: Result<Vec<_>, ScanError> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut local = Vec::new();
                    while let Some(rel) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let abs = root.join(rel);
                        let bytes =
                            std::fs::read(&abs).map_err(|e| ScanError::Io(abs.clone(), e))?;
                        let cp = cache_dir.map(|d| {
                            d.join(crate::ci::facts::namespace(rel))
                                .join(format!("{}.json", hex::encode(Sha256::digest(&bytes))))
                        });
                        if let Some(sum) = cp
                            .as_deref()
                            .and_then(read_json::<FileScanSummary>)
                            .filter(|s| s.schema == CACHE_SCHEMA_VERSION)
                        {
                            hits.fetch_add(1, Ordering::Relaxed);
                            local.push((rel.clone(), sum));
                            continue;
                        }
                        misses.fetch_add(1, Ordering::Relaxed);
                        let text = String::from_utf8(bytes).map_err(|e| {
                            ScanError::Io(
                                abs.clone(),
                                std::io::Error::new(std::io::ErrorKind::InvalidData, e),
                            )
                        })?;
                        let syntax =
                            syn::parse_file(&text).map_err(|e| ScanError::Parse(abs.clone(), e))?;
                        let mod_tree = extract_mod_tree(&syntax)
                            .map_err(|e| ScanError::Parse(abs.clone(), e))?;
                        let facts = crate::ci::facts::FileFacts::scan(rel, &text, &syntax)
                            .map_err(|e| ScanError::Parse(abs, e))?;
                        let sum = FileScanSummary {
                            schema: CACHE_SCHEMA_VERSION,
                            mod_tree,
                            facts,
                        };
                        if let Some(p) = cp {
                            write_json(&p, &sum);
                        }
                        local.push((rel.clone(), sum));
                    }
                    Ok::<_, ScanError>(local)
                })
            })
            .collect();
        let mut all = Vec::with_capacity(files.len());
        for h in handles {
            all.extend(h.join().unwrap_or_else(|_| Ok(Vec::new()))?);
        }
        Ok(all)
    });
    let summaries: Summaries = results?.into_iter().collect();
    let stats = ScanStats {
        files_scanned: summaries.len(),
        cache_hits: hits.load(Ordering::Relaxed),
        cache_misses: misses.load(Ordering::Relaxed),
        workers,
        cache_dir: cache_dir.map(|d| d.display().to_string()),
    };
    Ok((summaries, stats))
}

pub fn scan_summaries(
    root: &Path,
    cache_dir: Option<&Path>,
    selected: Option<&dyn Fn(&Path) -> bool>,
    jobs: Option<usize>,
) -> Result<(Summaries, ScanStats), ScanError> {
    let mut files = Vec::new();
    let crates_dir = root.join("crates");
    if crates_dir.is_dir() {
        for entry in walkdir::WalkDir::new(&crates_dir)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| {
                !matches!(
                    e.file_name().to_str(),
                    Some("target" | ".git" | "node_modules")
                )
            })
        {
            let e = entry.map_err(ScanError::Walk)?;
            if e.file_type().is_file() && e.path().extension().is_some_and(|x| x == "rs") {
                let rel = e
                    .path()
                    .strip_prefix(root)
                    .unwrap_or_else(|_| e.path())
                    .to_path_buf();
                if selected.is_none_or(|f| f(&rel)) {
                    files.push(rel);
                }
            }
        }
    }
    scan_list(root, &files, cache_dir, jobs)
}

pub fn lint_summaries(
    root: &Path,
    paths: &[PathBuf],
    cache_dir: Option<&Path>,
    jobs: Option<usize>,
) -> Result<Summaries, ScanError> {
    let unique: Vec<PathBuf> = paths
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    Ok(scan_list(root, &unique, cache_dir, jobs)?.0)
}
