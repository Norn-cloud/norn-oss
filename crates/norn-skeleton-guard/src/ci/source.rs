//! Shared Rust source scan for the workspace guard.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ra_ap_rustc_lexer::{Cursor, FrontmatterAllowed, TokenKind, strip_shebang};

use crate::lint_pin::{
    InnerLevels, LintPinCheck, check_lint_pin_with_current, current_pin_with_levels,
    inner_levels_json, measure_inner_levels,
};
use crate::loc_cap::{measure_loc, non_test_counts};
use crate::ratchet::{RatchetCounts, count_ratchets};
use crate::raw_json::{raw_json_byte_calls_parsed, raw_json_calls_in, read_raw_json_calls};
use crate::test_loc::{TestLoc, count_rust_test_loc};
use crate::{BaselineError, RAW_JSON_BYTES_OWNER, ScanError, Violation, violation};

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
    /// Non-doc Rust comments, with their source locations.
    pub rust_comments: Vec<Violation>,
    inner_levels: InnerLevels,
}

impl SourceMetrics {
    pub(crate) fn from_parts(
        non_test: BTreeMap<String, usize>,
        rust_test: TestLoc,
        ratchets: RatchetCounts,
        raw_json_calls: Vec<String>,
        rust_comments: Vec<Violation>,
        inner_levels: InnerLevels,
    ) -> Self {
        Self {
            non_test,
            rust_test,
            ratchets,
            raw_json_calls,
            rust_comments,
            inner_levels,
        }
    }

    /// Completes a prepared lint pin check using the scanned Rust lint levels.
    pub fn finish_lint_pin(&self, prepared: LintPinCheck) -> Result<Vec<Violation>, BaselineError> {
        prepared.finish(&inner_levels_json(&self.inner_levels))
    }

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
        rust_comments: sources
            .iter()
            .flat_map(|(path, source)| rust_comments(path, &source.text))
            .collect(),
        inner_levels: measure_inner_levels(root, &sources)?,
    })
}

/// Scans non-doc Rust comments as `(line_number, kind)` pairs.
pub(crate) fn scan_rust_comments(text: &str) -> Vec<(usize, &'static str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let body = text
        .get(strip_shebang(text).unwrap_or_default()..)
        .unwrap_or(text);
    let mut cursor = Cursor::new(body, FrontmatterAllowed::Yes);
    let mut previous = text;
    let mut line = 1usize;
    let mut hits = Vec::new();
    loop {
        let remaining = cursor.as_str();
        let token = cursor.advance_token();
        let comment = remaining.get(..usize::try_from(token.len).unwrap_or_default());
        let token = token.kind;
        let kind = if matches!(token, TokenKind::LineComment { doc_style: None }) {
            if comment.and_then(crate::source_guards::allowance).is_some() {
                continue;
            }
            "line"
        } else if matches!(
            token,
            TokenKind::BlockComment {
                doc_style: None,
                ..
            }
        ) {
            "block"
        } else if token == TokenKind::Eof {
            return hits;
        } else {
            continue;
        };
        let consumed = previous.len().saturating_sub(remaining.len());
        if let Some(prefix) = previous.get(..consumed) {
            line = line.saturating_add(prefix.matches('\n').count());
        }
        previous = remaining;
        hits.push((line, kind));
    }
}

fn rust_comments(path: &Path, text: &str) -> Vec<Violation> {
    scan_rust_comments(text)
        .into_iter()
        .map(|(line, kind)| {
            violation(
                "non-doc-comment",
                format!(
                    "{}:{line}: remove the non-doc {kind} comment",
                    path.display()
                ),
            )
        })
        .collect()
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

#[cfg(test)]
mod tests {
    use hegel::{Database, HealthCheck, Hegel, Settings, generators as gs};

    use super::*;

    #[test]
    fn reports_non_doc_comments_and_ignores_docs_and_literals() {
        Hegel::new(|tc| {
            let (bom, shebang) = tc.draw(hegel::tuples!(gs::booleans(), gs::booleans()));
            let item = hegel::tuples!(
                gs::integers::<u8>().max_value(7),
                gs::text().alphabet("ab ").min_size(1).max_size(3)
            );
            let (mut lines, mut want, mut ln) = (Vec::new(), Vec::new(), 1_usize);
            if shebang {
                lines.push("#!/usr/bin/env rust-script".to_owned());
                ln = ln.saturating_add(1);
            }
            for (kind, s) in tc.draw(gs::vecs(item).max_size(8)) {
                let (code, hit, span) = match kind {
                    0 => (format!("let _ = 1; // {s}"), Some("line"), 1_usize),
                    1 => (format!("//// {s}"), Some("line"), 1),
                    2 => (format!("/* {s}\n /* nested */ */"), Some("block"), 2),
                    3 => (format!("/*** {s} */"), Some("block"), 1),
                    4 => ("/**/".to_owned(), Some("block"), 1),
                    5 => (format!("/// doc // /* {s}\n//! {s}"), None, 2),
                    6 => (format!("/** doc {s} */\n/*! {s} */"), None, 2),
                    _ => (
                        format!("let _ = (\"// /* {s}\", r#\"//\"#, b\"/*\", '/');"),
                        None,
                        1,
                    ),
                };
                if let Some(k) = hit {
                    want.push(format!(
                        "[non-doc-comment] a.rs:{ln}: remove the non-doc {k} comment"
                    ));
                }
                lines.push(code);
                ln = ln.saturating_add(span);
            }
            let body = lines.join("\n");
            let src = if bom { format!("\u{feff}{body}") } else { body };
            let got: Vec<String> = rust_comments(Path::new("a.rs"), &src)
                .into_iter()
                .map(|v| v.to_string())
                .collect();
            assert_eq!(got, want);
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
