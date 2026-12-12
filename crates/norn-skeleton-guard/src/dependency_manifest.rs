//! Fast direct dependency checks for environments where Cargo metadata is unavailable.

use super::*;

/// Checks direct manifest dependency declarations without resolving the graph.
///
/// This covers the same direct-edge allowlists as [`check_dependencies`], so
/// `norn-guard check --no-cargo` can catch newly introduced manifest edges.
/// Transitive dependencies and vendored source paths still require metadata.
pub fn check_declared_dependencies(root: &Path) -> Result<Vec<Violation>, String> {
    let (members, _) = workspace_policy::manifest_members(root)?;
    let workspace_manifest = workspace_policy::manifest(&root.join("Cargo.toml"))?;
    let workspace_dependencies = workspace_manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"));
    let member_names: BTreeSet<_> = members.keys().cloned().collect();
    let mut out = Vec::new();
    let mut seen_edges = BTreeSet::new();
    let mut seen_third = BTreeSet::new();

    for (name, dir) in members {
        let Some(rule) = crate_rule(&name) else {
            out.push(violation(
                "crate-unclassified",
                format!("workspace crate `{name}` has no crate rule; add its boundary.toml"),
            ));
            continue;
        };
        let manifest_path = dir.join("Cargo.toml");
        let manifest = workspace_policy::manifest(&manifest_path)?;
        let package_dependencies = manifest_dependencies(&manifest, workspace_dependencies)
            .map_err(|error| format!("parse {}: {error}", manifest_path.display()))?;
        for (dep_name, kind) in package_dependencies {
            if is_zen_crate(&dep_name) {
                continue;
            }
            let kind = match kind {
                None => DependencyKind::Normal,
                Some("dev") => DependencyKind::Development,
                Some("build") => DependencyKind::Build,
                Some(_) => return Err("invalid declared dependency kind".to_owned()),
            };
            if dep_name == GUARD_CRATE {
                out.push(violation(
                    "guard-dependency",
                    format!("`{name}` depends on `{GUARD_CRATE}` ({} dependency); the guard is its own workspace and no Norn crate may take it", kind_label(kind)),
                ));
                continue;
            }
            if dep_name == name {
                continue;
            }
            if member_names.contains(&dep_name) {
                check_norn_edge_kind(&rule, &dep_name, kind, &mut seen_edges, &mut out);
            } else {
                check_declared_third_party(&rule, &dep_name, kind, &mut seen_third, &mut out);
            }
        }
    }
    for (from, to, _) in KNOWN_EDGE_VIOLATIONS {
        if !seen_edges.contains(&(*from, *to)) {
            out.push(violation(
                "stale-allowlist",
                format!("known violation `{from}` → `{to}` no longer exists; delete it from KNOWN_EDGE_VIOLATIONS and baseline.json"),
            ));
        }
    }
    for (krate, dep, _) in KNOWN_THIRD_PARTY_VIOLATIONS {
        if !seen_third.contains(&(*krate, *dep)) {
            out.push(violation(
                "stale-allowlist",
                format!("known third-party violation `{krate}` → `{dep}` no longer exists; delete it from KNOWN_THIRD_PARTY_VIOLATIONS and baseline.json"),
            ));
        }
    }
    Ok(out)
}

fn manifest_dependencies(
    manifest: &toml::Value,
    workspace_dependencies: Option<&toml::Value>,
) -> Result<Vec<(String, Option<&'static str>)>, String> {
    fn add_table(
        table: Option<&toml::Value>,
        kind: Option<&'static str>,
        workspace: Option<&toml::Value>,
        out: &mut Vec<(String, Option<&'static str>)>,
    ) -> Result<(), String> {
        let Some(table) = table.and_then(toml::Value::as_table) else {
            return Ok(());
        };
        for (alias, spec) in table {
            let inherited = spec
                .as_table()
                .and_then(|settings| settings.get("workspace"))
                .and_then(toml::Value::as_bool)
                .unwrap_or(false);
            let package_name = if inherited {
                workspace
                    .and_then(toml::Value::as_table)
                    .and_then(|deps| deps.get(alias))
                    .ok_or_else(|| format!("workspace dependency `{alias}` is not declared"))?
            } else {
                spec
            };
            let package_name = package_name
                .as_table()
                .and_then(|settings| settings.get("package"))
                .and_then(toml::Value::as_str)
                .unwrap_or(alias)
                .to_owned();
            out.push((package_name, kind));
        }
        Ok(())
    }

    let mut out = Vec::new();
    for (section, kind) in [
        ("dependencies", None),
        ("build-dependencies", Some("build")),
        ("dev-dependencies", Some("dev")),
    ] {
        add_table(
            manifest.get(section),
            kind,
            workspace_dependencies,
            &mut out,
        )?;
    }
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for target in targets.values() {
            for (section, kind) in [
                ("dependencies", None),
                ("build-dependencies", Some("build")),
                ("dev-dependencies", Some("dev")),
            ] {
                add_table(target.get(section), kind, workspace_dependencies, &mut out)?;
            }
        }
    }
    Ok(out)
}
