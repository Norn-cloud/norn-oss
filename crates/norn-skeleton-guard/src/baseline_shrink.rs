//! Comparisons for allowlists whose contents may only shrink.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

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

fn script_base(root: &Path, commit: &str) -> Result<BTreeSet<String>, String> {
    if !git(root, &["ls-tree", "--name-only", commit, "--", ALLOWLIST])?.is_empty() {
        let object = format!("{commit}:{ALLOWLIST}");
        return parse(&git(root, &["show", &object])?, &object);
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
    let mut findings = additions(
        &scripts(root, allowlist)?,
        &script_base(root, commit)?,
        &allowlist.display().to_string(),
        base,
    );

    if !git(root, &["ls-tree", "--name-only", commit, "--", SHELFWARE])?.is_empty() {
        let object = format!("{commit}:{SHELFWARE}");
        findings.extend(additions(
            &read_baseline(root, shelfware)?,
            &parse(&git(root, &["show", &object])?, &object)?,
            &shelfware.display().to_string(),
            base,
        ));
    }
    let current: Literals = parse(&read(&root.join(NON_CODE_LITERALS))?, NON_CODE_LITERALS)?;
    if !git(
        root,
        &["ls-tree", "--name-only", commit, "--", NON_CODE_LITERALS],
    )?
    .is_empty()
    {
        let object = format!("{commit}:{NON_CODE_LITERALS}");
        let old: Literals = parse(&git(root, &["show", &object])?, &object)?;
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
        if let Some(old) = previous::<Counts>(root, commit, canonical)? {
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
    if let Some(old) = previous(root, commit, crate::dead_enum_variants::BASELINE)? {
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

fn previous<T: DeserializeOwned>(
    root: &Path,
    commit: &str,
    path: &str,
) -> Result<Option<T>, String> {
    if git(root, &["ls-tree", "--name-only", commit, "--", path])?.is_empty() {
        return Ok(None);
    }
    let object = format!("{commit}:{path}");
    parse(&git(root, &["show", &object])?, &object).map(Some)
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
