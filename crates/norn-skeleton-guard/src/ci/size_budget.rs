//! Binary and WebAssembly artifact size budget enforcement.
//!
//! Checks the typed shrink-only byte ceilings against any built artifacts present
//! on disk (or a single `--check <path>` target), skipping unbuilt artifacts
//! cleanly and failing hard when a built artifact exceeds its budget.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::workspace_files::Entry;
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

fn directory_bytes(root: &Path, files: &[Entry], patterns: &[String]) -> Result<u64, String> {
    let mut globs = Vec::with_capacity(patterns.len());
    for pattern in patterns {
        let segments: Vec<&str> = pattern.split('/').collect();
        if pattern.starts_with('/')
            || segments
                .iter()
                .any(|segment| matches!(*segment, "" | "." | ".."))
        {
            return Err(format!("invalid directory pattern {pattern:?}"));
        }
        globs.push(segments);
    }
    let mut total = 0u64;
    for file in files {
        let parts: Vec<&str> = file.path.split('/').collect();
        let inside = |glob: &Vec<&str>| {
            parts.len() > glob.len()
                && glob
                    .iter()
                    .zip(&parts)
                    .all(|(want, part)| *want == "*" || want == part)
        };
        if !globs.iter().any(inside) {
            continue;
        }
        match root.join(&file.path).symlink_metadata() {
            Ok(meta) if meta.is_file() => total = total.saturating_add(meta.len()),
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("stat {}: {err}", file.path)),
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
    files: &[Entry],
    entry: &BudgetEntry,
    passed: &mut Vec<String>,
    failed: &mut Vec<String>,
) -> Result<(), String> {
    let bytes = directory_bytes(root, files, &entry.paths)?;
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
pub(crate) fn check_directories(root: &Path, files: &[Entry]) -> Result<Vec<Violation>, String> {
    let manifest = typed()?;
    let mut violations = Vec::new();
    for entry in &manifest.directory {
        let bytes = directory_bytes(root, files, &entry.paths)?;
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
    let files = if manifest.directory.is_empty() {
        Vec::new()
    } else {
        crate::workspace_files::list(root)?
    };
    for entry in &manifest.directory {
        check_directory(root, &files, entry, &mut passed, &mut failed)?;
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
            let root = dir.path();
            crate::baseline_shrink::git(root, &["init", "-q"]).unwrap();
            let dir_decl = format!("const DIRECTORIES: &[Budget] = &[Budget {{ name: \"fx\", max_bytes: {dir_cap}, paths: &[\"crates/*/fx\"] }}];\n");
            let sample = format!("const ARTIFACTS: &[Budget] = &[Budget {{ name: \"norn\", max_bytes: {bin_cap}, paths: &[\"target/norn\", \"alt/norn\"] }}];\n{dir_decl}");
            let manifest = parse_manifest(&sample, "sample").unwrap();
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
            let paths = if drop_alt { "&[\"target/norn\"]" } else { "&[\"target/norn\", \"alt/norn\"]" };
            let next = format!("const ARTIFACTS: &[Budget] = &[Budget {{ name: \"norn\", max_bytes: {next_cap}, paths: {paths} }}];\n{}", if drop_dir { "const DIRECTORIES: &[Budget] = &[];\n" } else { &dir_decl });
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
