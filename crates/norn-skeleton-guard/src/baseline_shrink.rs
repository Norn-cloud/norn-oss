//! Comparisons for allowlists whose contents may only shrink.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, de::DeserializeOwned};

use crate::config::ProductionAst;
use crate::runtime_reachability::{BASELINE as SHELFWARE, read_baseline};
use crate::script_hygiene::{ALLOWLIST, script_path};
use crate::source_guards::{Counts, read_counts};
use crate::workspace_policy::read;
use crate::{Violation, violation};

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

fn script_base(root: &Path, commit: &str, blobs: &BaseFiles) -> Result<BTreeSet<String>, String> {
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
            SHELFWARE,
            NON_CODE_LITERALS,
            crate::perf_antipatterns::BASELINE,
            crate::no_float_money::BASELINE,
            crate::dead_enum_variants::BASELINE,
        ],
    )?;
    let mut findings = additions(
        &scripts(root, allowlist)?,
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
    }
    let current: Literals = parse(&read(&root.join(NON_CODE_LITERALS))?, NON_CODE_LITERALS)?;
    if let Some(old) = previous::<Literals>(&blobs, NON_CODE_LITERALS)? {
        findings.extend(additions(
            &current.non_code_literals,
            &old.non_code_literals,
            NON_CODE_LITERALS,
            base,
        ));
    }
    for (canonical, path) in [
        (
            crate::perf_antipatterns::BASELINE,
            &production.perf_baseline,
        ),
        (crate::no_float_money::BASELINE, &production.money_baseline),
    ] {
        if let Some(old) = previous::<Counts>(&blobs, canonical)? {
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
    if let Some(old) = previous(&blobs, crate::dead_enum_variants::BASELINE)? {
        findings.extend(additions(
            &read_baseline(root, path)?,
            &old,
            &path.display().to_string(),
            base,
        ));
    } else if root.join(path).exists() {
        read_baseline(root, path)?;
    }
    Ok(findings)
}

type BaseFiles = BTreeMap<&'static str, String>;

#[expect(
    clippy::disallowed_methods,
    reason = "reads the comparison revision's baseline blobs in one Git process"
)]
fn base_files(root: &Path, commit: &str, paths: &[&'static str]) -> Result<BaseFiles, String> {
    let mut child = Command::new("git")
        .current_dir(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| err.to_string())?;
    let mut input = child.stdin.take().ok_or("missing Git input pipe")?;
    for path in paths {
        writeln!(input, "{commit}:{path}").map_err(|err| err.to_string())?;
    }
    drop(input);
    let output = child.wait_with_output().map_err(|err| err.to_string())?;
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

fn previous<T: DeserializeOwned>(blobs: &BaseFiles, path: &str) -> Result<Option<T>, String> {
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
                format!("{file}: {entry:?} was added relative to {base}"),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_new_non_code_literals_but_allows_removals() -> Result<(), String> {
        let old: Literals = parse(r#"{"non_code_literals":["a","b"]}"#, NON_CODE_LITERALS)?;
        let current: Literals = parse(r#"{"non_code_literals":["b","c"]}"#, NON_CODE_LITERALS)?;
        let findings = additions(
            &current.non_code_literals,
            &old.non_code_literals,
            NON_CODE_LITERALS,
            "base",
        );
        assert_eq!(findings.len(), 1);
        assert!(findings.iter().any(|v| v.message.contains("\"c\"")));
        Ok(())
    }
}
