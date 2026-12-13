//! Fast direct dependency checks for environments where Cargo metadata is unavailable.

use crate::{
    GUARD_CRATE, KNOWN_EDGE_VIOLATIONS, KNOWN_THIRD_PARTY_VIOLATIONS, Violation,
    check_norn_edge_kind, check_third_party_kind, crate_rule, is_zen_crate, kind_label, violation,
    workspace_policy,
};
use cargo_metadata::DependencyKind;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Checks direct manifest dependency declarations without resolving the graph.
///
/// This covers the same direct-edge allowlists as [`crate::check_dependencies`], so
/// `norn-gate check --no-cargo` can catch newly introduced manifest edges.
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
                format!(
                    "workspace crate `{name}` has no crate rule; add it to the boundary registry"
                ),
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
                check_norn_edge_kind(rule, &dep_name, kind, &mut seen_edges, &mut out);
            } else {
                check_third_party_kind(rule, &dep_name, kind, None, &mut seen_third, &mut out);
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
) -> Result<Vec<(String, DependencyKind)>, String> {
    fn add_table(
        table: Option<&toml::Value>,
        kind: DependencyKind,
        workspace: Option<&toml::Value>,
        out: &mut Vec<(String, DependencyKind)>,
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
    let targets = manifest.get("target").and_then(toml::Value::as_table);
    for group in std::iter::once(manifest).chain(targets.into_iter().flat_map(toml::Table::values))
    {
        for (section, kind) in [
            ("dependencies", DependencyKind::Normal),
            ("build-dependencies", DependencyKind::Build),
            ("dev-dependencies", DependencyKind::Development),
        ] {
            add_table(group.get(section), kind, workspace_dependencies, &mut out)?;
        }
    }
    Ok(out)
}

/// Match direct top-level imports in production modules against dependency
/// aliases. Any normal target declaration defers platform resolution to Cargo.
pub(crate) fn dev_imports(
    root: &Path,
    graph: &crate::production_ast::ModuleGraph<'_>,
) -> Result<Vec<Violation>, String> {
    let mut manifests = BTreeMap::new();
    let mut findings = Vec::new();
    for &path in graph.production_files().keys() {
        let Some(file) = graph.file(path) else {
            continue;
        };
        if file.facts.imports.is_empty() {
            continue;
        }
        let Some(krate) = crate::production_ast::source_crate(path) else {
            continue;
        };
        let aliases = match manifests.entry(krate) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let manifest = root.join("crates").join(krate).join("Cargo.toml");
                if !manifest.is_file() {
                    continue;
                }
                entry.insert(dev_only_aliases(&workspace_policy::manifest(&manifest)?))
            }
        };
        for name in &file.facts.imports {
            if aliases.contains(name) {
                findings.push(violation(
                    "dev-only-import",
                    format!(
                        "{}: production code imports test-only dependency {name}",
                        path.display()
                    ),
                ));
            }
        }
    }
    Ok(findings)
}

/// Self-dependencies enable test features on a library already available to package binaries.
fn dev_only_aliases(manifest: &toml::Value) -> BTreeSet<String> {
    let mut normal = BTreeSet::new();
    let mut dev = BTreeSet::new();
    let library = manifest
        .get("lib")
        .and_then(|lib| lib.get("name"))
        .or_else(|| manifest.get("package")?.get("name"))
        .and_then(toml::Value::as_str)
        .map(|name| name.replace('-', "_"));
    let targets = manifest.get("target").and_then(toml::Value::as_table);
    for group in std::iter::once(manifest).chain(targets.into_iter().flat_map(toml::Table::values))
    {
        for (section, names) in [
            ("dependencies", &mut normal),
            ("dev-dependencies", &mut dev),
        ] {
            if let Some(table) = group.get(section).and_then(toml::Value::as_table) {
                for (alias, spec) in table {
                    let name = alias.replace('-', "_");
                    if library.as_ref() == Some(&name)
                        && spec.get("path").and_then(toml::Value::as_str) == Some(".")
                    {
                        continue;
                    }
                    names.insert(name);
                }
            }
        }
    }
    dev.retain(|name| !normal.contains(name));
    dev
}
