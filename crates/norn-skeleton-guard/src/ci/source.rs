//! Shared Rust source scan for the workspace guard.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::lint_pin::{
    InnerLevels, check_lint_pin_with_current, current_pin_with_levels, measure_inner_levels,
};
use crate::loc_cap::{measure_loc, non_test_counts};
use crate::ratchet::{RatchetCounts, count_ratchets};
use crate::raw_json::{raw_json_byte_calls_parsed, raw_json_calls_in, read_raw_json_calls};
use crate::test_loc::{TestLoc, count_rust_test_loc};
use crate::{BaselineError, RAW_JSON_BYTES_OWNER, ScanError, Violation};

pub(crate) struct CrateSource {
    pub(crate) text: String,
    pub(crate) syntax: syn::File,
}

pub(crate) type CrateSources = BTreeMap<PathBuf, CrateSource>;

pub(crate) fn read_crate_sources(root: &Path) -> Result<CrateSources, ScanError> {
    let walker = walkdir::WalkDir::new(root.join("crates"))
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| entry.file_name() != "target");
    let mut sources = BTreeMap::new();
    for entry in walker {
        let entry = entry.map_err(ScanError::Walk)?;
        let path = entry.path();
        if !entry.file_type().is_file() || path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let text =
            std::fs::read_to_string(path).map_err(|err| ScanError::Io(path.to_path_buf(), err))?;
        let syntax =
            syn::parse_file(&text).map_err(|err| ScanError::Parse(path.to_path_buf(), err))?;
        let rel = path.strip_prefix(root).unwrap_or(path).to_path_buf();
        sources.insert(rel, CrateSource { text, syntax });
    }
    Ok(sources)
}

/// Measurements from one parse of the workspace's Rust source files.
pub struct SourceMetrics {
    /// Per-file non-test lines.
    pub non_test: BTreeMap<String, usize>,
    /// Per-package Rust test lines.
    pub rust_test: TestLoc,
    /// Per-file ratchet counts.
    pub ratchets: RatchetCounts,
    /// Raw JSON encoding outside the canonical crate.
    pub raw_json_calls: Vec<String>,
    inner_levels: InnerLevels,
}

impl SourceMetrics {
    /// Check the pinned lint floor and return the measured pin for diagnostics.
    ///
    /// # Errors
    ///
    /// Returns an error if the pin or the workspace lint configuration is invalid.
    pub fn check_lint_pin(
        &self,
        root: &Path,
        pin_json: &str,
    ) -> Result<(Vec<Violation>, serde_json::Value), BaselineError> {
        let current = current_pin_with_levels(root, &self.inner_levels)?;
        Ok((
            check_lint_pin_with_current(root, pin_json, &current)?,
            current,
        ))
    }
}

/// Compute the source metrics using one shared parse.
///
/// # Errors
///
/// Returns a scan error if sources cannot be walked, read or parsed.
pub fn source_metrics(root: &Path) -> Result<SourceMetrics, ScanError> {
    let sources = read_crate_sources(root)?;
    let loc = measure_loc(root, &sources)?;
    Ok(SourceMetrics {
        rust_test: count_rust_test_loc(root, &loc)?,
        non_test: non_test_counts(loc),
        ratchets: count_ratchets(root, &sources)?,
        raw_json_calls: workspace_raw_json_calls(root, &sources)?,
        inner_levels: measure_inner_levels(root, &sources)?,
    })
}

fn workspace_raw_json_calls(root: &Path, sources: &CrateSources) -> Result<Vec<String>, ScanError> {
    let crates_dir = root.join("crates");
    let entries =
        std::fs::read_dir(&crates_dir).map_err(|err| ScanError::Io(crates_dir.clone(), err))?;
    let mut calls = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| ScanError::Io(crates_dir.clone(), err))?;
        let src = entry.path().join("src");
        if entry.file_name() == RAW_JSON_BYTES_OWNER || !src.is_dir() {
            continue;
        }
        calls.extend(raw_json_calls_in(&src, |path| {
            let rel = path.strip_prefix(root).unwrap_or(path);
            if let Some(source) = sources.get(rel) {
                Ok(raw_json_byte_calls_parsed(&source.syntax))
            } else {
                read_raw_json_calls(path)
            }
        })?);
    }
    calls.sort();
    Ok(calls)
}
