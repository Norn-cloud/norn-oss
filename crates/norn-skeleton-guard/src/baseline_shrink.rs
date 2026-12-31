use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use serde::Deserialize;

use crate::soundness_guards::VERUS_MANIFEST_PATH;
use crate::workspace_policy::read;
use crate::{Violation, violation};

const NON_CODE_LITERALS: &str = "crates/norn-checker/tests/non_code_literals.baseline.json";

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

#[expect(
    clippy::disallowed_methods,
    reason = "reads base commit blobs from Git"
)]
pub(crate) fn base_blob(root: &Path, commit: &str, path: &str) -> Result<Option<String>, String> {
    let spec = format!("{commit}:{path}");
    let out = Command::new("git")
        .current_dir(root)
        .args(["cat-file", "blob", &spec])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Ok(None);
    }
    String::from_utf8(out.stdout)
        .map(Some)
        .map_err(|e| format!("{spec}: {e}"))
}

pub(crate) fn check(root: &Path, base: &str) -> Result<Vec<Violation>, String> {
    let rev = format!("{base}^{{commit}}");
    let commit = git(root, &["rev-parse", "--verify", "--end-of-options", &rev])?;
    let commit = commit.trim_end();
    let mut out = Vec::new();
    let retired = crate::assurance::retirements(root)?;

    if let Some(old_raw) = base_blob(root, commit, crate::cli_compat::PATH)? {
        let old: crate::cli_compat::Command = serde_json::from_str(&old_raw)
            .map_err(|e| format!("{}: {e}", crate::cli_compat::PATH))?;
        let cur: crate::cli_compat::Command =
            serde_json::from_str(&read(&root.join(crate::cli_compat::PATH))?)
                .map_err(|e| format!("{}: {e}", crate::cli_compat::PATH))?;
        if !cur.is_v1_to_v2_transition(&old) {
            cur.compare(&old, "norn", &retired, &mut out);
        }
    }
    if let Some(old_raw) = base_blob(root, commit, VERUS_MANIFEST_PATH)? {
        let old: VerusManifest =
            serde_json::from_str(&old_raw).map_err(|e| format!("{VERUS_MANIFEST_PATH}: {e}"))?;
        let cur: VerusManifest = serde_json::from_str(&read(&root.join(VERUS_MANIFEST_PATH))?)
            .map_err(|e| format!("{VERUS_MANIFEST_PATH}: {e}"))?;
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
        if let Some(old) = base_blob(root, commit, path)? {
            out.extend(compare(&old, &read(&root.join(path))?)?);
        }
    }
    if let Some(old_raw) = base_blob(root, commit, NON_CODE_LITERALS)? {
        let old: Literals =
            serde_json::from_str(&old_raw).map_err(|e| format!("{NON_CODE_LITERALS}: {e}"))?;
        let cur: Literals = serde_json::from_str(&read(&root.join(NON_CODE_LITERALS))?)
            .map_err(|e| format!("{NON_CODE_LITERALS}: {e}"))?;
        for added in cur.non_code_literals.difference(&old.non_code_literals) {
            out.push(violation(
                "baseline-added-entry",
                format!("{NON_CODE_LITERALS}: {added:?} added vs {base}"),
            ));
        }
    }
    Ok(out)
}
