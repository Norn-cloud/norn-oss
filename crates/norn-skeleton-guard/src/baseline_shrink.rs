//! Comparisons for allowlists whose contents may only shrink.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use crate::config::ProductionAst;
use crate::runtime_reachability::{BASELINE as SHELFWARE, read_baseline};
use crate::script_hygiene::{ALLOWLIST, script_path};
use crate::source_guards::{Counts, read_counts};
use crate::workspace_files::{NON_TOML_ALLOWLIST, non_toml_paths, requires_toml};
use crate::workspace_policy::read;
use crate::{Violation, violation};

const SKELETON: &str = "crates/norn-skeleton-guard/baseline.json";
const LOC: &str = "crates/norn-skeleton-guard/loc-baseline.json";
const NON_CODE_LITERALS: &str = "crates/norn-checker/tests/non_code_literals.baseline.json";

#[derive(Deserialize)]
struct Literals {
    non_code_literals: BTreeSet<String>,
}

#[expect(
    clippy::disallowed_methods,
    reason = "reads tracked paths and baseline contents from the local Git repository"
)]
pub(crate) fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|err| format!("git {args:?}: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr).trim_end()
        ));
    }
    String::from_utf8(output.stdout).map_err(|err| format!("git {args:?}: {err}"))
}

fn parse<T: DeserializeOwned>(text: &str, path: &str) -> Result<T, String> {
    serde_json::from_str(text).map_err(|err| format!("{path}: {err}"))
}

pub(crate) fn scripts(root: &Path, file: &Path) -> Result<BTreeSet<String>, String> {
    let path = root.join(file);
    parse(&read(&path)?, &path.display().to_string())
}

fn script_base(
    root: &Path,
    commit: &str,
    blobs: &BaseFiles<'_>,
) -> Result<BTreeSet<String>, String> {
    if let Some(baseline) = previous(blobs, ALLOWLIST)? {
        return Ok(baseline);
    }
    let tree = git(root, &["ls-tree", "-r", "-z", "--name-only", commit])?;
    Ok(tree
        .split('\0')
        .filter(|file| script_path(file))
        .map(str::to_owned)
        .collect())
}

pub(crate) fn check(
    root: &Path,
    base: &str,
    allowlist: &Path,
    shelfware: &Path,
    production: &ProductionAst,
) -> Result<Vec<Violation>, String> {
    let revision = format!("{base}^{{commit}}");
    let commit = git(
        root,
        &["rev-parse", "--verify", "--end-of-options", &revision],
    )?;
    let commit = commit.trim_end();
    let blobs = base_files(
        root,
        commit,
        &[
            ALLOWLIST,
            SKELETON,
            LOC,
            crate::lint_pin::PIN,
            crate::quality::BASELINE,
            crate::markdown::MARKDOWN_BASELINE,
            crate::test_loc::TEST_LOC_BASELINE,
            crate::laws::ADMIT_BASELINE_PATH,
            crate::laws::MANIFEST,
            crate::norn_style::MANIFEST,
            crate::effect::LIMITS,
            crate::disclosure_boundary::BASELINE,
            SHELFWARE,
            NON_TOML_ALLOWLIST,
            NON_CODE_LITERALS,
            crate::cli_compat::PATH,
            crate::perf_antipatterns::BASELINE,
            crate::no_float_money::BASELINE,
            crate::dead_enum_variants::BASELINE,
            crate::ci::size_budget::MANIFEST,
        ],
    )?;
    let mut findings = additions(
        &if root.join(allowlist).exists() || blobs.contains_key(ALLOWLIST) {
            scripts(root, allowlist)?
        } else {
            BTreeSet::new()
        },
        &script_base(root, commit, &blobs)?,
        &allowlist.display().to_string(),
        base,
    );

    if let Some(old) = previous(&blobs, SHELFWARE)? {
        findings.extend(additions(
            &read_baseline(root, shelfware)?,
            &old,
            &shelfware.display().to_string(),
            base,
        ));
    } else if root.join(shelfware).exists() {
        read_baseline(root, shelfware)?;
    }
    let comparison = Comparison {
        root,
        commit,
        blobs: &blobs,
    };
    comparison.literals(base, &mut findings)?;
    comparison.cli(&mut findings)?;
    comparison.non_toml(base, &mut findings)?;
    comparison.skeleton(&mut findings)?;
    comparison.loc(&mut findings)?;
    comparison.quality(&mut findings)?;
    comparison.markdown(&mut findings)?;
    comparison.test_loc(&mut findings)?;
    if let Some((current, Some(old))) = documents::<Value>(root, &blobs, crate::lint_pin::PIN)? {
        findings.extend(
            crate::lint_pin::compare_pins(root, &old, &current).map_err(|err| err.to_string())?,
        );
    }
    for (path, compare) in CONTRACTS {
        if let Some(old) = blobs.get(path) {
            findings.extend(compare(old, &read(&root.join(path))?)?);
        }
    }
    if let Some((current, old)) =
        documents::<Counts>(root, &blobs, crate::laws::ADMIT_BASELINE_PATH)?
    {
        compare_counts(
            &mut findings,
            crate::laws::ADMIT_BASELINE_PATH,
            &current,
            old.as_ref(),
            false,
        );
    }
    compare_production(root, &blobs, production, base, &mut findings)?;
    Ok(findings)
}

fn compare_production(
    root: &Path,
    blobs: &BaseFiles<'_>,
    production: &ProductionAst,
    base: &str,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    for (canonical, path) in [
        (
            crate::disclosure_boundary::BASELINE,
            Path::new(crate::disclosure_boundary::BASELINE),
        ),
        (
            crate::perf_antipatterns::BASELINE,
            production.perf_baseline.as_path(),
        ),
        (
            crate::no_float_money::BASELINE,
            production.money_baseline.as_path(),
        ),
    ] {
        if let Some(old) = previous::<Counts>(blobs, canonical)? {
            for (key, count) in read_counts(root, path)? {
                let prior = old.get(&key).copied().unwrap_or_default();
                if count > prior {
                    findings.push(violation(
                        "baseline-raised-count",
                        format!(
                            "{}: {key:?} rose from {prior} to {count} relative to {base}",
                            path.display()
                        ),
                    ));
                }
            }
        } else if root.join(path).exists() {
            read_counts(root, path)?;
        }
    }
    let path = &production.variant_baseline;
    if let Some(old) = previous(blobs, crate::dead_enum_variants::BASELINE)? {
        findings.extend(additions(
            &read_baseline(root, path)?,
            &old,
            &path.display().to_string(),
            base,
        ));
    } else if root.join(path).exists() {
        read_baseline(root, path)?;
    }
    Ok(())
}

type Compare = fn(&str, &str) -> crate::workspace_policy::Findings;
const CONTRACTS: [(&str, Compare); 4] = [
    (crate::effect::LIMITS, crate::effect::monotonic),
    (crate::norn_style::MANIFEST, crate::norn_style::monotonic),
    (crate::laws::MANIFEST, crate::laws::monotonic),
    (
        crate::ci::size_budget::MANIFEST,
        crate::ci::size_budget::monotonic,
    ),
];

type BaseFiles<'a> = BTreeMap<&'a str, String>;

#[expect(
    clippy::disallowed_methods,
    reason = "reads the comparison revision's baseline blobs in one Git process"
)]
fn base_files<'a>(root: &Path, commit: &str, paths: &[&'a str]) -> Result<BaseFiles<'a>, String> {
    let mut child = Command::new("git")
        .current_dir(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| err.to_string())?;
    let mut input = child.stdin.take().ok_or("missing Git input pipe")?;
    let output = std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            for path in paths {
                writeln!(input, "{commit}:{path}")?;
            }
            Ok::<_, std::io::Error>(())
        });
        let output = child.wait_with_output().map_err(|err| err.to_string())?;
        writer
            .join()
            .map_err(|_panic| "Git writer panicked")?
            .map_err(|err| err.to_string())?;
        Ok::<_, String>(output)
    })?;
    if !output.status.success() {
        return Err(format!(
            "git cat-file: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let text = std::str::from_utf8(&output.stdout).map_err(|err| err.to_string())?;
    let mut tail = text;
    let mut files = BaseFiles::new();
    for &path in paths {
        let (header, rest) = tail.split_once('\n').ok_or("missing Git object header")?;
        if header.ends_with(" missing") {
            tail = rest;
            continue;
        }
        let (_, size) = header
            .split_once(" blob ")
            .ok_or_else(|| format!("{path}: expected a Git blob"))?;
        let size = size.parse::<usize>().map_err(|err| err.to_string())?;
        let (blob, rest) = rest.split_at_checked(size).ok_or("truncated Git blob")?;
        tail = rest
            .strip_prefix('\n')
            .ok_or("missing Git blob terminator")?;
        files.insert(path, blob.to_owned());
    }
    Ok(files)
}

fn previous<T: DeserializeOwned>(blobs: &BaseFiles<'_>, path: &str) -> Result<Option<T>, String> {
    blobs.get(path).map(|blob| parse(blob, path)).transpose()
}

fn additions(
    current: &BTreeSet<String>,
    old: &BTreeSet<String>,
    file: &str,
    base: &str,
) -> Vec<Violation> {
    current
        .difference(old)
        .map(|entry| {
            violation(
                "baseline-added-entry",
                format!("{file}: {entry:?} was added relative to {base} (baseline is shrink-only)"),
            )
        })
        .collect()
}

fn documents<T: DeserializeOwned>(
    root: &Path,
    blobs: &BaseFiles<'_>,
    file: &str,
) -> Result<Option<(T, Option<T>)>, String> {
    let path = root.join(file);
    let old = previous(blobs, file)?;
    if old.is_none() && !path.exists() {
        return Ok(None);
    }
    let current = read(&path)
        .and_then(|text| parse(&text, file))
        .map_err(|err| format!("{file} is missing or malformed: {err}"))?;
    Ok(Some((current, old)))
}

fn compare_counts<K: Ord + std::fmt::Display>(
    findings: &mut Vec<Violation>,
    section: &str,
    current: &BTreeMap<K, usize>,
    old: Option<&BTreeMap<K, usize>>,
    freeze_keys: bool,
) {
    let Some(old) = old else { return };
    for (key, &count) in current {
        if let Some(prior) = old.get(key) {
            if count > *prior {
                raised(findings, &format!("{section}.{key}"), *prior, count);
            }
        } else if freeze_keys {
            added(findings, &format!("{section}.{key}"));
        } else if count > 0 {
            raised(findings, &format!("{section}.{key}"), 0, count);
        }
    }
}

fn added(findings: &mut Vec<Violation>, key: &str) {
    findings.push(violation(
        "baseline-added-entry",
        format!("{key}: new entry is forbidden"),
    ));
}

fn raised<T: std::fmt::Display>(findings: &mut Vec<Violation>, key: &str, old: T, current: T) {
    findings.push(violation(
        "baseline-raised-count",
        format!("{key}: ceiling rose from {old} to {current}"),
    ));
}

#[derive(Deserialize)]
struct Skeleton {
    norn_edges: Vec<Value>,
    third_party: Vec<Value>,
    norn_ir_validators: Vec<Value>,
    ring0_ui_modules: Option<Vec<String>>,
    ratchets: Option<BTreeMap<String, Counts>>,
}

#[derive(Deserialize)]
struct Loc {
    max_non_test_loc: usize,
    files: Counts,
}

struct Comparison<'a> {
    root: &'a Path,
    commit: &'a str,
    blobs: &'a BaseFiles<'a>,
}

impl Comparison<'_> {
    fn literals(&self, base: &str, findings: &mut Vec<Violation>) -> Result<(), String> {
        if let Some((current, Some(old))) =
            documents::<Literals>(self.root, self.blobs, NON_CODE_LITERALS)?
        {
            findings.extend(additions(
                &current.non_code_literals,
                &old.non_code_literals,
                NON_CODE_LITERALS,
                base,
            ));
        }
        Ok(())
    }

    fn cli(&self, findings: &mut Vec<Violation>) -> Result<(), String> {
        if let Some((current, Some(old))) =
            documents::<crate::cli_compat::Command>(self.root, self.blobs, crate::cli_compat::PATH)?
        {
            current.compare(&old, "norn", findings);
        }
        Ok(())
    }

    fn non_toml(&self, base: &str, findings: &mut Vec<Violation>) -> Result<(), String> {
        let path = self.root.join(NON_TOML_ALLOWLIST);
        let old = self.blobs.get(NON_TOML_ALLOWLIST);
        if old.is_none() && !path.exists() {
            return Ok(());
        }
        let current = non_toml_paths(&read(&path)?)?;
        let old = if let Some(text) = old {
            non_toml_paths(text)?
        } else {
            git(
                self.root,
                &["ls-tree", "-r", "-z", "--name-only", self.commit],
            )?
            .split_terminator('\0')
            .filter(|path| requires_toml(path))
            .map(str::to_owned)
            .collect()
        };
        findings.extend(additions(&current, &old, NON_TOML_ALLOWLIST, base));
        Ok(())
    }

    fn skeleton(&self, findings: &mut Vec<Violation>) -> Result<(), String> {
        let Some((now, Some(old))) = documents::<Skeleton>(self.root, self.blobs, SKELETON)? else {
            return Ok(());
        };
        for (section, current, previous) in [
            ("norn_edges", now.norn_edges, old.norn_edges),
            ("third_party", now.third_party, old.third_party),
            (
                "norn_ir_validators",
                now.norn_ir_validators,
                old.norn_ir_validators,
            ),
        ] {
            for entry in current.iter().filter(|entry| !previous.contains(entry)) {
                added(findings, &format!("{SKELETON}.{section}.{entry}"));
            }
        }
        if let Some(previous) = old.ring0_ui_modules {
            let current = now
                .ring0_ui_modules
                .ok_or("baseline.json: missing ring0_ui_modules")?;
            for entry in current.iter().filter(|entry| !previous.contains(entry)) {
                added(findings, &format!("{SKELETON}.ring0_ui_modules.{entry}"));
            }
        }
        let current = now.ratchets.unwrap_or_default();
        for (rule, counts) in old.ratchets.unwrap_or_default() {
            let now = current
                .get(&rule)
                .ok_or_else(|| format!("{SKELETON}: missing ratchets.{rule}"))?;
            compare_counts(
                findings,
                &format!("{SKELETON}.ratchets.{rule}"),
                now,
                Some(&counts),
                false,
            );
        }
        Ok(())
    }

    fn loc(&self, findings: &mut Vec<Violation>) -> Result<(), String> {
        if let Some((now, Some(old))) = documents::<Loc>(self.root, self.blobs, LOC)? {
            if now.max_non_test_loc > old.max_non_test_loc {
                raised(
                    findings,
                    &format!("{LOC}.max_non_test_loc"),
                    old.max_non_test_loc,
                    now.max_non_test_loc,
                );
            }
            compare_counts(
                findings,
                &format!("{LOC}.files"),
                &now.files,
                Some(&old.files),
                true,
            );
        }
        Ok(())
    }

    fn quality(&self, findings: &mut Vec<Violation>) -> Result<(), String> {
        use crate::quality::{BASELINE, CrateCounts};
        let Some((now, old)) = documents::<CrateCounts>(self.root, self.blobs, BASELINE)? else {
            return Ok(());
        };
        let empty = BTreeMap::new();
        for (name, counts) in now {
            if counts.is_empty()
                || counts.contains_key(&crate::quality::Category::AmbientWorld)
                || counts.values().any(|&count| count == 0)
            {
                return Err(format!(
                    "{BASELINE}: {name} must have positive quality ceilings"
                ));
            }
            compare_counts(
                findings,
                &name,
                &counts,
                old.as_ref().map(|old| old.get(&name).unwrap_or(&empty)),
                false,
            );
        }
        Ok(())
    }

    fn markdown(&self, findings: &mut Vec<Violation>) -> Result<(), String> {
        use crate::markdown::{Baseline, MARKDOWN_BASELINE};
        let Some((now, old)) = documents::<Baseline>(self.root, self.blobs, MARKDOWN_BASELINE)?
        else {
            return Ok(());
        };
        let tracked = if old.is_none() {
            git(self.root, &["ls-tree", "-rlz", "--full-tree", self.commit])?
                .split_terminator('\0')
                .filter_map(|line| {
                    let (header, path) = line.split_once('\t')?;
                    if !Path::new(path).extension()?.eq_ignore_ascii_case("md") {
                        return None;
                    }
                    let bytes = header.split_whitespace().next_back()?.parse::<u64>().ok()?;
                    Some((path.to_owned(), bytes))
                })
                .collect()
        } else {
            BTreeMap::new()
        };
        for (section, now, prior, strict) in [
            (
                "editable",
                now.editable,
                old.as_ref().map(|old| &old.editable),
                false,
            ),
            (
                "shrink_only",
                now.shrink_only,
                old.as_ref().map(|old| &old.shrink_only),
                true,
            ),
        ] {
            for (file, bytes) in now {
                let key = format!("{MARKDOWN_BASELINE}.{section}: {file}");
                if let Some(&was) = prior.unwrap_or(&tracked).get(&file) {
                    if (prior.is_some() || strict) && bytes > was {
                        raised(findings, &key, was, bytes);
                    }
                } else if !self.new_crate_readme(&file, bytes)?
                    && !self.new_registry_readme(&file, bytes)?
                    && !self.new_root_doc(&file, bytes)?
                {
                    added(findings, &key);
                }
            }
        }
        Ok(())
    }

    fn new_crate_readme(&self, file: &str, bytes: u64) -> Result<bool, String> {
        let Some(crate_name) = file
            .strip_prefix("crates/")
            .and_then(|path| path.strip_suffix("/README.md"))
        else {
            return Ok(false);
        };
        if bytes > 2048 || crate_name.contains('/') {
            return Ok(false);
        }
        let manifest = format!("crates/{crate_name}/Cargo.toml");
        Ok(self.root.join(&manifest).is_file()
            && git(
                self.root,
                &[
                    "ls-tree",
                    "--full-tree",
                    "--name-only",
                    self.commit,
                    "--",
                    &manifest,
                ],
            )?
            .is_empty())
    }

    fn new_registry_readme(&self, file: &str, bytes: u64) -> Result<bool, String> {
        let is_registry_readme = file == "registry/README.md"
            || file
                .strip_prefix("registry/packs/")
                .and_then(|path| path.strip_suffix("/README.md"))
                .is_some_and(|pack| !pack.is_empty() && !pack.contains('/'));
        if !is_registry_readme || bytes > 4096 || !self.root.join(file).is_file() {
            return Ok(false);
        }
        Ok(git(
            self.root,
            &[
                "ls-tree",
                "--full-tree",
                "--name-only",
                self.commit,
                "--",
                file,
            ],
        )?
        .is_empty())
    }

    fn new_root_doc(&self, file: &str, bytes: u64) -> Result<bool, String> {
        let max_bytes = match file {
            "AGENTS.md" => 2048,
            "NORN_STYLE.md" => 8192,
            _ => return Ok(false),
        };
        if bytes > max_bytes || !self.root.join(file).is_file() {
            return Ok(false);
        }
        Ok(git(
            self.root,
            &[
                "ls-tree",
                "--full-tree",
                "--name-only",
                self.commit,
                "--",
                file,
            ],
        )?
        .is_empty())
    }

    fn test_loc(&self, findings: &mut Vec<Violation>) -> Result<(), String> {
        use crate::test_loc::{TEST_LOC_BASELINE, parse_test_loc_baseline};
        let path = self.root.join(TEST_LOC_BASELINE);
        let prior = self.blobs.get(TEST_LOC_BASELINE);
        if prior.is_none() && !path.exists() {
            return Ok(());
        }
        let parse = |text: &str| {
            parse_test_loc_baseline(text)
                .map_err(|err| format!("{TEST_LOC_BASELINE} is malformed: {err}"))
        };
        let now = parse(&read(&path)?)?;
        let Some(old) = prior else { return Ok(()) };
        let old = parse(old)?;
        let mut new_units = Vec::new();
        for (lang, now, old) in [("rust", now.rust, old.rust), ("ts", now.ts, old.ts)] {
            for (unit, ceiling) in now {
                if let Some(&prior) = old.get(&unit) {
                    if ceiling > prior {
                        raised(findings, &format!("{lang}.{unit}"), prior, ceiling);
                    }
                } else {
                    new_units.push((lang, unit));
                }
            }
        }
        if !new_units.is_empty() {
            self.check_existing_units(new_units, findings)?;
        }
        Ok(())
    }

    fn check_existing_units(
        &self,
        units: Vec<(&str, String)>,
        findings: &mut Vec<Violation>,
    ) -> Result<(), String> {
        let tree = git(
            self.root,
            &[
                "ls-tree",
                "-r",
                "-z",
                "--name-only",
                "--full-tree",
                self.commit,
                "--",
                "crates",
                "apps",
                "packages",
                "tools",
            ],
        )?;
        let files: BTreeSet<_> = tree.split_terminator('\0').collect();
        let manifests: Vec<_> = files
            .iter()
            .copied()
            .filter(|file| {
                let mut parts = file.split('/');
                matches!(
                    (parts.next(), parts.next(), parts.next(), parts.next()),
                    (Some("crates"), Some(_), Some("Cargo.toml"), None)
                        | (
                            Some("apps" | "packages" | "tools"),
                            Some(_),
                            Some("package.json"),
                            None
                        )
                )
            })
            .collect();
        let blobs = base_files(self.root, self.commit, &manifests)?;
        let mut names = BTreeSet::new();
        for (file, text) in &blobs {
            if file.starts_with("crates/") {
                if let Ok(doc) = toml::from_str::<toml::Value>(text)
                    && let Some(name) = doc
                        .get("package")
                        .and_then(|pkg| pkg.get("name"))
                        .and_then(toml::Value::as_str)
                {
                    names.insert(("rust", name.to_owned()));
                }
            } else if let Ok(doc) = serde_json::from_str::<Value>(text)
                && let Some(name) = doc.get("name").and_then(Value::as_str)
            {
                names.insert(("ts", name.to_owned()));
            }
        }
        for (lang, unit) in units {
            let prefix = format!("{unit}/");
            let path_exists = ["crates/", "apps/", "packages/", "tools/"]
                .iter()
                .any(|head| unit.starts_with(head))
                && (files.contains(unit.as_str())
                    || files
                        .range(prefix.as_str()..)
                        .next()
                        .is_some_and(|path| path.starts_with(&prefix)));
            if path_exists || names.contains(&(lang, unit.clone())) {
                findings.push(violation(
                    "baseline-added-entry",
                    format!("{lang}.{unit}: package exists on base and has no new test budget"),
                ));
            }
        }
        Ok(())
    }
}

pub(crate) fn frozen_lines(root: &Path, base: Option<&str>, file: &str) -> Result<(), String> {
    let Some(base) = base else { return Ok(()) };
    let path = format!("crates/norn-skeleton-guard/src/{file}");
    if git(root, &["ls-tree", base, "--", &path])?.is_empty() {
        return Ok(());
    }
    let old = git(root, &["show", &format!("{base}:{path}")])?;
    let mut lines = old.lines();
    for line in read(&root.join(&path))?.lines() {
        if !lines.any(|prior| prior == line) {
            return Err(format!("{path}: only deletions allowed, found {line}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::generators as gs;
    use hegel::{Database, HealthCheck, Hegel, Settings, TestCase};

    fn settings(cases: u64) -> Settings {
        Settings::new()
            .test_cases(cases)
            .database(Database::Disabled)
            .suppress_health_check([HealthCheck::TooSlow])
    }

    const ESCAPES: [(&str, [usize; 3]); 8] = [
        ("fn f() { assume(true); }", [1, 0, 0]),
        ("fn f() { s.assume(true); }", [0, 0, 0]),
        ("fn f() { admit(); }", [0, 1, 0]),
        ("fn f() { verus_builtin::admit(); }", [0, 1, 0]),
        ("fn f() { m::admit(&q, 1); }", [0, 0, 0]),
        ("#[verifier::external_body] fn f() {}", [0, 0, 1]),
        ("fn assume(x: bool) {}", [0, 0, 0]),
        ("fn admit() {}", [0, 0, 0]),
    ];

    fn words(tc: &TestCase, alphabet: &str) -> BTreeSet<String> {
        tc.draw(gs::btree_sets(gs::text().alphabet(alphabet).min_size(1).max_size(2)).max_size(3))
    }

    fn laws_toml(laws: &BTreeMap<String, BTreeSet<String>>) -> String {
        let laws: Vec<String> = laws
            .iter()
            .map(|(id, witnesses)| {
                let evidence: Vec<String> = witnesses
                    .iter()
                    .map(|symbol| format!("{{ path = \"p\", symbol = \"{symbol}\" }}"))
                    .collect();
                format!(
                    "[[law]]\nid = \"{id}\"\nstatement = \"s\"\nproduction_symbol = \"p\"\nmax_escapes = 0\nenforced_by = [{}]\n",
                    evidence.join(", ")
                )
            })
            .collect();
        laws.concat()
    }

    fn style_toml(guards: &BTreeSet<String>, deny: bool) -> String {
        let guards: Vec<String> = guards.iter().map(|guard| format!("\"{guard}\"")).collect();
        let mode = if deny { "deny" } else { "ratchet" };
        format!(
            "toolchain = \"1\"\nedition = \"2024\"\nminimum_test_mode = \"{mode}\"\nguards = [{}]\n[rustfmt]\nstyle_edition = \"2024\"\nnewline_style = \"Unix\"\n[release]\noverflow-checks = true\nstrip = true\nlto = true\n[sources]\nlints = \"l\"\nlaws = \"l\"\nbudgets = \"l\"\ntests = \"l\"\nproofs = \"l\"\ndocumentation = \"l\"\n",
            guards.join(", ")
        )
    }

    fn check_style_and_escapes(tc: &TestCase) {
        let guards: BTreeSet<String> = words(tc, "ab")
            .into_iter()
            .chain(["zz".to_owned()])
            .collect();
        let kept: BTreeSet<String> = guards
            .iter()
            .filter(|g| g.as_str() == "zz" || tc.draw(gs::booleans()))
            .cloned()
            .collect();
        let (was_deny, is_deny) = (tc.draw(gs::booleans()), tc.draw(gs::booleans()));
        let style = crate::norn_style::monotonic(
            &style_toml(&guards, was_deny),
            &style_toml(&kept, is_deny),
        )
        .unwrap();
        assert_eq!(
            style.len(),
            guards
                .difference(&kept)
                .count()
                .saturating_add(usize::from(was_deny && !is_deny))
        );
        let picks = tc.draw(
            gs::vecs(gs::integers::<usize>().max_value(ESCAPES.len().saturating_sub(1)))
                .max_size(5),
        );
        let source = picks
            .iter()
            .map(|p| ESCAPES[*p].0)
            .collect::<Vec<_>>()
            .join("\n");
        let facts = crate::laws::summarize(&source, &syn::parse_file(&source).unwrap());
        let total = |slot: usize| picks.iter().map(|p| ESCAPES[*p].1[slot]).sum::<usize>();
        assert_eq!(
            [facts.assume, facts.admit, facts.external],
            [total(0), total(1), total(2)]
        );
    }

    #[test]
    fn shrink_only_manifests_report_exactly_the_drawn_losses() {
        Hegel::new(|tc| {
            let (old, new) = (words(&tc, "abc"), words(&tc, "abc"));
            let parsed = |set: &BTreeSet<String>| {
                let doc = serde_json::json!({ "non_code_literals": set }).to_string();
                parse::<Literals>(&doc, NON_CODE_LITERALS)
                    .unwrap()
                    .non_code_literals
            };
            let added = additions(&parsed(&new), &parsed(&old), NON_CODE_LITERALS, "base");
            let quoted: Vec<String> = new.difference(&old).map(|e| format!("{e:?}")).collect();
            assert_eq!(added.len(), quoted.len());
            assert!(
                added
                    .iter()
                    .zip(&quoted)
                    .all(|(f, e)| f.message.contains(e.as_str()))
            );
            let sentinel = ("zz".to_owned(), BTreeSet::new());
            let old_laws: BTreeMap<String, BTreeSet<String>> = words(&tc, "ab")
                .into_iter()
                .map(|id| (id, words(&tc, "xy")))
                .chain([sentinel.clone()])
                .collect();
            let (mut expected, mut new_laws) = (Vec::new(), BTreeMap::from([sentinel]));
            for (id, witnesses) in old_laws.iter().filter(|(id, _)| id.as_str() != "zz") {
                if tc.draw(gs::booleans()) {
                    expected.push("law-removed");
                    continue;
                }
                let lost = words(&tc, "xy");
                expected.extend(witnesses.intersection(&lost).map(|_| "law-witness-removed"));
                new_laws.insert(id.clone(), witnesses.difference(&lost).cloned().collect());
            }
            let laws =
                crate::laws::monotonic(&laws_toml(&old_laws), &laws_toml(&new_laws)).unwrap();
            assert_eq!(laws.iter().map(|f| f.rule).collect::<Vec<_>>(), expected);
            check_style_and_escapes(&tc);
        })
        .settings(settings(32))
        .run();
    }

    #[test]
    fn new_docs_are_exempt_only_when_fresh_small_and_well_placed() {
        Hegel::new(|tc| {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path();
            let drawn = tc.draw(
                gs::vecs(hegel::tuples!(
                    gs::integers::<u8>().max_value(5),
                    gs::text().alphabet("ab").min_size(1).max_size(2),
                    gs::booleans(),
                    gs::booleans(),
                    gs::integers::<u64>().max_value(9000)
                ))
                .max_size(4),
            );
            let docs: BTreeMap<String, (u8, bool, bool, u64)> = drawn
                .into_iter()
                .map(|(kind, name, in_base, on_disk, bytes)| {
                    let path = match kind {
                        0 => "registry/README.md".to_owned(),
                        1 => format!("registry/packs/{name}/README.md"),
                        2 => format!("registry/packs/{name}/x/README.md"),
                        3 => "AGENTS.md".to_owned(),
                        4 => "NORN_STYLE.md".to_owned(),
                        _ => format!("crates/{name}/README.md"),
                    };
                    (path, (kind, in_base, on_disk, bytes))
                })
                .collect();
            let put = |path: &str| {
                let file = root.join(path);
                std::fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
                std::fs::write(file, "doc\n").expect("write");
            };
            for args in [
                &["init", "-q"][..],
                &["config", "user.email", "t@e.com"],
                &["config", "user.name", "T"],
            ] {
                git(root, args).expect("git");
            }
            put("seed");
            for (path, (_, in_base, _, _)) in &docs {
                if *in_base {
                    put(path);
                }
            }
            for args in [&["add", "."][..], &["commit", "-q", "-m", "base"]] {
                git(root, args).expect("git");
            }
            for (path, (_, in_base, on_disk, _)) in &docs {
                if *on_disk {
                    put(path);
                } else if *in_base {
                    std::fs::remove_file(root.join(path)).expect("remove");
                }
            }
            let check = Comparison {
                root,
                commit: "HEAD",
                blobs: &BTreeMap::new(),
            };
            for (path, &(kind, in_base, on_disk, bytes)) in &docs {
                let fresh = on_disk && !in_base;
                let limit = match kind {
                    3 => 2048,
                    4 => 8192,
                    _ => 0,
                };
                let want = (
                    fresh && kind <= 1 && bytes <= 4096,
                    fresh && bytes <= limit && limit > 0,
                );
                let got = (
                    check
                        .new_registry_readme(path, bytes)
                        .expect("registry readme"),
                    check.new_root_doc(path, bytes).expect("root doc"),
                );
                assert_eq!(got, want, "{path}:{bytes}");
            }
        })
        .settings(settings(8))
        .run();
    }
}
