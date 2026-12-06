//! Policy checks that combine workspace configuration and guard primitives.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use cargo_metadata::{DependencyKind, Metadata};
use serde_json::{Value, json};

use crate::{CRATES, GUARD_CRATE, PinError, Ring, Violation, ZenPin, crate_rule, violation};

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
            .all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains('\\'))
}

pub(crate) fn check_provenance_fields(
    tag: &str,
    upstream_base_tag: &str,
    ids: &[(&str, &str)],
    paths: &[&str],
    license: &[&str],
) -> Result<(), PinError> {
    if !tag.starts_with("norn-v") {
        return Err(PinError(format!(
            "zen-pin.json: fork tag `{tag}` is not a norn-v* tag"
        )));
    }
    if !upstream_base_tag.starts_with("zen-engine-v") {
        return Err(PinError(format!(
            "zen-pin.json: upstream base tag `{upstream_base_tag}` is not a zen-engine-v* tag"
        )));
    }
    if let Some((what, id)) = ids.iter().find(|(_, id)| !is_git_object_id(id)) {
        return Err(PinError(format!(
            "zen-pin.json: {what} `{id}` is not 40 lowercase hex"
        )));
    }
    if paths.iter().any(|path| !is_plain_relative_path(path)) {
        return Err(PinError(
            "zen-pin.json: vendor path and licence file must be plain relative paths".to_owned(),
        ));
    }
    if license.iter().any(|field| field.is_empty()) {
        return Err(PinError(
            "zen-pin.json: the vendored licence must name its SPDX id and copyright".to_owned(),
        ));
    }
    Ok(())
}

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
    let mut out = Vec::new();
    for rule in CRATES.iter().filter(|rule| rule.ring == Ring::Zero) {
        let checked = script.lines().any(|line| {
            let words = line.split_whitespace();
            line.starts_with("cargo check --locked ")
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
    let pin = ZenPin::checked_in().map_err(|err| err.to_string())?;
    let lock = read(&root.join("Cargo.lock"))?;
    let mut out = crate::check_zen_lock(&lock, &pin).map_err(|err| err.to_string())?;
    out.extend(crate::check_zen_vendor(root, &pin));
    finding(
        &mut out,
        lock.contains("name = \"zen-expression\""),
        "zen-pin",
        "Cargo.lock: zen-expression must be consumed",
    );
    if let Some(metadata) = metadata {
        let expr = metadata
            .workspace_packages()
            .into_iter()
            .find(|pkg| pkg.name.as_str() == "norn-expr");
        let dependency = expr.and_then(|pkg| {
            pkg.dependencies
                .iter()
                .find(|dep| dep.name == "zen-expression")
        });
        let valid = dependency.is_some_and(|dep| {
            let requested: BTreeSet<_> = dep.features.iter().cloned().collect();
            pin.is_vendored_dependency(root, dep)
                && dep.kind == DependencyKind::Normal
                && !dep.uses_default_features
                && pin.profile.get("zen-expression") == Some(&requested)
        });
        finding(
            &mut out,
            valid,
            "zen-pin",
            "crates/norn-expr/Cargo.toml: use the vendored zen-expression with defaults disabled and the exact Norn profile",
        );
    }
    Ok(out)
}

fn json_file(path: &Path) -> Result<Value, String> {
    serde_json::from_str(&read(path)?).map_err(|err| format!("parse {}: {err}", path.display()))
}

pub(crate) fn zen_provenance(
    root: &Path,
    members: &Members,
    metadata: Option<&Metadata>,
) -> Findings {
    let pin = ZenPin::checked_in().map_err(|err| err.to_string())?;
    let manifest = read(&root.join("Cargo.toml"))?;
    let mut out = Vec::new();
    for name in ["zen-expression", "zen-engine"] {
        let dir = pin
            .crates
            .get(name)
            .ok_or_else(|| format!("zen pin is missing {name}"))?;
        let entry = format!(
            "{name} = {{ path = \"{}/{dir}\", default-features = false }}",
            pin.vendor_path
        );
        finding(
            &mut out,
            manifest.contains(&entry),
            "zen-provenance",
            format!("Cargo.toml: declare `{entry}`"),
        );
    }
    finding(
        &mut out,
        !manifest.contains("example.invalid/zen-fork") && !manifest.contains("gorules/zen"),
        "zen-provenance",
        "Cargo.toml: take zen from its vendored path",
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
    let path = "vendor/zen/provenance.json";
    let provenance = json_file(&root.join(path))?;
    for (section, field, expected) in [
        ("vendor", "path", &pin.vendor_path),
        ("vendor", "import_tree", &pin.import_tree),
        ("fork", "tag", &pin.tag),
        ("fork", "commit", &pin.commit),
    ] {
        finding(
            &mut out,
            provenance
                .get(section)
                .and_then(|doc| doc.get(field))
                .and_then(Value::as_str)
                == Some(expected.as_str()),
            "zen-provenance",
            format!("{path}: {section}.{field} must match {expected}"),
        );
    }
    for name in pin.crates.keys() {
        finding(
            &mut out,
            crate_rule(name).map(|rule| rule.ring) == Some(Ring::Vendored)
                && members.contains_key(name),
            "zen-provenance",
            format!("Cargo.toml: {name} must be a vendored workspace member"),
        );
    }
    for consumer in &pin.consumers {
        finding(
            &mut out,
            members.contains_key(consumer.as_str()),
            "zen-provenance",
            format!("Cargo.toml: unknown zen consumer {consumer}"),
        );
    }
    if let Some(metadata) = metadata {
        for pkg in metadata.workspace_packages() {
            let name = pkg.name.as_str();
            if pkg
                .dependencies
                .iter()
                .any(|dep| dep.name.starts_with("zen-"))
                && !pin.crates.contains_key(name)
            {
                finding(
                    &mut out,
                    pin.consumers.iter().any(|consumer| consumer == name),
                    "zen-provenance",
                    format!("{name} depends on zen and must be listed in zen-pin.json"),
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

pub(crate) fn ring0_io(metadata: &Metadata) -> Findings {
    let pin = ZenPin::checked_in().map_err(|err| err.to_string())?;
    let mut out = crate::check_ring0_io_free(metadata);
    out.extend(crate::check_zen_packages(metadata, &pin));
    for name in ["zen-types", "tokio"] {
        finding(
            &mut out,
            metadata
                .packages
                .iter()
                .any(|pkg| pkg.name.as_str() == name),
            "ring0-io",
            format!("{name} must resolve in the workspace graph"),
        );
    }
    Ok(out)
}

pub(crate) fn machine_boundaries(root: &Path, selected: impl Fn(&Path) -> bool) -> Findings {
    let mut out = Vec::new();
    for rule in CRATES.iter().filter(|rule| rule.ring != Ring::Vendored) {
        let path = Path::new("crates").join(rule.name).join("boundary.toml");
        if !selected(&path) {
            continue;
        }
        let doc = manifest(&root.join(&path))?;
        for (field, expected) in [
            ("name", toml::Value::from(rule.name)),
            ("ring", toml::Value::from(format!("{:?}", rule.ring))),
            (
                "allowed_norn",
                toml::Value::from(rule.allowed_norn.to_vec()),
            ),
            (
                "dev_only_norn",
                toml::Value::from(rule.dev_only_norn.to_vec()),
            ),
            ("third_party", toml::Value::from(rule.third_party.to_vec())),
        ] {
            finding(
                &mut out,
                doc.get(field) == Some(&expected),
                "machine-boundaries",
                format!(
                    "{}: {field} must match the dependency policy ({expected})",
                    path.display()
                ),
            );
        }
    }
    Ok(out)
}

pub(crate) fn check_member_layout(
    workspace_root: &Path,
    members: &Members,
    selected: impl Fn(&Path) -> bool,
) -> Vec<Violation> {
    let mut dirs = BTreeMap::new();
    let vendor_root = ZenPin::checked_in().map(|pin| workspace_root.join(pin.vendor_path));
    for (name, dir) in members {
        if crate_rule(name).is_some_and(|rule| rule.ring == Ring::Vendored) {
            match &vendor_root {
                Ok(dir) => {
                    dirs.insert(format!("vendored {name}"), (dir.clone(), "boundary.json"));
                }
                Err(err) => return vec![violation("zen-pin-file", err.0.clone())],
            }
        } else {
            dirs.insert(format!("crate {name}"), (dir.clone(), "boundary.toml"));
        }
    }
    for surface in crate::NON_CARGO_SURFACES {
        let dir = workspace_root.join(surface);
        let file = if *surface == "tools/norn-ts" {
            "boundary.toml"
        } else {
            "boundary.json"
        };
        dirs.insert(format!("surface {surface}/"), (dir, file));
    }
    let mut out = Vec::new();
    for (label, (dir, boundary)) in dirs {
        for file in ["README.md", boundary] {
            let path = dir.join(file);
            if !selected(&path) {
                continue;
            }
            if !path.is_file() {
                out.push(violation(
                    "boundary-file",
                    format!("{label} is missing {file} ({})", dir.display()),
                ));
            } else if file == "boundary.toml"
                && let Err(err) = manifest(&path)
            {
                out.push(violation("boundary-file", err));
            }
        }
    }
    out
}
