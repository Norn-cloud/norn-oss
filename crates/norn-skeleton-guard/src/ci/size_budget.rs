//! Binary and WebAssembly artifact size budget enforcement.
//!
//! Reads shrink-only byte ceilings from `crates/norn-skeleton-guard/size-budgets.toml`
//! and checks any built artifacts present on disk (or a single `--check <path>`
//! target), skipping unbuilt artifacts cleanly and failing hard when a built
//! artifact exceeds its budget.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::workspace_policy::read;
use crate::{Violation, violation};

/// Default repository-relative path to the size budget manifest.
pub(crate) const MANIFEST: &str = "crates/norn-skeleton-guard/size-budgets.toml";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct SizeBudgetManifest {
    artifact: Vec<ArtifactBudget>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct ArtifactBudget {
    name: String,
    max_bytes: u64,
    paths: Vec<String>,
}

fn parse_manifest(text: &str, label: &str) -> Result<SizeBudgetManifest, String> {
    let manifest: SizeBudgetManifest =
        toml::from_str(text).map_err(|err| format!("{label}: {err}"))?;
    let mut names = BTreeMap::new();
    for entry in &manifest.artifact {
        if entry.name.trim().is_empty()
            || entry.max_bytes == 0
            || entry.paths.is_empty()
            || entry.paths.iter().any(|path| path.trim().is_empty())
        {
            return Err(format!(
                "{label}: artifact {:?} needs a non-empty name, positive max_bytes, and paths",
                entry.name
            ));
        }
        let name = &entry.name;
        if names.insert(name.as_str(), entry.max_bytes).is_some() {
            return Err(format!("{label}: duplicate artifact {name:?}"));
        }
    }
    Ok(manifest)
}

fn normalize_slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn matches_artifact(entry: &ArtifactBudget, root: &Path, candidate: &Path) -> bool {
    let rel = candidate
        .strip_prefix(root)
        .map_or_else(|_| normalize_slashes(candidate), normalize_slashes);
    if entry
        .paths
        .iter()
        .any(|path| path.as_str() == rel || rel.ends_with(path.as_str()))
    {
        return true;
    }
    candidate
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|name| name == entry.name)
}

fn check_file(
    entry: &ArtifactBudget,
    path: &Path,
    display: &str,
    passed: &mut Vec<String>,
    failed: &mut Vec<String>,
) -> Result<(), String> {
    let bytes = std::fs::metadata(path)
        .map_err(|err| format!("stat {}: {err}", path.display()))?
        .len();
    let max = entry.max_bytes;
    let name = &entry.name;
    if bytes <= max {
        let line = format!("size-budget OK: {name} ({display}): {bytes} / {max} bytes");
        passed.push(line);
    } else {
        let line = format!(
            "size-budget FAIL: {name} ({display}): {bytes} bytes exceeds budget {max} bytes"
        );
        failed.push(line);
    }
    Ok(())
}

/// Checks built artifacts against `manifest_path`, returning `(passed, failed)` lines.
pub fn check_manifest(
    root: &Path,
    manifest_path: &Path,
    target: Option<&Path>,
) -> Result<(Vec<String>, Vec<String>), String> {
    let resolved = if manifest_path.is_absolute() {
        manifest_path.to_path_buf()
    } else {
        root.join(manifest_path)
    };
    let label = manifest_path.display().to_string();
    let manifest = parse_manifest(&read(&resolved)?, &label)?;
    let mut passed = Vec::new();
    let mut failed = Vec::new();
    if let Some(target) = target {
        let abs: PathBuf = if target.is_absolute() {
            target.to_path_buf()
        } else {
            root.join(target)
        };
        let Some(entry) = manifest
            .artifact
            .iter()
            .find(|entry| matches_artifact(entry, root, &abs))
        else {
            return Err(format!(
                "{label}: no size budget entry matches {}",
                target.display()
            ));
        };
        let display = target.display().to_string();
        if abs.is_file() {
            check_file(entry, &abs, &display, &mut passed, &mut failed)?;
        } else {
            let name = &entry.name;
            let line = format!("size-budget SKIP: {name} ({display}): not built");
            passed.push(line);
        }
        return Ok((passed, failed));
    }
    for entry in &manifest.artifact {
        for rel in &entry.paths {
            let abs = root.join(rel);
            if abs.is_file() {
                check_file(entry, &abs, rel, &mut passed, &mut failed)?;
            }
        }
    }
    Ok((passed, failed))
}

/// Verifies that size budget ceilings only shrink relative to `old`.
pub(crate) fn monotonic(old: &str, current: &str) -> Result<Vec<Violation>, String> {
    let prev = parse_manifest(old, MANIFEST)?;
    let now = parse_manifest(current, MANIFEST)?;
    let by_name: BTreeMap<&str, u64> = now
        .artifact
        .iter()
        .map(|entry| (entry.name.as_str(), entry.max_bytes))
        .collect();
    let mut findings = Vec::new();
    for entry in prev.artifact {
        let name = &entry.name;
        let Some(&ceiling) = by_name.get(name.as_str()) else {
            findings.push(violation(
                "baseline-removed-entry",
                format!("{MANIFEST}: artifact {name:?} was removed"),
            ));
            continue;
        };
        if ceiling > entry.max_bytes {
            let prev_max = entry.max_bytes;
            findings.push(violation(
                "baseline-raised-count",
                format!("{MANIFEST}.{name}: ceiling rose from {prev_max} to {ceiling}"),
            ));
        }
    }
    Ok(findings)
}

/// Runs `norn-guard size-budget [--manifest PATH] [--check PATH]`.
pub fn run(root: &Path, manifest: Option<&Path>, check: Option<&Path>) -> Result<bool, String> {
    let manifest_path = manifest.unwrap_or_else(|| Path::new(MANIFEST));
    let (passed, failed) = check_manifest(root, manifest_path, check)?;
    let mut stdout = io::stdout().lock();
    if passed.is_empty() && failed.is_empty() {
        writeln!(
            stdout,
            "size-budget: no budgeted artifacts built in this job"
        )
        .map_err(|err| format!("output error: {err}"))?;
    } else {
        for line in &passed {
            writeln!(stdout, "{line}").map_err(|err| format!("output error: {err}"))?;
        }
    }
    if !failed.is_empty() {
        let mut stderr = io::stderr().lock();
        for line in &failed {
            writeln!(stderr, "{line}").map_err(|err| format!("output error: {err}"))?;
        }
    }
    Ok(failed.is_empty())
}

#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::*;
    #[test] fn enforces_budgets_and_shrink_only_ceilings() -> Result<(), Box<dyn std::error::Error>> {
        let (dir, sample) = (tempfile::tempdir()?, "[[artifact]]\nname = \"norn\"\nmax_bytes = 10\npaths = [\"target/release/norn\"]\n[[artifact]]\nname = \"w\"\nmax_bytes = 8\npaths = [\"target/w\"]\n");
        let (root, manifest, bin) = (dir.path(), dir.path().join("b.toml"), dir.path().join("target/release/norn"));
        std::fs::write(&manifest, sample)?; std::fs::create_dir_all(root.join("target/release"))?;
        for (bytes, target, want) in [(None, None, (0, 0)), (None, Some("target/release/norn"), (1, 0)), (Some(b"0123456789".as_slice()), None, (1, 0)), (Some(b"01234567890".as_slice()), Some("target/release/norn"), (0, 1))] { if let Some(d) = bytes { std::fs::write(&bin, d)?; } else if bin.exists() { std::fs::remove_file(&bin)?; } let (p, f) = check_manifest(root, &manifest, target.map(Path::new))?; assert_eq!((p.len(), f.len()), want); }
        for (next, want) in [(sample.replace("10", "9"), None), (sample.replace("10", "11"), Some("baseline-raised-count")), ("[[artifact]]\nname = \"norn\"\nmax_bytes = 10\npaths = [\"target/release/norn\"]\n".to_owned(), Some("baseline-removed-entry"))] { assert_eq!(monotonic(sample, &next)?.first().map(|v| v.rule), want); }
        Ok(()) }
}
