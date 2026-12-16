#![doc = " Policy checks combining workspace configuration and guard primitives."]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use cargo_metadata::Metadata;

use crate::baseline_shrink::git;
use crate::{GUARD_CRATE, Ring, Violation, loaded_crates, violation};

pub(crate) struct FileEntry {
    pub(crate) path: String,
}

pub(crate) fn list_files(root: &Path) -> Result<Vec<FileEntry>, String> {
    let args = [
        "ls-files",
        "--cached",
        "--others",
        "--exclude-standard",
        "-z",
    ];
    let out = git(root, &args)?;
    Ok(out
        .split_terminator('\0')
        .map(|p| FileEntry { path: p.to_owned() })
        .collect())
}

pub(crate) type Findings = Result<Vec<Violation>, String>;
pub(crate) type Members = BTreeMap<String, PathBuf>;

pub(crate) fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))
}

pub(crate) fn manifest(path: &Path) -> Result<toml::Value, String> {
    read(path)?
        .parse::<toml::Table>()
        .map(toml::Value::Table)
        .map_err(|e| format!("parse {}: {e}", path.display()))
}

fn check(out: &mut Vec<Violation>, ok: bool, rule: &'static str, msg: impl Into<String>) {
    if !ok {
        out.push(violation(rule, msg.into()));
    }
}

pub(crate) fn members(metadata: &Metadata) -> Members {
    metadata
        .workspace_packages()
        .into_iter()
        .filter_map(|p| {
            Some((
                p.name.to_string(),
                p.manifest_path.parent()?.as_std_path().to_path_buf(),
            ))
        })
        .collect()
}

pub(crate) fn manifest_members(root: &Path) -> Result<(Members, BTreeSet<String>), String> {
    let doc = manifest(&root.join("Cargo.toml"))?;
    let ws = doc
        .get("workspace")
        .ok_or("missing [workspace] in Cargo.toml")?;
    let read_dirs = |key| -> Result<Members, String> {
        let arr = ws
            .get(key)
            .and_then(toml::Value::as_array)
            .ok_or_else(|| format!("missing workspace.{key}"))?;
        let mut out = Members::new();
        for v in arr {
            let dir = root.join(v.as_str().ok_or("member must be string")?);
            let pkg = manifest(&dir.join("Cargo.toml"))?;
            let name = pkg
                .get("package")
                .and_then(|p| p.get("name"))
                .and_then(toml::Value::as_str)
                .ok_or_else(|| format!("missing package.name in {}", dir.display()))?;
            out.insert(name.to_owned(), dir);
        }
        Ok(out)
    };
    let members = read_dirs("members")?;
    let defaults = if ws.get("default-members").is_some() {
        read_dirs("default-members")?.into_keys().collect()
    } else {
        members.keys().cloned().collect()
    };
    Ok((members, defaults))
}

pub(crate) fn default_members(members: &Members, actual: &BTreeSet<String>) -> Vec<Violation> {
    let exp: BTreeSet<_> = members
        .keys()
        .filter(|n| n.as_str() != "norn-analytics-duckdb")
        .cloned()
        .collect();
    let mut out = Vec::new();
    for n in exp.difference(actual) {
        out.push(violation("default-members", format!("Cargo.toml: add {n}")));
    }
    for n in actual.difference(&exp) {
        out.push(violation(
            "default-members",
            format!("Cargo.toml: remove {n}"),
        ));
    }
    out
}

pub(crate) fn wasm_targets(root: &Path) -> Findings {
    let path = "crates/norn-checker-wasm/moon.yml";
    let text = read(&root.join(path))?;
    let rules = loaded_crates().as_deref().map_err(Clone::clone)?;
    let mut out = Vec::new();
    for rule in rules.iter().filter(|r| r.ring == Ring::Zero) {
        let ok = text.lines().any(|line| {
            let l = line.trim_start();
            let cmd = l
                .strip_prefix("bun scripts/ci/task-env.ts with-checks-cache wasm-target ")
                .unwrap_or(l);
            let w = cmd.split_whitespace();
            cmd.starts_with("cargo check --locked ")
                && l.contains("--target wasm32-unknown-unknown")
                && w.clone()
                    .zip(w.skip(1))
                    .any(|(a, p)| a == "-p" && p == rule.name)
        });
        check(
            &mut out,
            ok,
            "ring0-wasm-targets",
            format!("{path}: missing `{}`", rule.name),
        );
    }
    Ok(out)
}

pub(crate) fn jiff_bans(root: &Path) -> Findings {
    let cfg = manifest(&root.join("clippy.toml"))?;
    let banned = cfg
        .get("disallowed-methods")
        .and_then(toml::Value::as_array)
        .ok_or("clippy.toml missing disallowed-methods")?;
    let mut out = Vec::new();
    let methods = [
        "std::time::SystemTime::now",
        "jiff::Timestamp::now",
        "jiff::Zoned::now",
        "jiff::tz::TimeZone::system",
        "jiff::tz::TimeZone::try_system",
        "jiff::tz::db",
    ];
    for p in methods {
        let ok = banned
            .iter()
            .any(|e| e.get("path").and_then(toml::Value::as_str) == Some(p));
        check(
            &mut out,
            ok,
            "jiff-clock-bans",
            format!("clippy.toml: ban `{p}`"),
        );
    }
    Ok(out)
}

pub(crate) fn zen_vendor(root: &Path, metadata: Option<&Metadata>) -> Findings {
    let lock = read(&root.join("Cargo.lock"))?;
    let mut out = crate::check_zen_lock(&lock).map_err(|e| e.to_string())?;
    check(
        &mut out,
        !root.join("vendor/zen").exists(),
        "zen-retired",
        "vendor/zen has been retired and must not exist",
    );
    if let Some(meta) = metadata {
        out.extend(crate::check_zen_packages(meta));
    }
    Ok(out)
}

pub(crate) fn zen_provenance(
    root: &Path,
    _members: &Members,
    metadata: Option<&Metadata>,
) -> Findings {
    let mtext = read(&root.join("Cargo.toml"))?;
    let mut out = Vec::new();
    for name in crate::RETIRED_ZEN_CRATES {
        check(
            &mut out,
            !mtext.contains(name),
            "zen-retired",
            format!("Cargo.toml: `{name}` is retired"),
        );
    }
    let no_zen = !mtext.contains("vendor/zen")
        && !mtext.contains("example.invalid/zen-fork")
        && !mtext.contains("gorules/zen");
    check(
        &mut out,
        no_zen,
        "zen-retired",
        "Cargo.toml: vendor/zen and zen forks are retired",
    );
    let deny = manifest(&root.join("deny.toml"))?;
    let allow_git = deny
        .get("sources")
        .and_then(|s| s.get("allow-git"))
        .and_then(toml::Value::as_array)
        .map_or(0, Vec::len);
    check(
        &mut out,
        allow_git == 0,
        "zen-provenance",
        "deny.toml: admit no git sources",
    );
    let denied = deny
        .get("bans")
        .and_then(|b| b.get("deny"))
        .and_then(toml::Value::as_array);
    for name in crate::RETIRED_ZEN_CRATES {
        let banned = denied.is_some_and(|entries| {
            entries.iter().any(|entry| {
                entry.get("crate").and_then(toml::Value::as_str) == Some(*name)
                    && entry.get("wrappers").is_none()
            })
        });
        check(
            &mut out,
            banned,
            "zen-retired",
            format!("deny.toml: ban retired `{name}` without wrappers"),
        );
    }
    if let Some(meta) = metadata {
        out.extend(crate::check_zen_packages(meta));
    }
    Ok(out)
}

pub(crate) fn ci_profile(root: &Path, guard: &Path) -> Findings {
    let p = ".config/nextest.toml";
    let prof = |v: &toml::Value| v.get("profile").and_then(|e| e.get("ci")).cloned();
    let root_p = prof(&manifest(&root.join(p))?);
    let mut out = Vec::new();
    let ok = root_p.is_some() && root_p == prof(&manifest(&guard.join(p))?);
    check(
        &mut out,
        ok,
        "guard-ci-profile",
        "guard nextest ci profile must match root",
    );
    Ok(out)
}

pub(crate) fn guard_workspace(
    guard: &Path,
    members: &Members,
    metadata: Option<&Metadata>,
) -> Findings {
    let mut out = Vec::new();
    check(
        &mut out,
        !members.contains_key(GUARD_CRATE),
        "guard-workspace",
        "root must not list guard",
    );
    let path = guard.join("Cargo.toml");
    let valid = if metadata.is_some() {
        let meta = cargo_metadata::MetadataCommand::new()
            .current_dir(guard)
            .manifest_path(&path)
            .no_deps()
            .exec()
            .map_err(|e| format!("guard metadata: {e}"))?;
        meta.workspace_root.as_std_path() == guard
    } else {
        manifest(&path)?.get("workspace").is_some()
    };
    check(
        &mut out,
        valid,
        "guard-workspace",
        "guard must be its own workspace",
    );
    check(
        &mut out,
        guard.join("Cargo.lock").is_file(),
        "guard-workspace",
        "guard needs Cargo.lock",
    );
    Ok(out)
}

pub(crate) fn ring0_io(metadata: &Metadata) -> Vec<Violation> {
    let mut out = crate::check_ring0_io_free(metadata);
    out.extend(crate::check_zen_packages(metadata));
    let ok = metadata.packages.iter().any(|p| p.name.as_str() == "tokio");
    check(
        &mut out,
        ok,
        "ring0-io",
        "tokio must resolve in graph".to_owned(),
    );
    out
}

pub(crate) fn machine_boundaries(root: &Path) -> Vec<Violation> {
    crate::crate_table(root)
        .err()
        .map(|e| violation("machine-boundaries", e))
        .into_iter()
        .collect()
}

pub(crate) fn check_member_layout(
    root: &Path,
    members: &Members,
    selected: impl Fn(&Path) -> bool,
) -> Vec<Violation> {
    if let Err(err) = loaded_crates() {
        return vec![violation("crate-table", err.clone())];
    }
    let mut dirs = BTreeMap::new();
    for (name, dir) in members {
        dirs.insert(format!("crate {name}"), (dir.clone(), None));
    }
    for s in crate::NON_CARGO_SURFACES {
        let file = (!crate::boundaries::surface(s)).then_some("boundary.json");
        dirs.insert(format!("surface {s}/"), (root.join(s), file));
    }
    let mut out = Vec::new();
    for (label, (dir, boundary)) in dirs {
        for file in std::iter::once("README.md").chain(boundary) {
            let p = dir.join(file);
            if selected(&p) && !p.is_file() {
                out.push(violation(
                    "boundary-file",
                    format!("{label} missing {file}"),
                ));
            }
        }
    }
    out
}
