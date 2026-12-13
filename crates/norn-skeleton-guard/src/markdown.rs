//! Byte ceilings for tracked and unignored Markdown paths.

use crate::workspace_files::{Entry, list};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind};
use std::path::Path;

use serde::Deserialize;

use crate::{Violation, violation};

/// Path of the Markdown baseline, relative to the workspace root.
pub const MARKDOWN_BASELINE: &str = "crates/norn-skeleton-guard/md-doc-baseline.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Baseline {
    pub(crate) editable: BTreeMap<String, u64>,
    pub(crate) shrink_only: BTreeMap<String, u64>,
}

/// Reject unlisted files and byte counts above the ceiling. With `ratchet`,
/// removed files must drop their entries and strict ceilings must match the
/// current size, immediately locking in any shrinkage.
pub fn check_markdown_docs(
    root: &Path,
    baseline: &str,
    ratchet: bool,
) -> io::Result<Vec<Violation>> {
    let files = list(root).map_err(io::Error::other)?;
    check_files(root, baseline, ratchet, &files)
}

fn check_expression_profile(text: &str, violations: &mut Vec<Violation>) {
    for marker in [
        "<!-- profile:start -->",
        "<!-- profile:end -->",
        "norn-core/1",
        "norn-core-decision/1",
    ] {
        if !text.contains(marker) {
            violations.push(violation(
                "documentation-profile",
                format!("crates/norn-expr/README.md: missing {marker}"),
            ));
        }
    }
}

pub(crate) fn check_files(
    root: &Path,
    baseline: &str,
    ratchet: bool,
    files: &[Entry],
) -> io::Result<Vec<Violation>> {
    let baseline: Baseline = serde_json::from_str(baseline)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    if baseline
        .editable
        .keys()
        .any(|path| baseline.shrink_only.contains_key(path))
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Markdown path appears in both baseline sections",
        ));
    }

    let links =
        regex::Regex::new(r"\]\(([^\s():#?]+)(?:[#?][^)]*)?\)").map_err(io::Error::other)?;
    let scripts = regex::Regex::new(r"(?:`| )(scripts/[a-zA-Z0-9_./-]+\.(?:sh|py))\b")
        .map_err(io::Error::other)?;
    let mut seen = BTreeSet::new();
    let mut violations = Vec::new();
    for path in files
        .iter()
        .map(|entry| entry.path.as_str())
        .filter(|path| {
            Path::new(path)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        })
    {
        let metadata = match root.join(path).symlink_metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if !seen.insert(path) {
            continue;
        }
        if !metadata.is_file() {
            violations.push(violation(
                "markdown-file-type",
                format!("{path}: expected a regular file"),
            ));
            continue;
        }
        if !path.starts_with("vendor/") && !path.starts_with("third_party/") {
            let text = std::fs::read_to_string(root.join(path))?;
            if path == "crates/norn-expr/README.md" {
                check_expression_profile(&text, &mut violations);
            }
            let parent = Path::new(path).parent().unwrap_or_else(|| Path::new(""));
            for (pattern, base) in [(&links, parent), (&scripts, Path::new(""))] {
                for capture in pattern.captures_iter(&text) {
                    if let Some(target) = capture.get(1).map(|m| m.as_str())
                        && !target.starts_with('/')
                        && !root.join(base).join(target).try_exists()?
                    {
                        violations.push(violation(
                            "documentation-path",
                            format!("{path}: missing local target {target}"),
                        ));
                    }
                }
            }
        }
        let bytes = metadata.len();
        let strict = baseline.shrink_only.get(path);
        match strict.or_else(|| baseline.editable.get(path)) {
            None => violations.push(violation(
                "markdown-unlisted",
                format!("{path}: new Markdown path"),
            )),
            Some(&ceiling) if bytes > ceiling => violations.push(violation(
                "markdown-ceiling",
                format!("{path}: {bytes} bytes exceeds the {ceiling}-byte ceiling"),
            )),
            Some(&ceiling) if ratchet && strict.is_some() && bytes < ceiling => {
                violations.push(violation(
                    "markdown-ratchet",
                    format!("{path}: lower the ceiling from {ceiling} to {bytes} bytes"),
                ));
            }
            Some(_) => {}
        }
    }
    if ratchet {
        for path in baseline.editable.keys().chain(baseline.shrink_only.keys()) {
            if !seen.contains(path.as_str()) {
                violations.push(violation(
                    "markdown-ratchet",
                    format!("{path}: remove the baseline entry"),
                ));
            }
        }
    }
    Ok(violations)
}
