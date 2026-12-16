#![doc = " Ring-0 / Ring-1 architectural boundary guards."]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use cargo_metadata::Metadata;

use crate::ci::cache::{ModNode, Summaries, resolve_module_declarations, scan_summaries};
use crate::production_ast::normalize;
use crate::{
    Ring, ScanError, Violation, crate_rule, crate_table_scan_error, loaded_crates, violation,
};

pub const RING0_CORE_CRATES: &[&str] = &[
    "norn-canonical",
    "norn-ir",
    "norn-expr",
    "norn-checker",
    "norn-kernel",
];
pub const NORN_IR_SCHEMA_WIDGET_MODULES: &[&str] = &[
    "crates/norn-ir/src/widget.rs",
    "crates/norn-ir/src/widget_ux.rs",
];
pub const RING0_UI_MIGRATION_ISSUE: &str = "#1613";
pub const RING1_UI_INTERNAL_FEATURE: &str = "ring1-ui-internal";
pub const RING1_UI_OWNER_CRATE: &str = "norn-ui-checker";
pub const RING1_UI_SEALED_IDENTS: &[&str] = &[
    "__ring1_ui_seam",
    "__ring1_ui",
    "Ring1UiSeal",
    "Ring1UiHook",
    "UiValidator",
];

const HOST_ADAPTERS: &str = "norn-cell norn-cell-do norn-cell-rivet norn-api norn-cli norn-checker-wasm norn-dataplane rusqlite libsqlite3-sys axum tokio worker rivetkit hyper tower reqwest sqlx mio socket2 async-std smol ureq wasmtime rquickjs helix-db";
const OLAP_LAKE: &str = "duckdb libduckdb-sys datafusion arrow parquet polars object_store iceberg deltalake clickhouse lance vortex norn-analytics";
const UI_FRAMEWORKS: &str = "norn-ui-checker yew leptos dioxus egui iced tauri";
const DIRECT_UI: &str = "wasm-bindgen web-sys js-sys";

fn matches_prefix(dep: &str, p: &str) -> bool {
    dep == p
        || (p != "smol"
            && dep
                .strip_prefix(p)
                .is_some_and(|r| r.starts_with('-') || r.starts_with('_')))
}

fn forbidden_category(
    dep: &str,
    direct_ui: bool,
) -> Option<(&'static str, &'static str, &'static str)> {
    [
        (HOST_ADAPTERS, "ring0-host-adapter", "host-adapter"),
        (OLAP_LAKE, "ring0-olap-lake", "OLAP/lake"),
        (UI_FRAMEWORKS, "ring0-ui-crate", "UI/frontend"),
        (
            if direct_ui { DIRECT_UI } else { "" },
            "ring0-ui-crate",
            "UI/frontend",
        ),
    ]
    .into_iter()
    .find_map(|(list, rule, cat)| {
        list.split_whitespace()
            .find(|p| matches_prefix(dep, p))
            .map(|p| (rule, cat, p))
    })
}

fn is_ring0(name: &str) -> bool {
    crate_rule(name).is_some_and(|r| r.ring == Ring::Zero)
}

#[must_use]
pub fn check_ring0_dependencies(metadata: &Metadata) -> Vec<Violation> {
    if let Err(err) = loaded_crates() {
        return vec![violation("crate-table", err.clone())];
    }
    let (mut out, pkgs) = (Vec::new(), metadata.workspace_packages());
    let members: BTreeSet<&str> = pkgs.iter().map(|p| p.name.as_str()).collect();
    for &core in RING0_CORE_CRATES {
        if !is_ring0(core) {
            out.push(violation(
                "ring0-core-misclassified",
                format!("core crate `{core}` must be Ring::Zero"),
            ));
        }
        if !members.contains(core) {
            out.push(violation(
                "ring0-core-missing",
                format!("core Ring-0 crate `{core}` missing from workspace"),
            ));
        }
    }
    for pkg in pkgs.iter().filter(|p| is_ring0(p.name.as_str())) {
        let (pkg_name, mut aliases) = (pkg.name.as_str(), BTreeMap::new());
        for dep in &pkg.dependencies {
            if let Some((rule, cat, prefix)) = forbidden_category(&dep.name, true) {
                aliases.insert(
                    dep.rename.as_deref().unwrap_or(dep.name.as_str()),
                    (dep.name.as_str(), rule, cat, prefix),
                );
                out.push(violation(
                    rule,
                    format!(
                        "ring-0 `{pkg_name}` directly depends on forbidden {cat} `{}` (`{prefix}`)",
                        dep.name
                    ),
                ));
            }
        }
        for (feat, enables) in &pkg.features {
            for entry in enables {
                let alias = entry.split_once('/').map_or_else(
                    || entry.strip_prefix("dep:"),
                    |(t, _)| Some(t.strip_prefix("dep:").unwrap_or(t).trim_end_matches('?')),
                );
                let Some(alias) = alias else { continue };
                if let Some(&(dep, rule, cat, prefix)) = aliases.get(alias) {
                    out.push(violation(rule, format!("ring-0 `{pkg_name}` feature `{feat}` forwards `{entry}` to forbidden {cat} `{dep}` (`{prefix}`)")));
                } else if let Some((rule, cat, prefix)) = forbidden_category(alias, true) {
                    out.push(violation(rule, format!("ring-0 `{pkg_name}` feature `{feat}` forwards `{entry}` to forbidden {cat} `{alias}` (`{prefix}`)")));
                }
            }
        }
    }
    if let Some(resolve) = &metadata.resolve {
        crate::walk_transitive_deps(
            metadata,
            resolve,
            is_ring0,
            |root, dep, _, via| {
                let (base, cat, prefix) = forbidden_category(dep, false)?;
                let rule = match base {
                    "ring0-host-adapter" => "ring0-host-adapter-transitive",
                    "ring0-olap-lake" => "ring0-olap-lake-transitive",
                    _ => "ring0-ui-crate-transitive",
                };
                Some(violation(
                    rule,
                    format!(
                        "ring-0 `{root}` transitively reaches forbidden {cat} `{dep}` (`{prefix}`) via {}",
                        via.join(" -> ")
                    ),
                ))
            },
            &mut out,
        );
    }
    out.sort();
    out.dedup();
    out
}

#[must_use]
pub fn is_ui_widget_segment(segment: &str) -> bool {
    let l = segment.to_ascii_lowercase();
    l == "ui" || l.starts_with("ui_") || l.ends_with("_ui") || l.contains("widget")
}

fn path_has_ui(rel_src: &Path) -> bool {
    rel_src.components().any(|c| {
        let t = c.as_os_str().to_string_lossy();
        is_ui_widget_segment(t.strip_suffix(".rs").unwrap_or(&t))
    })
}

fn collect_inline_ui(tree: &[ModNode], out: &mut Vec<String>) {
    for node in tree {
        if let Some(children) = &node.children {
            if is_ui_widget_segment(&node.name) {
                out.push(node.name.clone());
            }
            collect_inline_ui(children, out);
        }
    }
}

pub(crate) fn cached_ui_modules(
    root: &Path,
    summaries: &Summaries,
) -> Result<BTreeSet<String>, ScanError> {
    if let Err(err) = loaded_crates() {
        return Err(crate_table_scan_error(root, err));
    }
    let mut found = BTreeSet::new();
    for (path, summary) in summaries {
        let mut parts = path.iter();
        if !(parts.next().is_some_and(|p| p == "crates")
            && parts
                .next()
                .and_then(std::ffi::OsStr::to_str)
                .is_some_and(is_ring0)
            && parts.next().is_some_and(|p| p == "src"))
        {
            continue;
        }
        let krate = path
            .iter()
            .nth(1)
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or("");
        let relative = path.to_string_lossy().replace('\\', "/");
        if NORN_IR_SCHEMA_WIDGET_MODULES.contains(&relative.as_str()) {
            continue;
        }
        let src = Path::new("crates").join(krate).join("src");
        if path.strip_prefix(&src).is_ok_and(path_has_ui) {
            found.insert(relative);
            continue;
        }
        let mut inline = Vec::new();
        collect_inline_ui(&summary.mod_tree, &mut inline);
        found.extend(inline.into_iter().map(|n| format!("{relative}::mod {n}")));
        let src_abs = root.join(src);
        for decl in resolve_module_declarations(path, &summary.mod_tree, true) {
            let Some(name) = decl.modules.first().filter(|n| is_ui_widget_segment(n)) else {
                continue;
            };
            let covered = decl.candidates.iter().any(|c| {
                let rel = normalize(c);
                let full = root.join(&rel);
                full.is_file()
                    && ((krate == "norn-ir"
                        && NORN_IR_SCHEMA_WIDGET_MODULES
                            .contains(&rel.to_string_lossy().replace('\\', "/").as_str()))
                        || full.strip_prefix(&src_abs).is_ok_and(path_has_ui))
            });
            if !covered {
                found.insert(format!("{relative}::mod {name}"));
            }
        }
    }
    Ok(found)
}

pub fn ring0_ui_modules(workspace_root: &Path) -> Result<BTreeSet<String>, ScanError> {
    let (summaries, _) = scan_summaries(workspace_root, None, None, Some(1))?;
    cached_ui_modules(workspace_root, &summaries)
}

#[must_use]
pub fn check_ring0_ui_modules(found: &BTreeSet<String>) -> Vec<Violation> {
    found
        .iter()
        .map(|i| {
            violation(
                "ring0-ui-module",
                format!(
                    "UI/widget module `{i}` in Ring-0 is forbidden ({RING0_UI_MIGRATION_ISSUE})"
                ),
            )
        })
        .collect()
}

#[must_use]
pub fn check_ring1_ui_feature_seam(metadata: &Metadata) -> Vec<Violation> {
    let mut out = Vec::new();
    for pkg in metadata.workspace_packages() {
        let (pkg_name, mut aliases) = (pkg.name.as_str(), BTreeSet::new());
        for dep in pkg.dependencies.iter().filter(|d| d.name == "norn-checker") {
            aliases.insert(dep.rename.as_deref().unwrap_or(dep.name.as_str()));
            if dep.features.iter().any(|f| f == RING1_UI_INTERNAL_FEATURE) {
                out.push(violation(
                    "ring1-ui-internal-feature-leak",
                    format!("crate `{pkg_name}` enables forbidden `{RING1_UI_INTERNAL_FEATURE}`"),
                ));
            }
        }
        for (feat, enables) in &pkg.features {
            if feat == RING1_UI_INTERNAL_FEATURE {
                out.push(violation("ring1-ui-internal-feature-leak", format!("crate `{pkg_name}` declares forbidden feature `{RING1_UI_INTERNAL_FEATURE}`")));
            }
            for entry in enables {
                let fwd = entry.split_once('/').is_some_and(|(t, f)| {
                    f == RING1_UI_INTERNAL_FEATURE && {
                        let a = t.strip_prefix("dep:").unwrap_or(t).trim_end_matches('?');
                        a == "norn-checker" || aliases.contains(a)
                    }
                });
                if entry == RING1_UI_INTERNAL_FEATURE || fwd {
                    out.push(violation(
                        "ring1-ui-internal-feature-leak",
                        format!("crate `{pkg_name}` feature `{feat}` enables/forwards `{entry}`"),
                    ));
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn scan_sealed_tokens(stream: proc_macro2::TokenStream, found: &mut BTreeSet<&'static str>) {
    for tree in stream {
        match tree {
            proc_macro2::TokenTree::Ident(id) => {
                let text = id.to_string();
                let norm = text.strip_prefix("r#").unwrap_or(&text);
                found.extend(
                    RING1_UI_SEALED_IDENTS
                        .iter()
                        .copied()
                        .filter(|&s| s == norm),
                );
            }
            proc_macro2::TokenTree::Literal(l)
                if l.to_string().contains(RING1_UI_INTERNAL_FEATURE) =>
            {
                found.insert(RING1_UI_INTERNAL_FEATURE);
            }
            proc_macro2::TokenTree::Group(g) => scan_sealed_tokens(g.stream(), found),
            proc_macro2::TokenTree::Literal(_) | proc_macro2::TokenTree::Punct(_) => {}
        }
    }
}

pub fn check_ring1_ui_source_seam(metadata: &Metadata) -> Result<Vec<Violation>, ScanError> {
    let root = metadata.workspace_root.as_std_path();
    let (summaries, _) = scan_summaries(root, None, None, None)?;
    check_member_source_seam(
        root,
        &crate::workspace_policy::members(metadata),
        |_| true,
        Some(&summaries),
    )
}

pub(crate) fn check_member_source_seam(
    root: &Path,
    members: &crate::workspace_policy::Members,
    selected: impl Fn(&Path) -> bool,
    summaries: Option<&Summaries>,
) -> Result<Vec<Violation>, ScanError> {
    let mut files = BTreeSet::new();
    let crates = root.join("crates");
    let mut cached = BTreeSet::new();
    for (_, dir) in members
        .iter()
        .filter(|(n, _)| n.as_str() != crate::GUARD_CRATE)
    {
        if summaries.is_some()
            && dir.parent() == Some(&crates)
            && dir.symlink_metadata().is_ok_and(|m| m.is_dir())
        {
            cached.insert(dir.file_name());
        } else if dir.is_dir() {
            for entry in walkdir::WalkDir::new(dir)
                .sort_by_file_name()
                .into_iter()
                .filter_entry(|e| {
                    !matches!(
                        e.file_name().to_str(),
                        Some("target" | ".git" | "node_modules")
                    )
                })
            {
                let e = entry.map_err(ScanError::Walk)?;
                if e.file_type().is_file() && e.path().extension().is_some_and(|x| x == "rs") {
                    files.insert(e.into_path());
                }
            }
        }
    }
    if let Some(summaries) = summaries {
        for (rel, sum) in summaries {
            if !sum.facts.sealed_idents.is_empty()
                && let Ok(p) = rel.strip_prefix("crates")
                && cached.contains(&p.iter().next())
            {
                files.insert(root.join(rel));
            }
        }
    }
    let mut out = Vec::new();
    for path in files.into_iter().filter(|p| selected(p)) {
        let rel = path.strip_prefix(root).unwrap_or(&path);
        let fresh;
        let matched = if let Some(s) = summaries.and_then(|m| m.get(rel)) {
            &s.facts.sealed_idents
        } else {
            fresh = sealed_idents(
                &std::fs::read_to_string(&path).map_err(|e| ScanError::Io(path.clone(), e))?,
            );
            &fresh
        };
        if !matched.is_empty() {
            out.push(violation(
                "ring1-ui-internal-source-leak",
                format!(
                    "`{}` references forbidden Ring-1 UI seam token(s) `{}`",
                    rel.to_string_lossy().replace('\\', "/"),
                    matched.join(", ")
                ),
            ));
        }
    }
    out.sort();
    Ok(out)
}

pub(crate) fn sealed_idents(source: &str) -> Vec<String> {
    if !source.contains(RING1_UI_INTERNAL_FEATURE)
        && !RING1_UI_SEALED_IDENTS.iter().any(|n| source.contains(n))
    {
        return Vec::new();
    }
    let mut found = BTreeSet::new();
    if let Ok(stream) = source.parse::<proc_macro2::TokenStream>() {
        scan_sealed_tokens(stream, &mut found);
    } else {
        found.extend(
            RING1_UI_SEALED_IDENTS
                .iter()
                .copied()
                .filter(|n| source.contains(n)),
        );
        if source.contains(RING1_UI_INTERNAL_FEATURE) {
            found.insert(RING1_UI_INTERNAL_FEATURE);
        }
    }
    found.into_iter().map(str::to_owned).collect()
}
