use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::soundness_guards::VERUS_MANIFEST_PATH;
use crate::workspace_policy::read;
use crate::{Violation, violation};

pub(crate) const NON_CODE_LITERALS: &str =
    "crates/norn-checker/tests/non_code_literals.baseline.json";

#[derive(Deserialize)]
struct Literals {
    non_code_literals: BTreeSet<String>,
}

#[derive(Deserialize)]
struct VerusManifest {
    modules: BTreeSet<String>,
}

type CompareFn = fn(&str, &str) -> Result<Vec<Violation>, String>;

#[expect(
    clippy::disallowed_methods,
    reason = "reads tracked paths and base blobs from Git"
)]
pub(crate) fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|e| format!("git {args:?}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr).trim_end()
        ));
    }
    String::from_utf8(out.stdout).map_err(|e| format!("git {args:?}: {e}"))
}

fn base_entry(root: &Path, commit: &str, path: &str) -> Result<Option<(String, String)>, String> {
    let args = [
        "--literal-pathspecs",
        "ls-tree",
        "-z",
        "--full-tree",
        commit,
        "--",
        path,
    ];
    let listed = git(root, &args)?;
    let Some(entry) = listed.split_terminator('\0').next() else {
        return Ok(None);
    };
    let fields: Option<(&str, &str)> = entry
        .split_once('\t')
        .and_then(|(meta, _)| meta.split_once(' '))
        .and_then(|(_, object)| object.split_once(' '));
    let (kind, id) = fields.ok_or_else(|| format!("{commit}:{path}: unreadable {entry:?}"))?;
    Ok(Some((kind.to_owned(), id.to_owned())))
}

pub(crate) fn in_base(root: &Path, commit: &str, path: &str) -> Result<bool, String> {
    Ok(base_entry(root, commit, path)?.is_some())
}

pub(crate) fn base_blob(root: &Path, commit: &str, path: &str) -> Result<Option<String>, String> {
    match base_entry(root, commit, path)? {
        Some((kind, id)) if kind == "blob" => git(root, &["cat-file", "blob", &id])
            .map(Some)
            .map_err(|e| format!("{commit}:{path}: {e}")),
        Some(_) | None => Ok(None),
    }
}

pub(crate) fn required_base_file(root: &Path, commit: &str, path: &str) -> Result<String, String> {
    base_blob(root, commit, path)?
        .ok_or_else(|| format!("{commit}:{path}: the base revision lacks this required file"))
}

fn pair<T: DeserializeOwned>(root: &Path, commit: &str, path: &str) -> Result<(T, T), String> {
    let parse = |text: &str| serde_json::from_str(text).map_err(|e| format!("{path}: {e}"));
    Ok((
        parse(&required_base_file(root, commit, path)?)?,
        parse(&read(&root.join(path))?)?,
    ))
}

pub(crate) fn check(root: &Path, base: &str) -> Result<Vec<Violation>, String> {
    let rev = format!("{base}^{{commit}}");
    let commit = git(root, &["rev-parse", "--verify", "--end-of-options", &rev])?;
    let commit = commit.trim_end();
    let mut out = Vec::new();
    let retired = crate::assurance::retirements(root)?;

    let (old, cur): (crate::cli_compat::Command, crate::cli_compat::Command) =
        pair(root, commit, crate::cli_compat::PATH)?;
    if !cur.is_v1_to_v2_transition(&old) {
        cur.compare(&old, "norn", &retired, &mut out);
    }
    let (old, cur): (VerusManifest, VerusManifest) = pair(root, commit, VERUS_MANIFEST_PATH)?;
    for dropped in old.modules.difference(&cur.modules) {
        if crate::soundness_guards::retired_duplicate_replacement(dropped)
            .is_some_and(|canonical| cur.modules.contains(canonical))
            || retired.unit(dropped)
        {
            continue;
        }
        out.push(violation(
            "verus-manifest-removed",
            format!("{VERUS_MANIFEST_PATH}: `{dropped}` removed vs {base}"),
        ));
    }
    let contracts: [(&str, CompareFn); 3] = [
        (crate::laws::MANIFEST, crate::laws::monotonic),
        (
            crate::ci::size_budget::MANIFEST,
            crate::ci::size_budget::monotonic,
        ),
        (crate::norn_style::BASELINE, crate::norn_style::monotonic),
    ];
    for (path, compare) in contracts {
        let old = required_base_file(root, commit, path)?;
        out.extend(compare(&old, &read(&root.join(path))?)?);
    }
    out.extend(crate::proofs::control_ratchet(root, commit, &retired)?);
    out.extend(crate::proofs::runtime_ratchet(root, commit, &retired)?);
    let (old, cur): (Literals, Literals) = pair(root, commit, NON_CODE_LITERALS)?;
    for added in cur.non_code_literals.difference(&old.non_code_literals) {
        out.push(violation(
            "baseline-added-entry",
            format!("{NON_CODE_LITERALS}: {added:?} added vs {base}"),
        ));
    }
    Ok(out)
}
