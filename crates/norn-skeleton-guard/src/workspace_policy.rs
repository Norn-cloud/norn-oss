//! Policy checks combining workspace configuration and guard primitives.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use cargo_metadata::{DependencyKind, Metadata};
use serde_json::Value;

use crate::baseline_shrink::git;
use crate::{GUARD_CRATE, PinError, Ring, Violation, ZenPin, crate_rule, loaded_crates, violation};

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

pub(crate) fn is_git_object_id(id: &str) -> bool {
    id.len() == 40
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn is_plain_relative_path(path: &str) -> bool {
    !path.is_empty()
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.contains('\\'))
}

pub(crate) fn check_provenance_fields(
    tag: &str,
    up_tag: &str,
    ids: &[(&str, &str)],
    paths: &[&str],
    license: &[&str],
) -> Result<(), PinError> {
    if !tag.starts_with("norn-v") {
        return Err(PinError(format!("zen-pin: fork tag `{tag}` not norn-v*")));
    }
    if !up_tag.starts_with("zen-engine-v") {
        return Err(PinError(format!(
            "zen-pin: upstream tag `{up_tag}` not zen-engine-v*"
        )));
    }
    if let Some((w, id)) = ids.iter().find(|(_, id)| !is_git_object_id(id)) {
        return Err(PinError(format!("zen-pin: {w} `{id}` not 40-hex")));
    }
    if paths.iter().any(|p| !is_plain_relative_path(p)) {
        return Err(PinError(
            "zen-pin: vendor/licence path must be relative".to_owned(),
        ));
    }
    if license.iter().any(|f| f.is_empty()) {
        return Err(PinError(
            "zen-pin: licence needs SPDX and copyright".to_owned(),
        ));
    }
    Ok(())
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
    let pin = ZenPin::checked_in().map_err(|e| e.to_string())?;
    let lock = read(&root.join("Cargo.lock"))?;
    let mut out = crate::check_zen_lock(&lock, &pin).map_err(|e| e.to_string())?;
    out.extend(crate::check_zen_vendor(root, &pin));
    check(
        &mut out,
        lock.contains("name = \"zen-expression\""),
        "zen-pin",
        "Cargo.lock missing zen-expression",
    );
    if let Some(meta) = metadata {
        let valid = meta
            .workspace_packages()
            .into_iter()
            .find(|p| p.name.as_str() == "norn-expr")
            .and_then(|p| p.dependencies.iter().find(|d| d.name == "zen-expression"))
            .is_some_and(|d| {
                let req: BTreeSet<_> = d.features.iter().cloned().collect();
                pin.is_vendored_dependency(root, d)
                    && d.kind == DependencyKind::Normal
                    && !d.uses_default_features
                    && pin.profile.get("zen-expression") == Some(&req)
            });
        check(
            &mut out,
            valid,
            "zen-pin",
            "norn-expr must use vendored zen-expression profile",
        );
    }
    Ok(out)
}

#[expect(
    clippy::too_many_lines,
    reason = "checks all zen provenance invariants together"
)]
pub(crate) fn zen_provenance(
    root: &Path,
    members: &Members,
    metadata: Option<&Metadata>,
) -> Findings {
    let pin = ZenPin::checked_in().map_err(|e| e.to_string())?;
    let mtext = read(&root.join("Cargo.toml"))?;
    let mut out = Vec::new();
    let dir = pin
        .vendor
        .crates
        .get("zen-expression")
        .ok_or("zen pin missing zen-expression")?;
    let entry = format!(
        "zen-expression = {{ path = \"{}/{dir}\", default-features = false }}",
        pin.vendor.path
    );
    check(
        &mut out,
        mtext.contains(&entry),
        "zen-provenance",
        format!("Cargo.toml: declare `{entry}`"),
    );
    for name in crate::RETIRED_ZEN_CRATES {
        check(
            &mut out,
            !mtext.contains(name),
            "zen-retired",
            format!("Cargo.toml: `{name}` is retired"),
        );
    }
    let no_git_url = !mtext.contains("example.invalid/zen-fork") && !mtext.contains("gorules/zen");
    check(
        &mut out,
        no_git_url,
        "zen-provenance",
        "Cargo.toml: take zen from vendored path",
    );
    let allow_git = manifest(&root.join("deny.toml"))?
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
    let prov_path = "vendor/zen/provenance.json";
    let prov: Value = serde_json::from_str(&read(&root.join(prov_path))?)
        .map_err(|e| format!("{prov_path}: {e}"))?;
    let checks = [
        ("vendor", "path", &pin.vendor.path),
        ("vendor", "import_tree", &pin.vendor.import_tree),
        ("fork", "tag", &pin.fork.tag),
        ("fork", "commit", &pin.fork.commit),
    ];
    for (sec, field, exp) in checks {
        let ok = prov
            .get(sec)
            .and_then(|d| d.get(field))
            .and_then(Value::as_str)
            == Some(exp.as_str());
        check(
            &mut out,
            ok,
            "zen-provenance",
            format!("{prov_path}: {sec}.{field} != {exp}"),
        );
    }
    let _ = loaded_crates().as_deref().map_err(Clone::clone)?;
    for name in pin.vendor.crates.keys() {
        let ok =
            crate_rule(name).map(|r| r.ring) == Some(Ring::Vendored) && members.contains_key(name);
        check(
            &mut out,
            ok,
            "zen-provenance",
            format!("{name} must be vendored member"),
        );
    }
    for c in &pin.tree_gate.consumers {
        check(
            &mut out,
            members.contains_key(c.as_str()),
            "zen-provenance",
            format!("unknown consumer {c}"),
        );
    }
    if let Some(meta) = metadata {
        for pkg in meta.workspace_packages() {
            let name = pkg.name.as_str();
            if pkg.dependencies.iter().any(|d| d.name.starts_with("zen-"))
                && !pin.vendor.crates.contains_key(name)
            {
                let ok = pin.tree_gate.consumers.iter().any(|c| c == name);
                check(
                    &mut out,
                    ok,
                    "zen-provenance",
                    format!("{name} not in zen-pin consumers"),
                );
            }
        }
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

pub(crate) fn ring0_io(metadata: &Metadata) -> Findings {
    let pin = ZenPin::checked_in().map_err(|e| e.to_string())?;
    let mut out = crate::check_ring0_io_free(metadata);
    out.extend(crate::check_zen_packages(metadata, &pin));
    for name in ["zen-types", "tokio"] {
        let ok = metadata.packages.iter().any(|p| p.name.as_str() == name);
        check(
            &mut out,
            ok,
            "ring0-io",
            format!("{name} must resolve in graph"),
        );
    }
    Ok(out)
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
    let vendor_root = ZenPin::checked_in().map(|p| root.join(p.vendor.path));
    for (name, dir) in members {
        if crate_rule(name).is_some_and(|r| r.ring == Ring::Vendored) {
            match &vendor_root {
                Ok(d) => {
                    dirs.insert(
                        format!("vendored {name}"),
                        (d.clone(), Some("boundary.json")),
                    );
                }
                Err(e) => return vec![violation("zen-pin-file", e.0.clone())],
            }
        } else {
            dirs.insert(format!("crate {name}"), (dir.clone(), None));
        }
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
