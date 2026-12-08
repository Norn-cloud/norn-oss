//! Per-package test LOC ceilings with a shrink-only baseline (`test-loc-baseline.json`).
//!
//! Tests are a budget. Every Rust crate under `crates/` and every TypeScript
//! package under `apps/`, `packages/` and `tools/` has a frozen ceiling on its
//! test lines. A change may not raise a package above its ceiling, so new tests
//! are paid for by deleting or condensing other tests in the same package: one
//! property or table-driven test instead of many examples, and a proof instead
//! of tests for a finite domain.
//!
//! Ceilings are keyed by package identity (the Cargo package name, the
//! `package.json` name), so moving a package keeps its ceiling. A directory
//! without a manifest name is keyed by its path.
//!
//! - A package above its ceiling fails closed (`test-loc-exceeded`).
//! - A package with test lines and no ceiling fails closed (`test-loc-unrecorded`).
//! - Measured against the base's baseline, an entry the base lacks must equal
//!   the package's measured test LOC (`test-loc-new-entry-inexact`), and
//!   `norn-guard check --only baseline-shrink-only` refuses it for a package that exists on
//!   the base.
//! - A package below its ceiling passes, so a cleanup PR needs no gated edit;
//!   the saved lines stay available to that package until a PR lowers the
//!   ceiling. `norn-guard check --only baseline-shrink-only` refuses any raised ceiling.
//!
//! # What counts as a test line
//!
//! Rust: every line of a test-support crate ([`crate::Ring::TestSupport`]);
//! otherwise the lines of crate-level integration tests
//! (`crates/<crate>/tests/**`), `#[cfg(test)]`-only module files and Cargo
//! `[[test]]` targets with their modules, plus the lines of `#[cfg(test)]`
//! items and `#[test]` functions inside every other file. The file
//! classification and `#[cfg(test)]` spans are the ones the non-test LOC cap
//! ([`crate::loc_cap`]) subtracts; the extra test sources never change it.
//!
//! TypeScript: the physical lines of every script file (`.ts`, `.tsx`, `.mts`,
//! `.cts`, `.js`, `.jsx`, `.mjs`, `.cjs`) named `*.test.*`, `*.spec.*` or
//! `*.e2e.*`, or lying under a `test`, `tests`, `__tests__` or `e2e` directory
//! of its package. Dependency, build and hidden directories are skipped.

use std::collections::BTreeMap;
use std::path::{Component, Path};

use crate::loc_cap::{ScannedFile, scan_crate_sources};
use crate::{BaselineError, Ring, ScanError, Violation, crate_rule, violation};

/// Path of the baseline, relative to the workspace root.
pub const TEST_LOC_BASELINE: &str = "crates/norn-skeleton-guard/test-loc-baseline.json";

/// Directories whose children are TypeScript packages.
pub const TS_PACKAGE_PARENTS: [&str; 3] = ["apps", "packages", "tools"];

const TS_EXTENSIONS: [&str; 8] = ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];
const TS_TEST_DIRS: [&str; 4] = ["test", "tests", "__tests__", "e2e"];
const TS_TEST_INFIXES: [&str; 3] = [".test.", ".spec.", ".e2e."];
const TS_SKIP_DIRS: [&str; 6] = [
    "node_modules",
    "dist",
    "target",
    "coverage",
    "test-results",
    "playwright-report",
];

/// Test lines per package identity.
pub type TestLoc = BTreeMap<String, usize>;

/// Parsed `test-loc-baseline.json`: per-package ceilings for each language.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TestLocBaseline {
    /// Rust ceilings, keyed by Cargo package name.
    pub rust: TestLoc,
    /// TypeScript ceilings, keyed by `package.json` name.
    pub ts: TestLoc,
}

fn normal_components(rel: &Path) -> Vec<&str> {
    rel.components()
        .filter_map(|part| match part {
            Component::Normal(segment) => segment.to_str(),
            Component::Prefix(_)
            | Component::RootDir
            | Component::CurDir
            | Component::ParentDir => None,
        })
        .collect()
}

/// The `[package] name` of `<dir>/Cargo.toml`, if it has one.
pub(crate) fn cargo_package_name(dir: &Path) -> Result<Option<String>, ScanError> {
    let manifest = dir.join("Cargo.toml");
    if !manifest.is_file() {
        return Ok(None);
    }
    let text =
        std::fs::read_to_string(&manifest).map_err(|err| ScanError::Io(manifest.clone(), err))?;
    let table = text.parse::<toml::Table>().map_err(|err| {
        ScanError::Io(
            manifest.clone(),
            std::io::Error::new(std::io::ErrorKind::InvalidData, err.to_string()),
        )
    })?;
    Ok(table
        .get("package")
        .and_then(|package| package.get("name"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned))
}

/// The `name` of `<dir>/package.json`, if it has one.
fn npm_package_name(dir: &Path) -> Result<Option<String>, ScanError> {
    let manifest = dir.join("package.json");
    if !manifest.is_file() {
        return Ok(None);
    }
    let text =
        std::fs::read_to_string(&manifest).map_err(|err| ScanError::Io(manifest.clone(), err))?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|err| {
        ScanError::Io(
            manifest.clone(),
            std::io::Error::new(std::io::ErrorKind::InvalidData, err.to_string()),
        )
    })?;
    Ok(value
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned))
}

/// Test lines per Rust crate under `<workspace_root>/crates`, keyed by Cargo
/// package name (`crates/<dir>` when the directory has none). Crates without
/// test lines are omitted.
///
/// # Errors
///
/// Returns [`ScanError`] if `crates/` cannot be walked or a file or manifest
/// cannot be read or parsed.
pub fn rust_test_loc(workspace_root: &Path) -> Result<TestLoc, ScanError> {
    count_rust_test_loc(workspace_root, &scan_crate_sources(workspace_root)?)
}

pub(crate) fn count_rust_test_loc(
    workspace_root: &Path,
    files: &[ScannedFile],
) -> Result<TestLoc, ScanError> {
    if let Err(err) = crate::loaded_crates() {
        return Err(crate::crate_table_scan_error(workspace_root, err));
    }
    let mut by_dir: BTreeMap<String, usize> = BTreeMap::new();
    let mut support_dirs: BTreeMap<String, bool> = BTreeMap::new();
    let mut keys: BTreeMap<String, String> = BTreeMap::new();
    for file in files {
        let parts = normal_components(Path::new(&file.rel));
        let ["crates", dir, _, ..] = parts.as_slice() else {
            continue;
        };
        let dir = (*dir).to_owned();
        if !keys.contains_key(&dir) {
            let name = cargo_package_name(&workspace_root.join("crates").join(&dir))?;
            let support = name
                .as_deref()
                .and_then(crate_rule)
                .is_some_and(|rule| rule.ring == Ring::TestSupport);
            support_dirs.insert(dir.clone(), support);
            keys.insert(dir.clone(), name.unwrap_or_else(|| format!("crates/{dir}")));
        }
        let lines = if support_dirs.get(&dir).copied().unwrap_or(false) {
            file.total
        } else {
            file.test_lines
        };
        let slot = by_dir.entry(dir).or_insert(0);
        *slot = slot.saturating_add(lines);
    }
    Ok(by_dir
        .into_iter()
        .filter(|(_, lines)| *lines > 0)
        .filter_map(|(dir, lines)| keys.get(&dir).map(|key| (key.clone(), lines)))
        .collect())
}

/// True when `rel` (relative to its package root) is a TypeScript test source.
#[must_use]
pub fn is_ts_test_file(rel: &Path) -> bool {
    let parts = normal_components(rel);
    let Some((name, dirs)) = parts.split_last() else {
        return false;
    };
    let script = Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| TS_EXTENSIONS.contains(&ext));
    script
        && (TS_TEST_INFIXES.iter().any(|infix| name.contains(infix))
            || dirs.iter().any(|dir| TS_TEST_DIRS.contains(dir)))
}

fn ts_package_test_loc(root: &Path) -> Result<usize, ScanError> {
    let mut total = 0_usize;
    let walker = walkdir::WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            entry.depth() == 0
                || !entry.file_type().is_dir()
                || !(name.starts_with('.') || TS_SKIP_DIRS.contains(&&*name))
        });
    for entry in walker {
        let entry = entry.map_err(ScanError::Walk)?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let rel = path.strip_prefix(root).unwrap_or(path);
        if !is_ts_test_file(rel) {
            continue;
        }
        let source =
            std::fs::read_to_string(path).map_err(|err| ScanError::Io(path.to_path_buf(), err))?;
        total = total.saturating_add(source.lines().count());
    }
    Ok(total)
}

/// Test lines per TypeScript package (every directory under
/// [`TS_PACKAGE_PARENTS`]), keyed by `package.json` name (`<parent>/<dir>`
/// when the directory has none). Packages without test lines are omitted.
///
/// # Errors
///
/// Returns [`ScanError`] if a package cannot be walked or a test file or
/// manifest cannot be read.
pub fn ts_test_loc(workspace_root: &Path) -> Result<TestLoc, ScanError> {
    let mut out = TestLoc::new();
    for parent in TS_PACKAGE_PARENTS {
        let dir = workspace_root.join(parent);
        if !dir.is_dir() {
            continue;
        }
        for entry in walkdir::WalkDir::new(&dir)
            .min_depth(1)
            .max_depth(1)
            .sort_by_file_name()
        {
            let entry = entry.map_err(ScanError::Walk)?;
            if !entry.file_type().is_dir() {
                continue;
            }
            let lines = ts_package_test_loc(entry.path())?;
            if lines == 0 {
                continue;
            }
            let key = npm_package_name(entry.path())?
                .unwrap_or_else(|| format!("{parent}/{}", entry.file_name().to_string_lossy()));
            let slot = out.entry(key).or_insert(0);
            *slot = slot.saturating_add(lines);
        }
    }
    Ok(out)
}

pub(crate) fn selected_units(
    root: &Path,
    selected: impl Fn(&Path) -> bool,
) -> Result<std::collections::BTreeSet<String>, ScanError> {
    let mut units = std::collections::BTreeSet::new();
    for parent in std::iter::once("crates").chain(TS_PACKAGE_PARENTS) {
        let dir = root.join(parent);
        if !dir.is_dir() {
            continue;
        }
        for entry in walkdir::WalkDir::new(dir).min_depth(1).max_depth(1) {
            let entry = entry.map_err(ScanError::Walk)?;
            if !entry.file_type().is_dir() || !selected(entry.path()) {
                continue;
            }
            let name = if parent == "crates" {
                cargo_package_name(entry.path())?
            } else {
                npm_package_name(entry.path())?
            };
            units.insert(
                name.unwrap_or_else(|| format!("{parent}/{}", entry.file_name().to_string_lossy())),
            );
        }
    }
    Ok(units)
}

fn parse_section(root: &serde_json::Value, key: &str) -> Result<TestLoc, BaselineError> {
    let section = root
        .get(key)
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| BaselineError(format!("test-loc-baseline.json: missing object `{key}`")))?;
    let mut out = TestLoc::new();
    for (unit, ceiling) in section {
        let ceiling = ceiling
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .filter(|value| *value > 0)
            .ok_or_else(|| {
                BaselineError(format!(
                    "test-loc-baseline.json: `{key}.\"{unit}\"` must be a positive integer; delete entries of packages without tests"
                ))
            })?;
        out.insert(unit.clone(), ceiling);
    }
    Ok(out)
}

/// Parses `test-loc-baseline.json`.
///
/// # Errors
///
/// Returns [`BaselineError`] if the JSON is malformed, `rust` or `ts` is
/// missing, or any ceiling is not a positive integer.
pub fn parse_test_loc_baseline(baseline_json: &str) -> Result<TestLocBaseline, BaselineError> {
    let root: serde_json::Value =
        serde_json::from_str(baseline_json).map_err(|err| BaselineError(err.to_string()))?;
    Ok(TestLocBaseline {
        rust: parse_section(&root, "rust")?,
        ts: parse_section(&root, "ts")?,
    })
}

fn check_section(
    key: &str,
    found: &TestLoc,
    ceilings: &TestLoc,
    base: Option<&TestLoc>,
    out: &mut Vec<Violation>,
) {
    for (unit, &lines) in found {
        match ceilings.get(unit) {
            Some(&ceiling) if lines > ceiling => out.push(violation(
                "test-loc-exceeded",
                format!(
                    "{unit} has {lines} test LOC, above its ceiling of {ceiling} \
                     (`{key}.\"{unit}\"` in {TEST_LOC_BASELINE}). Tests are a budget: pay for \
                     new tests by deleting or condensing others in {unit} (one property or \
                     table-driven test over many examples; proofs over tests for finite \
                     domains). Ceilings only shrink."
                ),
            )),
            Some(_) => {}
            None => out.push(violation(
                "test-loc-unrecorded",
                format!(
                    "{unit} has {lines} test LOC and no ceiling. A package new in this change \
                     records `{key}.\"{unit}\": {lines}` in {TEST_LOC_BASELINE}; an existing \
                     package has no test budget and must not gain tests."
                ),
            )),
        }
    }
    let Some(base) = base else {
        return;
    };
    for (unit, &ceiling) in ceilings {
        if base.contains_key(unit) {
            continue;
        }
        let lines = found.get(unit).copied().unwrap_or(0);
        if lines != ceiling {
            out.push(violation(
                "test-loc-new-entry-inexact",
                format!(
                    "`{key}.\"{unit}\"` is new relative to the base with ceiling {ceiling}, but \
                     {unit} measures {lines} test LOC. A new entry records exactly the measured \
                     test LOC (delete it when the package has none)."
                ),
            ));
        }
    }
}

/// Compares measured test LOC with the baseline: a package above its
/// ceiling, or with test lines and no ceiling, fails; packages at or below
/// their ceiling pass. With the base's baseline (`base_json`, `None` when it
/// is not known; an absent base file is `{"rust": {}, "ts": {}}`), every entry
/// the base lacks must equal the measured test LOC.
///
/// # Errors
///
/// Returns [`BaselineError`] if `baseline_json` or `base_json` is malformed.
pub fn check_test_loc(
    rust: &TestLoc,
    ts: &TestLoc,
    baseline_json: &str,
    base_json: Option<&str>,
) -> Result<Vec<Violation>, BaselineError> {
    let baseline = parse_test_loc_baseline(baseline_json)?;
    let base = base_json.map(parse_test_loc_baseline).transpose()?;
    let mut out = Vec::new();
    check_section(
        "rust",
        rust,
        &baseline.rust,
        base.as_ref().map(|base| &base.rust),
        &mut out,
    );
    check_section(
        "ts",
        ts,
        &baseline.ts,
        base.as_ref().map(|base| &base.ts),
        &mut out,
    );
    out.sort();
    Ok(out)
}

/// Builds the canonical `test-loc-baseline.json` payload recording `rust`
/// and `ts` exactly.
#[must_use]
pub fn test_loc_baseline_json(rust: &TestLoc, ts: &TestLoc) -> serde_json::Value {
    serde_json::json!({
        "_comment": "Shrink-only per-package test LOC ceilings keyed by package name (src/test_loc.rs). Tests are a budget: a package may not exceed its ceiling, ceilings may only shrink, and only packages absent on the base may gain an entry, at exactly their measured test LOC (CI: norn-guard check --only baseline-shrink-only).",
        "rust": rust,
        "ts": ts,
    })
}
