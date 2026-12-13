//! Binary and WebAssembly artifact size budget enforcement.
//!
//! Reads shrink-only byte ceilings from `crates/norn-skeleton-guard/size-budgets.toml`
//! and checks any built artifacts present on disk (or a single `--check <path>`
//! target), skipping unbuilt artifacts cleanly and failing hard when a built
//! artifact exceeds its budget.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use walkdir::WalkDir;

use crate::workspace_policy::read;
use crate::{Violation, violation};

/// Default repository-relative path to the size budget manifest.
pub(crate) const MANIFEST: &str = "crates/norn-skeleton-guard/size-budgets.toml";
/// Guard name for directory byte budgets in `norn-gate check`.
pub(crate) const FIXTURE_GUARD: &str = "fixture-byte-budget";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct SizeBudgetManifest {
    artifact: Vec<BudgetEntry>,
    #[serde(default)]
    directory: Vec<BudgetEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct BudgetEntry {
    name: String,
    max_bytes: u64,
    paths: Vec<String>,
}

fn validate_entries(entries: &[BudgetEntry], kind: &str, label: &str) -> Result<(), String> {
    let mut names = BTreeMap::new();
    for entry in entries {
        if entry.name.trim().is_empty()
            || entry.max_bytes == 0
            || entry.paths.is_empty()
            || entry.paths.iter().any(|path| path.trim().is_empty())
        {
            return Err(format!(
                "{label}: {kind} {:?} needs a non-empty name, positive max_bytes, and paths",
                entry.name
            ));
        }
        let name = &entry.name;
        if names.insert(name.as_str(), entry.max_bytes).is_some() {
            return Err(format!("{label}: duplicate {kind} {name:?}"));
        }
    }
    Ok(())
}

fn parse_manifest(text: &str, label: &str) -> Result<SizeBudgetManifest, String> {
    let manifest: SizeBudgetManifest =
        toml::from_str(text).map_err(|err| format!("{label}: {err}"))?;
    validate_entries(&manifest.artifact, "artifact", label)?;
    validate_entries(&manifest.directory, "directory", label)?;
    Ok(manifest)
}

fn normalize_slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn matches_rel_path(rel: &str, pattern: &str) -> bool {
    if rel == pattern {
        return true;
    }
    let Some(prefix) = rel.strip_suffix(pattern) else {
        return false;
    };
    prefix.ends_with('/')
}

fn matches_artifact(entry: &BudgetEntry, root: &Path, candidate: &Path) -> bool {
    let rel = candidate
        .strip_prefix(root)
        .map_or_else(|_| normalize_slashes(candidate), normalize_slashes);
    if entry
        .paths
        .iter()
        .any(|path| matches_rel_path(&rel, path.as_str()))
    {
        return true;
    }
    candidate
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|name| name == entry.name)
}

fn expand_dir_pattern(root: &Path, pattern: &str) -> Result<Vec<PathBuf>, String> {
    if pattern.starts_with('/') || pattern.is_empty() {
        return Err(format!("invalid directory pattern {pattern:?}"));
    }
    let mut dirs = vec![root.to_path_buf()];
    for segment in pattern.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(format!("invalid directory pattern {pattern:?}"));
        }
        let mut next = Vec::new();
        for dir in dirs {
            if !dir.is_dir() {
                continue;
            }
            if segment == "*" {
                let entries = std::fs::read_dir(&dir)
                    .map_err(|err| format!("read {}: {err}", dir.display()))?;
                for entry in entries {
                    let entry = entry.map_err(|err| format!("read {}: {err}", dir.display()))?;
                    let path = entry.path();
                    if path.is_dir() {
                        next.push(path);
                    }
                }
            } else {
                let candidate = dir.join(segment);
                if candidate.is_dir() {
                    next.push(candidate);
                }
            }
        }
        next.sort();
        dirs = next;
    }
    Ok(dirs)
}

fn directory_bytes(root: &Path, paths: &[String]) -> Result<u64, String> {
    let mut seen = BTreeSet::new();
    let mut total = 0u64;
    for pattern in paths {
        for dir in expand_dir_pattern(root, pattern)? {
            for entry in WalkDir::new(&dir).sort_by_file_name() {
                let entry = entry.map_err(|err| format!("walk {}: {err}", dir.display()))?;
                if !entry.file_type().is_file() {
                    continue;
                }
                let len = entry
                    .metadata()
                    .map_err(|err| format!("stat {}: {err}", entry.path().display()))?
                    .len();
                if seen.insert(entry.into_path()) {
                    total = total.saturating_add(len);
                }
            }
        }
    }
    Ok(total)
}

fn check_file(
    entry: &BudgetEntry,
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

fn check_directory(
    root: &Path,
    entry: &BudgetEntry,
    passed: &mut Vec<String>,
    failed: &mut Vec<String>,
) -> Result<(), String> {
    let bytes = directory_bytes(root, &entry.paths)?;
    let max = entry.max_bytes;
    let name = &entry.name;
    let display = entry.paths.join(", ");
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

/// Checks directory byte budgets in `size-budgets.toml` for `norn-gate check`.
pub(crate) fn check_directories(root: &Path) -> Result<Vec<Violation>, String> {
    let manifest_path = root.join(MANIFEST);
    let manifest = parse_manifest(&read(&manifest_path)?, MANIFEST)?;
    let mut violations = Vec::new();
    for entry in &manifest.directory {
        let bytes = directory_bytes(root, &entry.paths)?;
        if bytes > entry.max_bytes {
            let name = &entry.name;
            let max = entry.max_bytes;
            let display = entry.paths.join(", ");
            let message =
                format!("{MANIFEST}: {name} ({display}): {bytes} bytes exceeds budget {max} bytes");
            violations.push(violation(FIXTURE_GUARD, message));
        }
    }
    Ok(violations)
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
    for entry in &manifest.directory {
        check_directory(root, entry, &mut passed, &mut failed)?;
    }
    Ok((passed, failed))
}

fn check_monotonic(
    kind: &str,
    prev: &[BudgetEntry],
    now: &[BudgetEntry],
    out: &mut Vec<Violation>,
) {
    let by_name: BTreeMap<&str, &BudgetEntry> = now
        .iter()
        .map(|entry| (entry.name.as_str(), entry))
        .collect();
    for entry in prev {
        let name = &entry.name;
        let Some(&current) = by_name.get(name.as_str()) else {
            out.push(violation(
                "baseline-removed-entry",
                format!("{MANIFEST}: {kind} {name:?} was removed"),
            ));
            continue;
        };
        let ceiling = current.max_bytes;
        if ceiling > entry.max_bytes {
            let prev_max = entry.max_bytes;
            out.push(violation(
                "baseline-raised-count",
                format!("{MANIFEST}.{name}: ceiling rose from {prev_max} to {ceiling}"),
            ));
        }
        for path in &entry.paths {
            if !current.paths.contains(path) {
                out.push(violation(
                    "baseline-removed-entry",
                    format!("{MANIFEST}.{name}: path {path:?} was removed"),
                ));
            }
        }
    }
}

/// Verifies that size budget ceilings only shrink relative to `old`.
pub(crate) fn monotonic(old: &str, current: &str) -> Result<Vec<Violation>, String> {
    let prev = parse_manifest(old, MANIFEST)?;
    let now = parse_manifest(current, MANIFEST)?;
    let mut out = Vec::new();
    check_monotonic("artifact", &prev.artifact, &now.artifact, &mut out);
    check_monotonic("directory", &prev.directory, &now.directory, &mut out);
    Ok(out)
}

/// Runs `norn-gate size-budget [--manifest PATH] [--check PATH]`.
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
mod tests {
    use hegel::{Database, HealthCheck, Hegel, Settings, generators as gs};

    use super::*;

    #[test]
    fn enforces_budgets_and_shrink_only_ceilings() {
        Hegel::new(|tc| {
            let (bin_cap, dir_cap, next_cap, bin_size) = tc.draw(hegel::tuples!(
                gs::integers::<u64>().min_value(1).max_value(16),
                gs::integers::<u64>().min_value(1).max_value(16),
                gs::integers::<u64>().min_value(1).max_value(20),
                gs::optional(gs::integers::<usize>().max_value(20))
            ));
            let (use_target, drop_alt, drop_dir, slash) = tc.draw(hegel::tuples!(
                gs::booleans(),
                gs::booleans(),
                gs::booleans(),
                gs::booleans()
            ));
            let dir_sizes = tc.draw(gs::vecs(gs::integers::<usize>().max_value(10)).max_size(3));
            let dir = tempfile::tempdir().unwrap();
            let (root, manifest) = (dir.path(), dir.path().join("b.toml"));
            let dir_toml = format!("[[directory]]\nname = \"fx\"\nmax_bytes = {dir_cap}\npaths = [\"crates/*/fx\"]\n");
            let sample = format!("[[artifact]]\nname = \"norn\"\nmax_bytes = {bin_cap}\npaths = [\"target/norn\", \"alt/norn\"]\n{dir_toml}");
            std::fs::write(&manifest, &sample).unwrap();
            std::fs::create_dir_all(root.join("crates/a/fx")).unwrap();
            for (i, &n) in dir_sizes.iter().enumerate() {
                std::fs::write(root.join(format!("crates/a/fx/f{i}")), vec![b'y'; n]).unwrap();
            }
            if let Some(n) = bin_size {
                std::fs::create_dir_all(root.join("target")).unwrap();
                std::fs::write(root.join("target/norn"), vec![b'x'; n]).unwrap();
            }
            let use_target = use_target && bin_size.is_some();
            let target = use_target.then_some(Path::new("target/norn"));
            let (p, f) = check_manifest(root, &manifest, target).unwrap();
            let over = bin_size.is_some_and(|n| u64::try_from(n).unwrap() > bin_cap);
            let total = dir_sizes.iter().fold(0_u64, |a, &n| a.saturating_add(u64::try_from(n).unwrap()));
            let want = if use_target {
                if over { (0, 1) } else { (1, 0) }
            } else {
                (
                    usize::from(bin_size.is_some() && !over).saturating_add(usize::from(total <= dir_cap)),
                    usize::from(over).saturating_add(usize::from(total > dir_cap)),
                )
            };
            assert_eq!((p.len(), f.len()), want);
            let rel = format!("{}target/norn", if slash { "x/" } else { "x-" });
            assert_eq!(matches_rel_path(&rel, "target/norn"), slash);
            let paths = if drop_alt { "[\"target/norn\"]" } else { "[\"target/norn\", \"alt/norn\"]" };
            let next = format!("[[artifact]]\nname = \"norn\"\nmax_bytes = {next_cap}\npaths = {paths}\n{}", if drop_dir { "" } else { &dir_toml });
            let rules: Vec<&str> = monotonic(&sample, &next).unwrap().into_iter().map(|v| v.rule).collect();
            let want_rules: Vec<&str> = [
                (next_cap > bin_cap, "baseline-raised-count"),
                (drop_alt, "baseline-removed-entry"),
                (drop_dir, "baseline-removed-entry"),
            ]
            .into_iter()
            .filter_map(|(on, r)| on.then_some(r))
            .collect();
            assert_eq!(rules, want_rules);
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
