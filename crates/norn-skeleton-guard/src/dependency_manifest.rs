//! Fast direct dependency checks for environments where Cargo metadata is unavailable.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use cargo_metadata::DependencyKind;

use crate::{
    GUARD_CRATE, Violation, check_norn_edge, check_third_party, crate_rule, is_zen_crate,
    kind_label, violation, workspace_policy,
};

/// Checks direct manifest dependency declarations without resolving the graph.
pub fn check_declared_dependencies(root: &Path) -> Result<Vec<Violation>, String> {
    let (members, _) = workspace_policy::manifest_members(root)?;
    let ws_manifest = workspace_policy::manifest(&root.join("Cargo.toml"))?;
    let ws_deps = ws_manifest
        .get("workspace")
        .and_then(|w| w.get("dependencies"));
    let member_names: BTreeSet<_> = members.keys().cloned().collect();
    let mut out = Vec::new();
    for (name, dir) in members {
        let Some(rule) = crate_rule(&name) else {
            out.push(violation(
                "crate-unclassified",
                format!("workspace crate `{name}` has no crate rule"),
            ));
            continue;
        };
        let path = dir.join("Cargo.toml");
        let manifest = workspace_policy::manifest(&path)?;
        let deps = manifest_dependencies(&manifest, ws_deps)
            .map_err(|e| format!("parse {}: {e}", path.display()))?;
        for (dep_name, kind) in deps {
            if is_zen_crate(&dep_name) || dep_name == name {
                continue;
            }
            if dep_name == GUARD_CRATE {
                out.push(violation(
                    "guard-dependency",
                    format!("`{name}` depends on `{GUARD_CRATE}` ({})", kind_label(kind)),
                ));
                continue;
            }
            if member_names.contains(&dep_name) {
                check_norn_edge(rule, &dep_name, kind, &mut out);
            } else {
                check_third_party(rule, &dep_name, kind, None, &mut out);
            }
        }
    }
    Ok(out)
}

fn manifest_dependencies(
    manifest: &toml::Value,
    ws_deps: Option<&toml::Value>,
) -> Result<Vec<(String, DependencyKind)>, String> {
    let mut out = Vec::new();
    let targets = manifest.get("target").and_then(toml::Value::as_table);
    for group in std::iter::once(manifest).chain(targets.into_iter().flat_map(toml::Table::values))
    {
        for (section, kind) in [
            ("dependencies", DependencyKind::Normal),
            ("build-dependencies", DependencyKind::Build),
            ("dev-dependencies", DependencyKind::Development),
        ] {
            let Some(table) = group.get(section).and_then(toml::Value::as_table) else {
                continue;
            };
            for (alias, spec) in table {
                let inherited = spec
                    .as_table()
                    .and_then(|s| s.get("workspace"))
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(false);
                let target = if inherited {
                    ws_deps
                        .and_then(toml::Value::as_table)
                        .and_then(|d| d.get(alias))
                        .ok_or_else(|| format!("workspace dependency `{alias}` is not declared"))?
                } else {
                    spec
                };
                let pkg = target
                    .as_table()
                    .and_then(|s| s.get("package"))
                    .and_then(toml::Value::as_str)
                    .unwrap_or(alias)
                    .to_owned();
                out.push((pkg, kind));
            }
        }
    }
    Ok(out)
}

/// Match direct top-level imports in production modules against dev-only dependency aliases.
pub(crate) fn dev_imports(
    root: &Path,
    graph: &crate::production_ast::ModuleGraph<'_>,
) -> Result<Vec<Violation>, String> {
    let (mut manifests, mut findings) = (BTreeMap::new(), Vec::new());
    for &path in graph.production_files().keys() {
        let Some(file) = graph.file(path).filter(|f| !f.facts.ast.imports.is_empty()) else {
            continue;
        };
        let Some(krate) = crate::production_ast::source_crate(path) else {
            continue;
        };
        let aliases = match manifests.entry(krate) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                let path = root.join("crates").join(krate).join("Cargo.toml");
                if !path.is_file() {
                    continue;
                }
                e.insert(dev_only_aliases(&workspace_policy::manifest(&path)?))
            }
        };
        for name in &file.facts.ast.imports {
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

fn dev_only_aliases(manifest: &toml::Value) -> BTreeSet<String> {
    let (mut normal, mut dev) = (BTreeSet::new(), BTreeSet::new());
    let lib = manifest
        .get("lib")
        .and_then(|l| l.get("name"))
        .or_else(|| manifest.get("package")?.get("name"))
        .and_then(toml::Value::as_str)
        .map(|n| n.replace('-', "_"));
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
                    if lib.as_ref() == Some(&name)
                        && spec.get("path").and_then(toml::Value::as_str) == Some(".")
                    {
                        continue;
                    }
                    names.insert(name);
                }
            }
        }
    }
    dev.retain(|n| !normal.contains(n));
    dev
}
