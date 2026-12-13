//! Worktree-shared content-addressed scan cache and parallel single-pass scanner.
//!
//! Each `.rs` file under `crates/` is keyed by `sha256(file_bytes)` in a shared
//! cache directory resolved from `git rev-parse --git-common-dir`
//! (`<git-common-dir>/norn-guard-cache/v4/`, falling back to
//! `<root>/.norn-guard-cache/v4/`). Cache writes use atomic temp-file rename so
//! concurrent worktree processes never observe partial entries.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use crate::ci::modules::ModNode;
pub(crate) use crate::ci::modules::{
    extract_mod_tree, extract_mod_tree_items, resolve_mod_tree, resolve_module_declarations,
};
use crate::ci::source::{SourceMetrics, scan_rust_comments};
use crate::json_kinds::raw_bytes::raw_json_byte_calls_parsed;
use crate::lint_pin::{InnerLevels, Level, file_inner_levels};
use crate::loc_cap::{
    ModDecl, ScannedFile, is_crate_integration_test, is_crate_root, measure_file_loc,
    non_test_counts, normalize,
};
use crate::ratchet::{INNER_ALLOW, RULES, RatchetCounts, count_both};
use crate::test_loc::count_rust_test_loc;
use crate::{ScanError, Violation};

/// Current on-disk schema version for [`FileScanSummary`].
pub const CACHE_SCHEMA_VERSION: u32 = 19;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Summary statistics for one parallel workspace source scan.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanStats {
    /// Total `.rs` files scanned under `crates/`.
    pub files_scanned: usize,
    /// Files satisfied from the content-addressed cache.
    pub cache_hits: usize,
    /// Files parsed on this run (cache misses or caching disabled).
    pub cache_misses: usize,
    /// Worker threads used by `std::thread::scope`.
    pub workers: usize,
    /// Resolved cache directory, if caching was enabled.
    pub cache_dir: Option<String>,
}

/// One non-doc comment hit recorded inside a [`FileScanSummary`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentHit {
    /// 1-based physical line number.
    pub line: usize,
    /// Comment kind (`"line"` or `"block"`).
    pub kind: String,
}

/// Per-file ratchet counts for one test-file classification (`true` or `false`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRatchetSummary {
    /// Non-inner-allow ratchet rule counts.
    pub counts: BTreeMap<String, usize>,
    /// Inner allow counts keyed by lint name.
    pub inner_allows: BTreeMap<String, usize>,
}

/// Content-addressed per-file scan summary keyed by `sha256(file_bytes)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileScanSummary {
    /// Schema version (must equal [`CACHE_SCHEMA_VERSION`]).
    pub schema: u32,
    /// Total physical lines (`str::lines`).
    pub total_lines: usize,
    /// Non-test physical lines outside `#[cfg(test)]` items.
    pub non_test_lines: usize,
    /// Physical lines inside `#[cfg(test)]` items or `#[test]` functions.
    pub test_item_lines: usize,
    /// Non-doc Rust comments found in this file.
    pub non_doc_comments: Vec<CommentHit>,
    /// Raw `serde_json` byte-encoding calls found in this file.
    pub raw_json_calls: Vec<String>,
    /// Ratchet counts when this file is classified as non-test.
    pub ratchets_non_test: FileRatchetSummary,
    /// Ratchet counts when this file is classified as a test file.
    pub ratchets_as_test: FileRatchetSummary,
    /// Effective inner lint levels strictly above `allow`.
    pub inner_levels: BTreeMap<String, Level>,
    /// Nested module declaration tree for graph resolution.
    pub mod_tree: Vec<ModNode>,
    pub(crate) facts: crate::ci::facts::FileFacts,
}

/// Resolves the shared content-addressed cache directory for `root`.
///
/// Uses `explicit_dir` when supplied, disables caching when `no_cache` is true,
/// and otherwise resolves `<git-common-dir>/norn-guard-cache/v4` via
/// `git rev-parse --git-common-dir` (falling back to `<root>/.norn-guard-cache/v4`).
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
        common.as_ref().map(|(_, dir)| dir.as_path()),
        explicit_dir,
        no_cache,
    )
}

/// Resolve the cache directory using already-discovered Git paths.
#[must_use]
pub fn resolve_cache_dir_from_common(
    root: &Path,
    common: Option<&Path>,
    explicit_dir: Option<&Path>,
    no_cache: bool,
) -> Option<PathBuf> {
    (!no_cache).then(|| {
        explicit_dir.map_or_else(
            || {
                common.map_or_else(
                    || root.join(".norn-guard-cache").join("v4"),
                    |dir| dir.join("norn-guard-cache").join("v4"),
                )
            },
            Path::to_path_buf,
        )
    })
}

/// Get the worktree root and common Git directory in a single invocation.
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "discovers local Git repository paths"
)]
pub fn repository(cwd: &Path) -> Option<(PathBuf, PathBuf)> {
    let output = Command::new("git")
        .current_dir(cwd)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut paths = std::str::from_utf8(&output.stdout).ok()?.lines();
    Some((PathBuf::from(paths.next()?), PathBuf::from(paths.next()?)))
}

fn metadata_key(root: &Path) -> Option<String> {
    let mut manifests = vec![root.join("Cargo.lock"), root.join("Cargo.toml")];
    for (directory, depth) in [
        ("crates", 2),
        ("vendor", usize::MAX),
        ("third_party", usize::MAX),
    ] {
        let directory = root.join(directory);
        if !directory.exists() {
            continue;
        }
        let entries = walkdir::WalkDir::new(directory)
            .max_depth(depth)
            .into_iter()
            .filter_entry(|entry| entry.file_name() != "target" && entry.file_name() != ".git");
        for entry in entries {
            let entry = entry.ok()?;
            if !entry.file_type().is_dir()
                && entry.file_name() == "Cargo.toml"
                && (depth != 2 || entry.depth() == 2)
            {
                manifests.push(entry.into_path());
            }
        }
    }
    manifests.sort_unstable();
    let mut hash = Sha256::new();
    hash.update(root.as_os_str().as_encoded_bytes());
    hash.update([0]);
    for path in manifests {
        let relative = path.strip_prefix(root).ok()?.as_os_str().as_encoded_bytes();
        let bytes = std::fs::read(&path).ok()?;
        hash.update(relative);
        hash.update([0]);
        hash.update(bytes.len().to_le_bytes());
        hash.update(bytes);
    }
    Some(hex::encode(hash.finalize()))
}

/// Loads resolved workspace metadata from the cache or runs Cargo on a miss.
/// The workspace path scopes the key because Cargo embeds absolute paths and package IDs.
pub fn workspace_metadata(
    root: &Path,
    cache_dir: Option<&Path>,
) -> Result<cargo_metadata::Metadata, cargo_metadata::Error> {
    load_metadata(root, cache_dir, || {
        use cargo_metadata::{Error, MetadataCommand};

        let output = MetadataCommand::new()
            .current_dir(root)
            .manifest_path("Cargo.toml")
            .cargo_command()
            .output()?;
        if !output.status.success() {
            return Err(Error::CargoMetadata {
                stderr: String::from_utf8(output.stderr)?,
            });
        }
        let stdout = std::str::from_utf8(&output.stdout)?;
        stdout
            .lines()
            .find(|line| line.starts_with('{'))
            .map(str::to_owned)
            .ok_or(Error::NoJson)
    })
}

fn load_metadata<T: DeserializeOwned>(
    root: &Path,
    cache_dir: Option<&Path>,
    fetch: impl FnOnce() -> Result<String, cargo_metadata::Error>,
) -> Result<T, cargo_metadata::Error> {
    let entry = cache_dir.and_then(|dir| {
        let root = root.canonicalize().ok()?;
        let key = metadata_key(&root)?;
        Some(dir.join("meta").join(format!("{key}.json")))
    });
    if let Some(cached) = entry.as_deref().and_then(read_json) {
        return Ok(cached);
    }
    let json = fetch()?;
    let metadata = serde_json::from_slice(json.as_bytes())?;
    if let Some(path) = entry {
        write_atomic(&path, json.as_bytes());
    }
    Ok(metadata)
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct FileStat {
    mtime_secs: u64,
    mtime_nanos: u32,
    len: u64,
    #[cfg(unix)]
    change_time: (i64, i64),
}

impl FileStat {
    pub(crate) fn read(path: &Path) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::metadata(path).ok()?;
        let modified = metadata
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        Some(Self {
            mtime_secs: modified.as_secs(),
            mtime_nanos: modified.subsec_nanos(),
            len: metadata.len(),
            #[cfg(unix)]
            change_time: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }
}

#[derive(PartialEq, Eq, Deserialize, Serialize)]
struct StatEntry {
    stat: FileStat,
    hash: String,
}

fn to_ratchet_summary(
    counts: BTreeMap<&'static str, usize>,
    inner_allows: BTreeMap<String, usize>,
) -> FileRatchetSummary {
    FileRatchetSummary {
        counts: counts
            .into_iter()
            .map(|(rule, count)| (rule.to_owned(), count))
            .collect(),
        inner_allows,
    }
}

fn scan_source_summary(path: &Path, text: &str) -> Result<FileScanSummary, ScanError> {
    let syntax = syn::parse_file(text).map_err(|err| ScanError::Parse(path.to_path_buf(), err))?;
    let (total_lines, non_test_lines, test_item_lines) = measure_file_loc(text, &syntax);
    let non_doc_comments = scan_rust_comments(text)
        .into_iter()
        .map(|(line, kind)| CommentHit {
            line,
            kind: kind.to_owned(),
        })
        .collect();
    let raw_json_calls = raw_json_byte_calls_parsed(&syntax);
    let ((non_test_counts_map, non_test_inner), (as_test_counts_map, as_test_inner)) =
        count_both(&syntax).map_err(|err| ScanError::Parse(path.to_path_buf(), err))?;
    let inner_levels =
        file_inner_levels(&syntax).map_err(|err| ScanError::Parse(path.to_path_buf(), err))?;
    let mod_tree =
        extract_mod_tree(&syntax).map_err(|err| ScanError::Parse(path.to_path_buf(), err))?;
    Ok(FileScanSummary {
        schema: CACHE_SCHEMA_VERSION,
        total_lines,
        non_test_lines,
        test_item_lines,
        non_doc_comments,
        raw_json_calls,
        ratchets_non_test: to_ratchet_summary(non_test_counts_map, non_test_inner),
        ratchets_as_test: to_ratchet_summary(as_test_counts_map, as_test_inner),
        inner_levels,
        mod_tree,
        facts: crate::ci::facts::FileFacts::scan(path, text, &syntax)
            .map_err(|err| ScanError::Parse(path.to_path_buf(), err))?,
    })
}

fn cache_entry_path(cache_dir: &Path, hash_hex: &str) -> PathBuf {
    let prefix = hash_hex.get(..2).unwrap_or("00");
    cache_dir.join(prefix).join(format!("{hash_hex}.json"))
}

pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub(crate) fn write_json(path: &Path, value: &impl Serialize) {
    if let Ok(json) = serde_json::to_string(value) {
        write_atomic(path, json.as_bytes());
    }
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) {
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".norn-guard-tmp-{}-{seq}", std::process::id()));
    if std::fs::write(&tmp_path, bytes)
        .and_then(|()| std::fs::rename(&tmp_path, path))
        .is_err()
    {
        drop(std::fs::remove_file(tmp_path));
    }
}

struct ScanCache<'a> {
    dir: Option<&'a Path>,
    stat_enabled: bool,
    hits: AtomicUsize,
    misses: AtomicUsize,
}

impl ScanCache<'_> {
    fn load<T: DeserializeOwned + Serialize>(
        &self,
        path: &Path,
        rel: &Path,
        previous: Option<&StatEntry>,
        summarize: &impl Fn(&Path, &str) -> Result<T, ScanError>,
        valid: &impl Fn(&T) -> bool,
        namespace: &impl Fn(&Path) -> String,
    ) -> Result<(T, Option<StatEntry>), ScanError> {
        let cache_dir = self.dir.map(|dir| dir.join(namespace(rel)));
        let stat = self.stat_enabled.then(|| FileStat::read(path)).flatten();
        if let Some(dir) = cache_dir.as_deref()
            && let Some(previous) = previous
            && Some(previous.stat) == stat
            && previous.hash.len() == 64
            && previous.hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            && let Some(cached) = read_json(&cache_entry_path(dir, &previous.hash)).filter(valid)
        {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok((cached, None));
        }

        let bytes = std::fs::read(path).map_err(|err| ScanError::Io(path.to_path_buf(), err))?;
        let entry = self.dir.map(|_| {
            let hash = hex::encode(Sha256::digest(&bytes));
            let stat = stat.filter(|stat| Some(*stat) == FileStat::read(path));
            (hash, stat)
        });
        let cache_path = cache_dir
            .as_deref()
            .zip(entry.as_ref())
            .map(|(dir, (hash, _))| cache_entry_path(dir, hash));
        let updated = entry.and_then(|(hash, stat)| Some(StatEntry { stat: stat?, hash }));
        if let Some(cached) = cache_path.as_deref().and_then(read_json).filter(valid) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok((cached, updated));
        }

        let text = String::from_utf8(bytes).map_err(|err| {
            ScanError::Io(
                path.to_path_buf(),
                std::io::Error::new(std::io::ErrorKind::InvalidData, err),
            )
        })?;
        let summary = summarize(rel, &text).map_err(|err| match err {
            ScanError::Parse(_, error) => ScanError::Parse(path.to_path_buf(), error),
            other @ (ScanError::Walk(_) | ScanError::Io(..)) => other,
        })?;
        drop(text);
        proc_macro2::extra::invalidate_current_thread_spans();
        self.misses.fetch_add(1, Ordering::Relaxed);
        if let Some(path) = cache_path {
            write_json(&path, &summary);
        }
        Ok((summary, updated))
    }
}

pub(crate) fn find_loc_test_files(decls: &BTreeMap<PathBuf, Vec<ModDecl>>) -> BTreeSet<PathBuf> {
    let mut has_incoming: BTreeSet<PathBuf> = BTreeSet::new();
    for found in decls.values() {
        for decl in found {
            for candidate in &decl.candidates {
                let candidate = normalize(candidate);
                if decls.contains_key(&candidate) {
                    has_incoming.insert(candidate);
                }
            }
        }
    }

    let mut non_test: BTreeSet<PathBuf> = decls
        .keys()
        .filter(|path| {
            is_crate_root(path)
                || (!is_crate_integration_test(path) && !has_incoming.contains(*path))
        })
        .cloned()
        .collect();

    loop {
        let mut grew = false;
        for (parent, found) in decls {
            if !non_test.contains(parent) {
                continue;
            }
            for decl in found {
                if decl.test_only {
                    continue;
                }
                for candidate in &decl.candidates {
                    let candidate = normalize(candidate);
                    if decls.contains_key(&candidate) && non_test.insert(candidate) {
                        grew = true;
                    }
                }
            }
        }
        if !grew {
            break;
        }
    }

    let mut test_files: BTreeSet<PathBuf> = decls
        .keys()
        .filter(|path| is_crate_integration_test(path) && !non_test.contains(*path))
        .cloned()
        .collect();

    loop {
        let mut grew = false;
        for (parent, found) in decls {
            let parent_is_test = test_files.contains(parent);
            for decl in found {
                if !(decl.test_only || parent_is_test) {
                    continue;
                }
                for candidate in &decl.candidates {
                    let candidate = normalize(candidate);
                    if decls.contains_key(&candidate)
                        && !is_crate_root(&candidate)
                        && !non_test.contains(&candidate)
                        && test_files.insert(candidate)
                    {
                        grew = true;
                    }
                }
            }
        }
        if !grew {
            break;
        }
    }

    test_files
}

fn find_ratchet_test_files(decls: &BTreeMap<PathBuf, Vec<ModDecl>>) -> BTreeSet<PathBuf> {
    let mut test_files: BTreeSet<PathBuf> = decls
        .keys()
        .filter(|path| path.components().any(|part| part.as_os_str() == "tests"))
        .cloned()
        .collect();
    loop {
        let mut grew = false;
        for (path, found) in decls {
            let parent_is_test = test_files.contains(path);
            for decl in found {
                if !(decl.test_only || parent_is_test) {
                    continue;
                }
                for candidate in &decl.candidates {
                    let candidate = normalize(candidate);
                    if decls.contains_key(&candidate) && test_files.insert(candidate) {
                        grew = true;
                    }
                }
            }
        }
        if !grew {
            break;
        }
    }
    test_files
}

pub(crate) fn cargo_test_target_files(
    root: &Path,
    decls: &BTreeMap<PathBuf, Vec<ModDecl>>,
) -> Result<BTreeSet<PathBuf>, ScanError> {
    let mut seeds: Vec<PathBuf> = Vec::new();
    for entry in walkdir::WalkDir::new(root.join("crates"))
        .min_depth(2)
        .max_depth(2)
        .sort_by_file_name()
    {
        let entry = entry.map_err(ScanError::Walk)?;
        if entry.file_name() != "Cargo.toml" || !entry.file_type().is_file() {
            continue;
        }
        let manifest = entry.path();
        let text = std::fs::read_to_string(manifest)
            .map_err(|err| ScanError::Io(manifest.to_path_buf(), err))?;
        let table = text.parse::<toml::Table>().map_err(|err| {
            ScanError::Io(
                manifest.to_path_buf(),
                std::io::Error::new(std::io::ErrorKind::InvalidData, err.to_string()),
            )
        })?;
        let Some(crate_dir) = manifest
            .parent()
            .and_then(|dir| dir.strip_prefix(root).ok())
        else {
            continue;
        };
        let targets = table
            .get("test")
            .and_then(toml::Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        for target in targets {
            let path = match target.get("path").and_then(toml::Value::as_str) {
                Some(path) => Some(path.to_owned()),
                None => target
                    .get("name")
                    .and_then(toml::Value::as_str)
                    .map(|name| format!("tests/{name}.rs")),
            };
            if let Some(path) = path {
                seeds.push(normalize(&crate_dir.join(path)));
            }
        }
    }
    let mut out = BTreeSet::new();
    while let Some(path) = seeds.pop() {
        if is_crate_integration_test(&path) || out.contains(&path) {
            continue;
        }
        let Some(found) = decls.get(&path) else {
            continue;
        };
        for decl in found {
            for candidate in &decl.candidates {
                let candidate = normalize(candidate);
                if !is_crate_root(&candidate) {
                    seeds.push(candidate);
                }
            }
        }
        out.insert(path);
    }
    Ok(out)
}

pub(crate) fn aggregate_metrics(
    root: &Path,
    summaries: &BTreeMap<PathBuf, FileScanSummary>,
) -> Result<SourceMetrics, ScanError> {
    let decls: BTreeMap<PathBuf, Vec<ModDecl>> = summaries
        .iter()
        .map(|(rel, summary)| (rel.clone(), resolve_mod_tree(rel, &summary.mod_tree)))
        .collect();

    let loc_test_files = find_loc_test_files(&decls);
    let test_targets = cargo_test_target_files(root, &decls)?;
    let ratchet_test_files = find_ratchet_test_files(&decls);

    let mut scanned = Vec::with_capacity(summaries.len());
    let mut ratchets: RatchetCounts = RULES
        .iter()
        .map(|(rule, _)| ((*rule).to_owned(), BTreeMap::new()))
        .collect();
    let mut raw_json_set: BTreeSet<String> = BTreeSet::new();
    let mut rust_comments: Vec<Violation> = Vec::new();
    let mut inner_levels: InnerLevels = BTreeMap::new();

    for (rel, summary) in summaries {
        let key = rel.to_string_lossy().replace('\\', "/");
        let test_file = loc_test_files.contains(rel);
        let (non_test, test_lines) = if test_file {
            (0, summary.total_lines)
        } else if test_targets.contains(rel) {
            (summary.non_test_lines, summary.total_lines)
        } else {
            (summary.non_test_lines, summary.test_item_lines)
        };
        scanned.push(ScannedFile {
            rel: key.clone(),
            total: summary.total_lines,
            non_test,
            test_file,
            test_lines,
        });

        let file_ratchets = if ratchet_test_files.contains(rel) {
            &summary.ratchets_as_test
        } else {
            &summary.ratchets_non_test
        };
        for (rule, count) in &file_ratchets.counts {
            ratchets
                .entry(rule.clone())
                .or_default()
                .insert(key.clone(), *count);
        }
        for (lint, count) in &file_ratchets.inner_allows {
            ratchets
                .entry(INNER_ALLOW.to_owned())
                .or_default()
                .insert(format!("{key}: {lint}"), *count);
        }

        raw_json_set.extend(crate::json_kinds::raw_bytes::findings(
            root,
            rel,
            &summary.raw_json_calls,
        ));

        for hit in &summary.non_doc_comments {
            rust_comments.push(Violation {
                rule: "non-doc-comment",
                message: format!(
                    "{}:{}: remove the non-doc {} comment",
                    rel.display(),
                    hit.line,
                    hit.kind
                ),
            });
        }

        if !summary.inner_levels.is_empty() {
            inner_levels.insert(key, summary.inner_levels.clone());
        }
    }

    let rust_test = count_rust_test_loc(root, &scanned)?;
    let non_test = non_test_counts(scanned);
    let raw_json_calls: Vec<String> = raw_json_set.into_iter().collect();

    Ok(SourceMetrics::from_parts(
        non_test,
        rust_test,
        ratchets,
        raw_json_calls,
        rust_comments,
        inner_levels,
    ))
}

/// Scans `crates/` in parallel using `std::thread::scope` and an optional
/// worktree-shared content-addressed cache.
///
/// # Errors
///
/// Returns [`ScanError`] if `crates/` cannot be walked or a source file cannot
/// be read or parsed.
pub fn scan_workspace_metrics(
    root: &Path,
    cache_dir: Option<&Path>,
) -> Result<(SourceMetrics, ScanStats), ScanError> {
    scan_scoped_metrics(root, cache_dir, None)
}

pub(crate) fn scan_scoped_metrics(
    root: &Path,
    cache_dir: Option<&Path>,
    selected: Option<&dyn Fn(&Path) -> bool>,
) -> Result<(SourceMetrics, ScanStats), ScanError> {
    let (summaries, stats) = scan_summaries(root, cache_dir, selected, None)?;
    Ok((aggregate_metrics(root, &summaries)?, stats))
}

pub(crate) type Summaries = BTreeMap<PathBuf, FileScanSummary>;

pub(crate) fn scan_summaries(
    root: &Path,
    cache_dir: Option<&Path>,
    selected: Option<&dyn Fn(&Path) -> bool>,
    jobs: Option<usize>,
) -> Result<(Summaries, ScanStats), ScanError> {
    scan_files(
        root,
        cache_dir,
        scan_source_summary,
        |summary| summary.schema == CACHE_SCHEMA_VERSION,
        &crate::ci::facts::namespace,
        selected,
        jobs,
    )
}

pub(crate) fn lint_summaries(
    root: &Path,
    paths: &[PathBuf],
    cache: Option<&Path>,
    jobs: Option<usize>,
) -> Result<Summaries, ScanError> {
    let paths: Vec<_> = paths.iter().map(|path| root.join(path)).collect();
    load_files(
        root,
        &paths,
        cache.map(|dir| (dir, "")),
        &scan_source_summary,
        &|summary| summary.schema == CACHE_SCHEMA_VERSION,
        &crate::ci::facts::namespace,
        jobs,
    )
    .map(|(files, _)| files)
}

pub(crate) fn scan_cached_files<T: DeserializeOwned + Serialize + Send>(
    root: &Path,
    cache_dir: Option<&Path>,
    summarize: impl Fn(&Path, &str) -> Result<T, ScanError> + Sync,
    valid: impl Fn(&T) -> bool + Sync,
) -> Result<(BTreeMap<PathBuf, T>, ScanStats), ScanError> {
    scan_files(
        root,
        cache_dir,
        summarize,
        valid,
        &|_| String::new(),
        None,
        None,
    )
}

pub(crate) fn scan_listed_files<T: DeserializeOwned + Serialize + Send>(
    root: &Path,
    files: &[&str],
    cache_dir: Option<&Path>,
    summarize: impl Fn(&Path, &str) -> Result<T, ScanError> + Sync,
    valid: impl Fn(&T) -> bool + Sync,
    namespace: &str,
    jobs: Option<usize>,
) -> Result<BTreeMap<PathBuf, T>, ScanError> {
    let paths: Vec<_> = files.iter().map(|path| root.join(path)).collect();
    load_files(
        root,
        &paths,
        cache_dir.map(|dir| (dir, "")),
        &summarize,
        &valid,
        &|_| namespace.to_owned(),
        jobs,
    )
    .map(|(files, _)| files)
}

fn scan_files<T: DeserializeOwned + Serialize + Send>(
    root: &Path,
    cache_dir: Option<&Path>,
    summarize: impl Fn(&Path, &str) -> Result<T, ScanError> + Sync,
    valid: impl Fn(&T) -> bool + Sync,
    namespace: &(impl Fn(&Path) -> String + Sync),
    selected: Option<&dyn Fn(&Path) -> bool>,
    jobs: Option<usize>,
) -> Result<(BTreeMap<PathBuf, T>, ScanStats), ScanError> {
    let walker = walkdir::WalkDir::new(root.join("crates"))
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| entry.file_name() != "target");
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in walker {
        let entry = entry.map_err(ScanError::Walk)?;
        let path = entry.path();
        if entry.file_type().is_file()
            && path.extension().is_some_and(|ext| ext == "rs")
            && selected.is_none_or(|predicate| predicate(path))
        {
            files.push(path.to_path_buf());
        }
    }

    load_files(
        root,
        &files,
        cache_dir.map(|dir| (dir, "")),
        &summarize,
        &valid,
        namespace,
        jobs,
    )
}

fn configured_jobs(jobs: Option<usize>) -> Option<usize> {
    jobs.or_else(|| std::env::var("NORN_GUARD_JOBS").ok()?.parse().ok())
        .filter(|jobs| *jobs != 0)
}

pub(crate) fn available_jobs(jobs: Option<usize>) -> usize {
    configured_jobs(jobs).unwrap_or_else(|| {
        std::thread::available_parallelism().map_or(1, |count| count.get().clamp(1, 4))
    })
}

/// A cold scan holds one parser heap by default. Warm scans parallelize cache reads.
pub(crate) fn load_files<T: DeserializeOwned + Serialize + Send>(
    root: &Path,
    files: &[PathBuf],
    cache: Option<(&Path, &str)>,
    summarize: &(impl Fn(&Path, &str) -> Result<T, ScanError> + Sync),
    valid: &(impl Fn(&T) -> bool + Sync),
    namespace: &(impl Fn(&Path) -> String + Sync),
    jobs: Option<usize>,
) -> Result<(BTreeMap<PathBuf, T>, ScanStats), ScanError> {
    let (cache_dir, stat) = cache.map_or((None, ""), |(dir, stat)| (Some(dir), stat));
    let total_files = files.len();
    let next_index = AtomicUsize::new(0);
    let stat_path = cache_dir.map(|dir| {
        let hash = hex::encode(Sha256::digest(root.as_os_str().as_encoded_bytes()));
        dir.join(format!("stat-{stat}{hash}.json"))
    });
    let mut entries: BTreeMap<PathBuf, StatEntry> =
        stat_path.as_deref().and_then(read_json).unwrap_or_default();
    let workers = configured_jobs(jobs)
        .unwrap_or_else(|| {
            if entries.is_empty() {
                1
            } else {
                available_jobs(None)
            }
        })
        .min(total_files.max(1));
    let cache = ScanCache {
        dir: cache_dir,
        stat_enabled: stat_path.is_some(),
        hits: AtomicUsize::new(0),
        misses: AtomicUsize::new(0),
    };

    let per_worker: Vec<_> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            handles.push(scope.spawn(|| {
                let mut local = Vec::new();
                loop {
                    let idx = next_index.fetch_add(1, Ordering::Relaxed);
                    let Some(abs_path) = files.get(idx) else {
                        break;
                    };
                    let rel = abs_path
                        .strip_prefix(root)
                        .unwrap_or(abs_path)
                        .to_path_buf();
                    let (summary, entry) = cache.load(
                        abs_path,
                        &rel,
                        entries.get(&rel),
                        summarize,
                        valid,
                        namespace,
                    )?;
                    local.push((rel, summary, entry));
                }
                Ok(local)
            }));
        }
        let mut results = Vec::with_capacity(workers);
        for handle in handles {
            match handle.join() {
                Ok(res) => results.push(res),
                Err(_) => results.push(Err(ScanError::Io(
                    root.join("crates"),
                    std::io::Error::other("scanner worker panicked"),
                ))),
            }
        }
        results
    });

    let mut summaries = BTreeMap::new();
    let mut changed = false;
    for batch in per_worker {
        for (rel, summary, entry) in batch? {
            if let Some(entry) = entry
                && entries.get(&rel) != Some(&entry)
            {
                changed = true;
                entries.insert(rel.clone(), entry);
            }
            summaries.insert(rel, summary);
        }
    }
    if let Some(path) = stat_path
        && changed
    {
        write_json(&path, &entries);
    }

    let stats = ScanStats {
        files_scanned: total_files,
        cache_hits: cache.hits.load(Ordering::Relaxed),
        cache_misses: cache.misses.load(Ordering::Relaxed),
        workers,
        cache_dir: cache_dir.map(|dir| dir.display().to_string()),
    };
    Ok((summaries, stats))
}

#[cfg(test)]
mod tests {
    use hegel::{Database, HealthCheck, Hegel, Settings, generators as gs};

    use super::*;

    #[test]
    fn metadata_and_stat_cache_hit_and_invalidate() {
        Hegel::new(|tc| {
            let (mutated, v0, v1) = tc.draw(hegel::tuples!(
                gs::integers::<usize>().max_value(3),
                gs::integers::<usize>().max_value(50),
                gs::integers::<usize>().min_value(51).max_value(99)
            ));
            let (src0, extra, drop_sum, edit) = tc.draw(hegel::tuples!(
                gs::text().alphabet("abcd").min_size(1).max_size(4),
                gs::text().alphabet("efgh").min_size(1).max_size(4),
                gs::booleans(),
                gs::booleans()
            ));
            let temp = tempfile::tempdir().unwrap();
            let (root, cache) = (temp.path(), temp.path().join("cache"));
            let cdir = Some(cache.as_path());
            let inputs = [
                "Cargo.lock",
                "Cargo.toml",
                "crates/a/Cargo.toml",
                "vendor/a/b/Cargo.toml",
            ];
            std::fs::create_dir_all(root.join("crates/a")).unwrap();
            std::fs::create_dir_all(root.join("vendor/a/b")).unwrap();
            for p in inputs {
                std::fs::write(root.join(p), "v0").unwrap();
            }
            let meta = |d, res| load_metadata::<usize>(root, d, || res);
            let miss = || Err(cargo_metadata::Error::NoJson);
            assert_eq!(meta(cdir, Ok(v0.to_string())).unwrap(), v0);
            assert_eq!(meta(cdir, miss()).unwrap(), v0);
            std::fs::write(root.join(inputs[mutated]), "v1").unwrap();
            assert!(meta(cdir, miss()).is_err());
            assert_eq!(meta(cdir, Ok(v1.to_string())).unwrap(), v1);
            assert_eq!(meta(None, Ok(v1.to_string())).unwrap(), v1);
            let file = root.join("source.rs");
            std::fs::write(&file, &src0).unwrap();
            let scan = ScanCache {
                dir: cdir,
                stat_enabled: true,
                hits: AtomicUsize::new(0),
                misses: AtomicUsize::new(0),
            };
            let sum = |_: &Path, t: &str| Ok(t.to_owned());
            let ok = |_: &String| true;
            let ns = |_: &Path| String::new();
            let load = |e| scan.load(&file, &file, e, &sum, &ok, &ns);
            let entry = load(None).unwrap().1.unwrap();
            let path = cache_entry_path(&cache, &entry.hash);
            write_json(&path, &"cached");
            if drop_sum {
                std::fs::remove_file(&path).unwrap();
            }
            let grown = format!("{src0}{extra}");
            if edit {
                std::fs::write(&file, &grown).unwrap();
            }
            let want = if edit {
                grown.as_str()
            } else if drop_sum {
                src0.as_str()
            } else {
                "cached"
            };
            assert_eq!(load(Some(&entry)).unwrap().0, want);
        })
        .settings(
            Settings::new()
                .test_cases(16)
                .database(Database::Disabled)
                .suppress_health_check([HealthCheck::TooSlow]),
        )
        .run();
    }
}
