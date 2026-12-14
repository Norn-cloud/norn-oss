//! Policy checks that combine workspace configuration and guard primitives.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use cargo_metadata::Metadata;
use serde_json::{Value, json};

use crate::{GUARD_CRATE, Ring, Violation, is_zen_crate, loaded_crates, violation};

pub(crate) type Findings = Result<Vec<Violation>, String>;
pub(crate) type Members = BTreeMap<String, PathBuf>;

pub(crate) fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))
}

pub(crate) fn manifest(path: &Path) -> Result<toml::Value, String> {
    read(path)?
        .parse::<toml::Table>()
        .map(toml::Value::Table)
        .map_err(|err| format!("parse {}: {err}", path.display()))
}

fn finding(out: &mut Vec<Violation>, passed: bool, rule: &'static str, message: impl Into<String>) {
    if !passed {
        out.push(violation(rule, message.into()));
    }
}

pub(crate) fn members(metadata: &Metadata) -> Members {
    metadata
        .workspace_packages()
        .into_iter()
        .filter_map(|pkg| {
            let dir = pkg.manifest_path.parent()?.as_std_path().to_path_buf();
            Some((pkg.name.to_string(), dir))
        })
        .collect()
}

pub(crate) fn manifest_members(root: &Path) -> Result<(Members, BTreeSet<String>), String> {
    let path = root.join("Cargo.toml");
    let document = manifest(&path)?;
    let workspace = document
        .get("workspace")
        .ok_or("missing [workspace] in Cargo.toml")?;
    let read_dirs = |key| -> Result<Members, String> {
        workspace
            .get(key)
            .and_then(toml::Value::as_array)
            .ok_or_else(|| format!("Cargo.toml workspace.{key} must list member directories"))?
            .iter()
            .map(|value| {
                let dir = root.join(value.as_str().ok_or("workspace member must be a path")?);
                let name = manifest(&dir.join("Cargo.toml"))?
                    .get("package")
                    .and_then(|package| package.get("name"))
                    .and_then(toml::Value::as_str)
                    .ok_or_else(|| format!("missing package.name in {}", dir.display()))?
                    .to_owned();
                Ok((name, dir))
            })
            .collect()
    };
    let members = read_dirs("members")?;
    let defaults = if workspace.get("default-members").is_some() {
        read_dirs("default-members")?.into_keys().collect()
    } else {
        members.keys().cloned().collect()
    };
    Ok((members, defaults))
}

pub(crate) fn default_members(members: &Members, actual: &BTreeSet<String>) -> Vec<Violation> {
    let expected: BTreeSet<_> = members
        .keys()
        .filter(|name| name.as_str() != "norn-analytics-duckdb")
        .cloned()
        .collect();
    let mut out = Vec::new();
    for name in expected.difference(actual) {
        out.push(violation(
            "default-members",
            format!("Cargo.toml: add {name} to default-members"),
        ));
    }
    for name in actual.difference(&expected) {
        out.push(violation(
            "default-members",
            format!("Cargo.toml: remove {name} from default-members"),
        ));
    }
    out
}

pub(crate) fn wasm_targets(root: &Path) -> Findings {
    let path = "crates/norn-checker-wasm/moon.yml";
    let project = crate::ci::yaml::parse(&read(&root.join(path))?)?;
    let script = project
        .get("tasks")
        .and_then(|tasks| tasks.get("target"))
        .and_then(|task| task.get("script"))
        .and_then(crate::ci::yaml::Value::as_str)
        .ok_or("missing wasm:target shell script")?;
    let rules = loaded_crates().as_deref().map_err(Clone::clone)?;
    let mut out = Vec::new();
    for rule in rules.iter().filter(|rule| rule.ring == Ring::Zero) {
        let checked = script.lines().any(|line| {
            let line = line.trim_start();
            let command = line
                .strip_prefix("bun scripts/ci/task-env.ts with-checks-cache wasm-target ")
                .unwrap_or(line);
            let words = command.split_whitespace();
            command.starts_with("cargo check --locked ")
                && line.contains("--target wasm32-unknown-unknown")
                && words
                    .clone()
                    .zip(words.skip(1))
                    .any(|(argument, package)| argument == "-p" && package == rule.name)
        });
        finding(
            &mut out,
            checked,
            "ring0-wasm-targets",
            format!(
                "{path}: Ring-0 crate `{}` is missing from the wasm32 task",
                rule.name
            ),
        );
    }
    Ok(out)
}

pub(crate) fn jiff_bans(root: &Path) -> Findings {
    let config = manifest(&root.join("clippy.toml"))?;
    let banned = config
        .get("disallowed-methods")
        .and_then(toml::Value::as_array)
        .ok_or("clippy.toml disallowed-methods must be an array")?;
    let mut out = Vec::new();
    for path in [
        "std::time::SystemTime::now",
        "jiff::Timestamp::now",
        "jiff::Zoned::now",
        "jiff::tz::TimeZone::system",
        "jiff::tz::TimeZone::try_system",
        "jiff::tz::db",
    ] {
        finding(
            &mut out,
            banned
                .iter()
                .any(|entry| entry.get("path").and_then(toml::Value::as_str) == Some(path)),
            "jiff-clock-bans",
            format!("clippy.toml: ban `{path}`"),
        );
    }
    Ok(out)
}

pub(crate) fn zen_vendor(root: &Path, metadata: Option<&Metadata>) -> Findings {
    let lock = read(&root.join("Cargo.lock"))?;
    let mut out = crate::check_zen_lock(&lock).map_err(|err| err.to_string())?;
    finding(
        &mut out,
        !root.join("vendor/zen").exists(),
        "zen-retired",
        "vendor/zen has been retired and must not exist",
    );
    if let Some(metadata) = metadata {
        out.extend(crate::check_zen_packages(metadata));
    }
    Ok(out)
}

pub(crate) fn zen_provenance(
    root: &Path,
    members: &Members,
    metadata: Option<&Metadata>,
) -> Findings {
    let manifest = read(&root.join("Cargo.toml"))?;
    let mut out = Vec::new();
    for name in crate::RETIRED_ZEN_CRATES {
        finding(
            &mut out,
            !manifest.contains(name),
            "zen-retired",
            format!("Cargo.toml: `{name}` is retired and may not be declared"),
        );
    }
    finding(
        &mut out,
        !manifest.contains("vendor/zen")
            && !manifest.contains("example.invalid/zen-fork")
            && !manifest.contains("gorules/zen"),
        "zen-retired",
        "Cargo.toml: vendor/zen and zen forks are retired",
    );
    let deny = self::manifest(&root.join("deny.toml"))?;
    let allow_git = deny
        .get("sources")
        .and_then(|sources| sources.get("allow-git"))
        .and_then(toml::Value::as_array)
        .map_or(0, Vec::len);
    finding(
        &mut out,
        allow_git == 0,
        "zen-provenance",
        "deny.toml: admit no git sources",
    );
    let denied = deny
        .get("bans")
        .and_then(|bans| bans.get("deny"))
        .and_then(toml::Value::as_array);
    for name in crate::RETIRED_ZEN_CRATES {
        let banned = denied.is_some_and(|entries| {
            entries.iter().any(|entry| {
                entry.get("crate").and_then(toml::Value::as_str) == Some(*name)
                    && entry.get("wrappers").is_none()
            })
        });
        finding(
            &mut out,
            banned,
            "zen-provenance",
            format!("deny.toml: ban retired crate `{name}` without wrappers"),
        );
    }
    for name in members.keys() {
        finding(
            &mut out,
            !is_zen_crate(name),
            "zen-retired",
            format!("Cargo.toml: retired zen crate `{name}` may not be a workspace member"),
        );
    }
    if let Some(metadata) = metadata {
        for pkg in metadata.workspace_packages() {
            let name = pkg.name.as_str();
            for dep in &pkg.dependencies {
                finding(
                    &mut out,
                    !is_zen_crate(&dep.name),
                    "zen-retired",
                    format!("{name} depends on retired zen crate `{}`", dep.name),
                );
            }
        }
    }
    Ok(out)
}

pub(crate) fn allowlists(baseline: &str) -> Findings {
    let doc: Value = serde_json::from_str(baseline).map_err(|err| err.to_string())?;
    let mut out = crate::check_baseline(baseline).map_err(|err| err.to_string())?;
    for key in ["norn_edges", "third_party", "norn_ir_validators"] {
        finding(
            &mut out,
            doc.get(key) == Some(&json!([])),
            "frozen-allowlists",
            format!("baseline.json: {key} must be empty"),
        );
    }
    Ok(out)
}

pub(crate) fn ci_profile(root: &Path, guard: &Path) -> Findings {
    let path = ".config/nextest.toml";
    let root_config = manifest(&root.join(path))?;
    let guard_config = manifest(&guard.join(path))?;
    let profile = |config: &toml::Value| {
        config
            .get("profile")
            .and_then(|entry| entry.get("ci"))
            .cloned()
    };
    let root_profile = profile(&root_config);
    let mut out = Vec::new();
    finding(
        &mut out,
        root_profile.is_some() && root_profile == profile(&guard_config),
        "guard-ci-profile",
        "crates/norn-skeleton-guard/.config/nextest.toml: the ci profile must match the root",
    );
    Ok(out)
}

pub(crate) fn guard_workspace(
    guard: &Path,
    members: &Members,
    metadata: Option<&Metadata>,
) -> Findings {
    let mut out = Vec::new();
    finding(
        &mut out,
        !members.contains_key(GUARD_CRATE),
        "guard-workspace",
        "Cargo.toml: the root workspace must not list the guard",
    );
    let path = guard.join("Cargo.toml");
    let valid = if metadata.is_some() {
        cargo_metadata::MetadataCommand::new()
            .current_dir(guard)
            .manifest_path(&path)
            .no_deps()
            .exec()
            .map_err(|err| format!("guard workspace metadata: {err}"))?
            .workspace_root
            .as_std_path()
            == guard
    } else {
        manifest(&path)?.get("workspace").is_some()
    };
    finding(
        &mut out,
        valid,
        "guard-workspace",
        "crates/norn-skeleton-guard/Cargo.toml: the guard must be its own workspace",
    );
    finding(
        &mut out,
        guard.join("Cargo.lock").is_file(),
        "guard-workspace",
        "crates/norn-skeleton-guard/Cargo.lock: the guard must keep its own lockfile",
    );
    Ok(out)
}

pub(crate) fn ring0_io(metadata: &Metadata) -> Vec<Violation> {
    let mut out = crate::check_ring0_io_free(metadata);
    out.extend(crate::check_zen_packages(metadata));
    finding(
        &mut out,
        metadata
            .packages
            .iter()
            .any(|pkg| pkg.name.as_str() == "tokio"),
        "ring0-io",
        "tokio must resolve in the workspace graph",
    );
    out
}

pub(crate) fn machine_boundaries(root: &Path) -> Vec<Violation> {
    crate::crate_table(root)
        .err()
        .map(|err| violation("machine-boundaries", err))
        .into_iter()
        .collect()
}

pub(crate) fn check_member_layout(
    workspace_root: &Path,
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
    for surface in crate::NON_CARGO_SURFACES {
        let dir = workspace_root.join(surface);
        let file = (!crate::boundaries::surface(surface)).then_some("boundary.json");
        dirs.insert(format!("surface {surface}/"), (dir, file));
    }
    let mut out = Vec::new();
    for (label, (dir, boundary)) in dirs {
        for file in std::iter::once("README.md").chain(boundary) {
            let path = dir.join(file);
            if selected(&path) && !path.is_file() {
                out.push(violation(
                    "boundary-file",
                    format!("{label} is missing {file} ({})", dir.display()),
                ));
            }
        }
    }
    out
}
