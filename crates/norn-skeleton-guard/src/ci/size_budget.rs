//! Binary and WebAssembly artifact size budget enforcement.
//!
//! Checks the typed shrink-only byte ceilings against any built artifacts present
//! on disk (or a single `--check <path>` target), skipping unbuilt artifacts
//! cleanly and failing hard when a built artifact exceeds its budget.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use crate::{Violation, violation};

mod budgets;

/// Repository-relative path to the typed size budgets.
pub(crate) const MANIFEST: &str = "crates/norn-skeleton-guard/src/ci/size_budget/budgets.rs";
/// Guard name for directory byte budgets in `norn-gate check`.
pub(crate) const FIXTURE_GUARD: &str = "fixture-byte-budget";

struct Budget {
    name: &'static str,
    max_bytes: u64,
    paths: &'static [&'static str],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SizeBudgetManifest {
    artifact: Vec<BudgetEntry>,
    directory: Vec<BudgetEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BudgetEntry {
    name: String,
    max_bytes: u64,
    paths: Vec<String>,
}

impl From<&Budget> for BudgetEntry {
    fn from(budget: &Budget) -> Self {
        Self {
            name: budget.name.to_owned(),
            max_bytes: budget.max_bytes,
            paths: budget.paths.iter().map(|&path| path.to_owned()).collect(),
        }
    }
}

fn typed() -> Result<SizeBudgetManifest, String> {
    let manifest = SizeBudgetManifest {
        artifact: budgets::ARTIFACTS.iter().map(BudgetEntry::from).collect(),
        directory: budgets::DIRECTORIES.iter().map(BudgetEntry::from).collect(),
    };
    validate_entries(&manifest.artifact, "artifact", MANIFEST)?;
    validate_entries(&manifest.directory, "directory", MANIFEST)?;
    Ok(manifest)
}

fn entry(expr: &syn::Expr) -> Result<BudgetEntry, String> {
    let syn::Expr::Struct(budget) = expr else {
        return Err(format!("{MANIFEST}: expected Budget literals"));
    };
    let mut entry = BudgetEntry {
        name: String::new(),
        max_bytes: 0,
        paths: Vec::new(),
    };
    for field in &budget.fields {
        let syn::Member::Named(key) = &field.member else {
            continue;
        };
        let mut strings = Vec::new();
        collect_strings(&field.expr, &mut strings);
        match key.to_string().as_str() {
            "name" => entry.name = strings.concat(),
            "paths" => entry.paths = strings,
            "max_bytes" => {
                if let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Int(int),
                    ..
                }) = &field.expr
                {
                    entry.max_bytes = int.base10_parse().map_err(|err| err.to_string())?;
                }
            }
            _ => {}
        }
    }
    Ok(entry)
}

fn collect_strings(expr: &syn::Expr, out: &mut Vec<String>) {
    if let syn::Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(text),
        ..
    }) = expr
    {
        out.push(text.value());
    } else if let syn::Expr::Reference(reference) = expr {
        collect_strings(&reference.expr, out);
    } else if let syn::Expr::Array(array) = expr {
        for elem in &array.elems {
            collect_strings(elem, out);
        }
    }
}

fn parse_manifest(text: &str, label: &str) -> Result<SizeBudgetManifest, String> {
    let file = syn::parse_file(text).map_err(|err| format!("{label}: {err}"))?;
    let mut manifest = SizeBudgetManifest::default();
    for item in &file.items {
        let syn::Item::Const(item) = item else {
            continue;
        };
        let mut expr = &*item.expr;
        while let syn::Expr::Reference(reference) = expr {
            expr = &reference.expr;
        }
        let syn::Expr::Array(array) = expr else {
            continue;
        };
        let entries = array
            .elems
            .iter()
            .map(entry)
            .collect::<Result<Vec<_>, _>>()?;
        if item.ident == "ARTIFACTS" {
            manifest.artifact = entries;
        } else if item.ident == "DIRECTORIES" {
            manifest.directory = entries;
        }
    }
    validate_entries(&manifest.artifact, "artifact", label)?;
    validate_entries(&manifest.directory, "directory", label)?;
    Ok(manifest)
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

/// Checks the typed directory byte budgets for `norn-gate check`.
pub(crate) fn check_directories(root: &Path) -> Result<Vec<Violation>, String> {
    let manifest = typed()?;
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

fn check_manifest(
    root: &Path,
    manifest: &SizeBudgetManifest,
    target: Option<&Path>,
) -> Result<(Vec<String>, Vec<String>), String> {
    let label = MANIFEST;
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

/// Runs `norn-gate size-budget [--check PATH]`.
pub fn run(root: &Path, check: Option<&Path>) -> Result<bool, String> {
    let (passed, failed) = check_manifest(root, &typed()?, check)?;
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
        let sample = "const ARTIFACTS: &[Budget] = &[Budget { name: \"norn\", max_bytes: 10, paths: &[\"target/release/norn\", \"alt/norn\"] }, Budget { name: \"w\", max_bytes: 8, paths: &[\"target/w\"] }];\nconst DIRECTORIES: &[Budget] = &[Budget { name: \"fx\", max_bytes: 12, paths: &[\"crates/*/tests/fixtures\"] }];\n";
        let (dir, manifest) = (tempfile::tempdir()?, parse_manifest(sample, "sample")?);
        let (root, bin) = (dir.path(), dir.path().join("target/release/norn"));
        std::fs::create_dir_all(root.join("target/release"))?; std::fs::create_dir_all(root.join("crates/a/tests/fixtures"))?; std::fs::write(root.join("crates/a/tests/fixtures/t.json"), b"0123456789")?;
        for (bytes, target, want) in [(None, None, (1, 0)), (None, Some("target/release/norn"), (1, 0)), (Some(b"0123456789".as_slice()), None, (2, 0)), (Some(b"01234567890".as_slice()), Some("target/release/norn"), (0, 1))] { if let Some(d) = bytes { std::fs::write(&bin, d)?; } else if bin.exists() { std::fs::remove_file(&bin)?; } let (p, f) = check_manifest(root, &manifest, target.map(Path::new))?; assert_eq!((p.len(), f.len()), want); }
        std::fs::remove_file(&bin)?; std::fs::write(root.join("crates/a/tests/fixtures/t2.json"), b"012")?; assert_eq!(check_manifest(root, &manifest, None)?.1.len(), 1);
        assert!(matches_rel_path("target/release/norn", "target/release/norn")); assert!(matches_rel_path("/x/target/release/norn", "target/release/norn")); assert!(!matches_rel_path("my-target/release/norn", "target/release/norn"));
        for (next, want) in [(sample.replace("10,", "9,"), None), (sample.replace("10,", "11,"), Some("baseline-raised-count")), (sample.replace("12,", "13,"), Some("baseline-raised-count")), (sample.replace(", \"alt/norn\"", ""), Some("baseline-removed-entry")), (sample.replace("Budget { name: \"w\", max_bytes: 8, paths: &[\"target/w\"] }", ""), Some("baseline-removed-entry"))] { assert_eq!(monotonic(sample, &next)?.first().map(|v| v.rule), want); }
        assert_eq!(parse_manifest(include_str!("size_budget/budgets.rs"), MANIFEST)?, typed()?);
        Ok(()) }
}
