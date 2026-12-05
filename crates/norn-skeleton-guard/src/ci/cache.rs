//! Worktree-shared content-addressed scan cache and parallel single-pass scanner.
//!
//! Each `.rs` file under `crates/` is keyed by `sha256(file_bytes)` in a shared
//! cache directory resolved from `git rev-parse --git-common-dir`
//! (`<git-common-dir>/norn-guard-cache/v1/`, falling back to
//! `<root>/.norn-guard-cache/v1/`). Cache writes use atomic temp-file rename so
//! concurrent worktree processes never observe partial entries.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use syn::visit::Visit;

use crate::ci::source::{SourceMetrics, scan_rust_comments};
use crate::lint_pin::{InnerLevels, Level, file_inner_levels};
use crate::loc_cap::{
    ModDecl, ScannedFile, extract_path_attrs_raw, is_crate_integration_test, is_crate_root,
    measure_file_loc, non_test_counts, normalize,
};
use crate::ratchet::{INNER_ALLOW, RULES, RatchetCounts, count_file, has_cfg_test};
use crate::raw_json::raw_json_byte_calls_parsed;
use crate::test_loc::count_rust_test_loc;
use crate::{RAW_JSON_BYTES_OWNER, ScanError, Violation};

/// Current on-disk schema version for [`FileScanSummary`].
pub const CACHE_SCHEMA_VERSION: u32 = 1;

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

/// Path-independent representation of a `mod` item for resolving module graphs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModNode {
    /// Module identifier.
    pub name: String,
    /// True when the `mod` item itself carries `#[cfg(test)]`.
    pub test_only: bool,
    /// Direct `#[path = "..."]` attributes on this `mod` item.
    pub direct_paths: Vec<String>,
    /// Conditional `#[cfg_attr(..., path = "...")]` attributes on this `mod` item.
    pub conditional_paths: Vec<String>,
    /// `None` for out-of-line `mod foo;`, `Some(children)` for inline `mod foo { ... }`.
    pub children: Option<Vec<Self>>,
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
}

/// Resolves the shared content-addressed cache directory for `root`.
///
/// Uses `explicit_dir` when supplied, disables caching when `no_cache` is true,
/// and otherwise resolves `<git-common-dir>/norn-guard-cache/v1` via
/// `git rev-parse --git-common-dir` (falling back to `<root>/.norn-guard-cache/v1`).
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "workspace guard queries git common dir for worktree-shared cache"
)]
pub fn resolve_cache_dir(
    root: &Path,
    explicit_dir: Option<&Path>,
    no_cache: bool,
) -> Option<PathBuf> {
    if no_cache {
        return None;
    }
    if let Some(dir) = explicit_dir {
        return Some(dir.to_path_buf());
    }
    let output = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--git-common-dir"])
        .output()
        .ok();
    if let Some(output) = output
        && output.status.success()
        && let Ok(text) = String::from_utf8(output.stdout)
    {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let raw = PathBuf::from(trimmed);
            let common = if raw.is_absolute() {
                raw
            } else {
                root.join(raw)
            };
            return Some(common.join("norn-guard-cache").join("v1"));
        }
    }
    Some(root.join(".norn-guard-cache").join("v1"))
}

struct ModTreeCollector {
    nodes: Vec<ModNode>,
    parse_error: Option<syn::Error>,
}

impl<'ast> Visit<'ast> for ModTreeCollector {
    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        let (direct_paths, conditional_paths) = match extract_path_attrs_raw(&node.attrs) {
            Ok(paths) => paths,
            Err(err) => {
                if self.parse_error.is_none() {
                    self.parse_error = Some(err);
                }
                return;
            }
        };
        let test_only = has_cfg_test(&node.attrs);
        let name = node.ident.to_string();
        if node.content.is_none() {
            self.nodes.push(ModNode {
                name,
                test_only,
                direct_paths,
                conditional_paths,
                children: None,
            });
            return;
        }
        let mut child_collector = Self {
            nodes: Vec::new(),
            parse_error: None,
        };
        syn::visit::visit_item_mod(&mut child_collector, node);
        if let Some(err) = child_collector.parse_error {
            if self.parse_error.is_none() {
                self.parse_error = Some(err);
            }
            return;
        }
        self.nodes.push(ModNode {
            name,
            test_only,
            direct_paths,
            conditional_paths,
            children: Some(child_collector.nodes),
        });
    }
}

pub(crate) fn extract_mod_tree(file: &syn::File) -> Result<Vec<ModNode>, syn::Error> {
    let mut collector = ModTreeCollector {
        nodes: Vec::new(),
        parse_error: None,
    };
    collector.visit_file(file);
    if let Some(err) = collector.parse_error {
        return Err(err);
    }
    Ok(collector.nodes)
}

fn push_unique(out: &mut Vec<PathBuf>, path: PathBuf) {
    if !out.contains(&path) {
        out.push(path);
    }
}

fn resolve_nodes(
    nodes: &[ModNode],
    dir: &Path,
    file_dir: &Path,
    dir_stack: &mut Vec<Vec<PathBuf>>,
    test_depth: usize,
    out: &mut Vec<ModDecl>,
) {
    for node in nodes {
        let test_only = node.test_only || test_depth > 0;
        let current = dir_stack.last();
        if let Some(children) = &node.children {
            let mut next_dirs = Vec::new();
            for explicit in node.direct_paths.iter().chain(&node.conditional_paths) {
                if let Some(dirs) = current {
                    for base in dirs {
                        push_unique(&mut next_dirs, base.join(explicit));
                    }
                } else {
                    push_unique(&mut next_dirs, file_dir.join(explicit));
                }
            }
            if node.direct_paths.is_empty() {
                if let Some(dirs) = current {
                    for base in dirs {
                        push_unique(&mut next_dirs, base.join(&node.name));
                    }
                } else {
                    push_unique(&mut next_dirs, dir.join(&node.name));
                }
            }
            dir_stack.push(next_dirs);
            let next_depth = if node.test_only {
                test_depth.saturating_add(1)
            } else {
                test_depth
            };
            resolve_nodes(children, dir, file_dir, dir_stack, next_depth, out);
            dir_stack.pop();
        } else {
            let mut candidates = Vec::new();
            for explicit in node.direct_paths.iter().chain(&node.conditional_paths) {
                if let Some(dirs) = current {
                    for base in dirs {
                        push_unique(&mut candidates, base.join(explicit));
                    }
                } else {
                    push_unique(&mut candidates, file_dir.join(explicit));
                }
            }
            if node.direct_paths.is_empty() {
                if let Some(dirs) = current {
                    for base in dirs {
                        push_unique(&mut candidates, base.join(format!("{}.rs", node.name)));
                        push_unique(&mut candidates, base.join(&node.name).join("mod.rs"));
                    }
                } else {
                    push_unique(&mut candidates, dir.join(format!("{}.rs", node.name)));
                    push_unique(&mut candidates, dir.join(&node.name).join("mod.rs"));
                }
            }
            out.push(ModDecl {
                candidates,
                test_only,
            });
        }
    }
}

pub(crate) fn resolve_mod_tree(path: &Path, tree: &[ModNode]) -> Vec<ModDecl> {
    let file_dir = path.parent().unwrap_or_else(|| Path::new(""));
    let mod_rs = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|name| matches!(name, "lib.rs" | "main.rs" | "mod.rs" | "build.rs"));
    let dir = if mod_rs {
        file_dir.to_path_buf()
    } else {
        file_dir.join(path.file_stem().unwrap_or_default())
    };
    let mut dir_stack = Vec::new();
    let mut out = Vec::new();
    resolve_nodes(tree, &dir, file_dir, &mut dir_stack, 0, &mut out);
    out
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
    let (non_test_counts_map, non_test_inner) =
        count_file(&syntax, false).map_err(|err| ScanError::Parse(path.to_path_buf(), err))?;
    let (as_test_counts_map, as_test_inner) =
        count_file(&syntax, true).map_err(|err| ScanError::Parse(path.to_path_buf(), err))?;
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
    })
}

fn cache_entry_path(cache_dir: &Path, hash_hex: &str) -> PathBuf {
    let prefix = hash_hex.get(..2).unwrap_or("00");
    cache_dir.join(prefix).join(format!("{hash_hex}.json"))
}

fn read_cached_summary<T: DeserializeOwned>(cache_dir: &Path, hash_hex: &str) -> Option<T> {
    let path = cache_entry_path(cache_dir, hash_hex);
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_cached_summary(cache_dir: &Path, hash_hex: &str, summary: &impl Serialize) {
    let final_path = cache_entry_path(cache_dir, hash_hex);
    let Some(parent) = final_path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(text) = serde_json::to_string(summary) else {
        return;
    };
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".tmp-{hash_hex}-{}-{seq}", std::process::id());
    let tmp_path = parent.join(tmp_name);
    if std::fs::write(&tmp_path, text.as_bytes()).is_err() {
        drop(std::fs::remove_file(&tmp_path));
        return;
    }
    if std::fs::rename(&tmp_path, &final_path).is_err() {
        drop(std::fs::remove_file(&tmp_path));
    }
}

fn scan_or_load_file<T: DeserializeOwned + Serialize>(
    abs_path: &Path,
    cache_dir: Option<&Path>,
    hits: &AtomicUsize,
    misses: &AtomicUsize,
    summarize: &impl Fn(&Path, &str) -> Result<T, ScanError>,
    valid: &impl Fn(&T) -> bool,
) -> Result<T, ScanError> {
    let bytes =
        std::fs::read(abs_path).map_err(|err| ScanError::Io(abs_path.to_path_buf(), err))?;
    let hash_hex = cache_dir.map(|_| hex::encode(Sha256::digest(&bytes)));
    if let (Some(dir), Some(hash)) = (cache_dir, hash_hex.as_deref())
        && let Some(cached) = read_cached_summary(dir, hash).filter(valid)
    {
        hits.fetch_add(1, Ordering::Relaxed);
        return Ok(cached);
    }
    let text = String::from_utf8(bytes).map_err(|err| {
        ScanError::Io(
            abs_path.to_path_buf(),
            std::io::Error::new(std::io::ErrorKind::InvalidData, err),
        )
    })?;
    let summary = summarize(abs_path, &text)?;
    misses.fetch_add(1, Ordering::Relaxed);
    if let (Some(dir), Some(hash)) = (cache_dir, hash_hex.as_deref()) {
        write_cached_summary(dir, hash, &summary);
    }
    Ok(summary)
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

fn is_non_owner_src_file(rel: &Path) -> bool {
    let parts: Vec<&str> = rel
        .components()
        .filter_map(|part| match part {
            Component::Normal(segment) => segment.to_str(),
            Component::Prefix(_)
            | Component::RootDir
            | Component::CurDir
            | Component::ParentDir => None,
        })
        .collect();
    matches!(parts.as_slice(), ["crates", krate, "src", ..] if *krate != RAW_JSON_BYTES_OWNER)
}

fn aggregate_metrics(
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

        if is_non_owner_src_file(rel) && !summary.raw_json_calls.is_empty() {
            let abs = root.join(rel);
            for call in &summary.raw_json_calls {
                raw_json_set.insert(format!("{}: {call}", abs.display()));
            }
        }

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
    let (summaries, stats) = scan_cached_files(root, cache_dir, scan_source_summary, |summary| {
        summary.schema == CACHE_SCHEMA_VERSION
    })?;
    Ok((aggregate_metrics(root, &summaries)?, stats))
}

pub(crate) fn scan_cached_files<T: DeserializeOwned + Serialize + Send>(
    root: &Path,
    cache_dir: Option<&Path>,
    summarize: impl Fn(&Path, &str) -> Result<T, ScanError> + Sync,
    valid: impl Fn(&T) -> bool + Sync,
) -> Result<(BTreeMap<PathBuf, T>, ScanStats), ScanError> {
    let walker = walkdir::WalkDir::new(root.join("crates"))
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| entry.file_name() != "target");
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in walker {
        let entry = entry.map_err(ScanError::Walk)?;
        let path = entry.path();
        if entry.file_type().is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path.to_path_buf());
        }
    }

    let total_files = files.len();
    let workers = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(total_files.max(1));
    let next_index = AtomicUsize::new(0);
    let hits = AtomicUsize::new(0);
    let misses = AtomicUsize::new(0);

    let per_worker: Vec<Result<Vec<(PathBuf, T)>, ScanError>> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            handles.push(scope.spawn(|| {
                let mut local = Vec::new();
                loop {
                    let idx = next_index.fetch_add(1, Ordering::Relaxed);
                    let Some(abs_path) = files.get(idx) else {
                        break;
                    };
                    let summary =
                        scan_or_load_file(abs_path, cache_dir, &hits, &misses, &summarize, &valid)?;
                    let rel = abs_path
                        .strip_prefix(root)
                        .unwrap_or(abs_path)
                        .to_path_buf();
                    local.push((rel, summary));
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
    for batch in per_worker {
        for (rel, summary) in batch? {
            summaries.insert(rel, summary);
        }
    }

    let stats = ScanStats {
        files_scanned: total_files,
        cache_hits: hits.load(Ordering::Relaxed),
        cache_misses: misses.load(Ordering::Relaxed),
        workers,
        cache_dir: cache_dir.map(|dir| dir.display().to_string()),
    };
    Ok((summaries, stats))
}
