//! Byte ceilings for tracked and unignored Markdown paths.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind};
use std::path::Path;
use std::process::Command;

use serde::Deserialize;

use crate::{Violation, violation};

/// Path of the Markdown baseline, relative to the workspace root.
pub const MARKDOWN_BASELINE: &str = "crates/norn-skeleton-guard/md-doc-baseline.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Baseline {
    editable: BTreeMap<String, u64>,
    shrink_only: BTreeMap<String, u64>,
}

#[expect(
    clippy::disallowed_methods,
    reason = "workspace guard uses Git to enumerate tracked and unignored files"
)]
fn markdown_paths(root: &Path) -> io::Result<String> {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "--full-name",
            "-z",
            "--",
            ":(icase)*.md",
        ])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "list Markdown files: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    String::from_utf8(output.stdout).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
}

/// Reject unlisted files and byte counts above the ceiling. With `ratchet`,
/// removed files must drop their entries and strict ceilings must match the
/// current size, immediately locking in any shrinkage.
pub fn check_markdown_docs(
    root: &Path,
    baseline: &str,
    ratchet: bool,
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

    let paths = markdown_paths(root)?;
    let mut seen = BTreeSet::new();
    let mut violations = Vec::new();
    for path in paths.split_terminator('\0') {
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
