//! Checks that public feature modules have a source-level path from runtime crates.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use syn::visit::{self, Visit};
use syn::{Item, Visibility};
use walkdir::WalkDir;

use crate::loc_cap::{is_crate_root, normalize};
use crate::production_ast::{
    imports, item_attrs, module_decls, name, production, production_members, production_node,
    source_entry,
};
use crate::violation;
use crate::workspace_policy::{Findings, read};

pub(crate) const BASELINE: &str = "crates/norn-skeleton-guard/shelfware-baseline.json";
const FEATURES: [(&str, &str); 4] = [
    ("norn-projections", "norn_projections"),
    ("norn-cell", "norn_cell"),
    ("norn-workers", "norn_workers"),
    ("norn-intake-gateway", "norn_intake_gateway"),
];

fn is_feature(ident: &str) -> bool {
    FEATURES.iter().any(|(_, feature)| *feature == ident)
}
const RUNTIMES: [&str; 5] = [
    "norn-api",
    "norn-cell-do",
    "norn-cell-rivet",
    "norn-cli",
    "norn-checker-wasm",
];

type Reference = (String, String);

#[derive(Default)]
struct References(BTreeSet<Reference>);

impl References {
    fn record(&mut self, crate_name: &str, member: &str) {
        if is_feature(crate_name) {
            self.0.insert((crate_name.to_owned(), member.to_owned()));
        }
    }
}

impl<'ast> Visit<'ast> for References {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        imports(&item.tree, &mut Vec::new(), &mut |path, _| {
            if let [krate, member, ..] = path {
                self.record(krate, member);
            }
        });
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        let mut segments = path.segments.iter();
        if let (Some(krate), Some(member)) = (segments.next(), segments.next()) {
            self.record(&name(&krate.ident), &name(&member.ident));
        }
        visit::visit_path(self, path);
    }
}

struct Source {
    syntax: syn::File,
    children: Vec<PathBuf>,
}

type Sources = BTreeMap<PathBuf, Source>;

fn load_sources(root: &Path, krate: &str) -> Result<Sources, String> {
    let src = root.join("crates").join(krate).join("src");
    if !src.exists() {
        return Ok(Sources::new());
    }
    let mut files = Sources::new();
    for entry in WalkDir::new(&src).into_iter().filter_entry(source_entry) {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "rs") || !entry.file_type().is_file() {
            continue;
        }
        let syntax =
            syn::parse_file(&read(path)?).map_err(|err| format!("{}: {err}", path.display()))?;
        let children = module_decls(path, &syntax.items)
            .map_err(|err| format!("{}: {err}", path.display()))?
            .into_iter()
            .flat_map(|decl| decl.candidates)
            .map(|path| normalize(&path))
            .collect();
        files.insert(path.to_path_buf(), Source { syntax, children });
    }
    Ok(files)
}

fn references(
    sources: &Sources,
    mut pending: Vec<PathBuf>,
    output: &mut References,
) -> Result<(), String> {
    let mut visited = BTreeSet::new();
    while let Some(path) = pending.pop() {
        let Some(source) = sources.get(&path) else {
            continue;
        };
        if visited.insert(path.clone()) && production(&source.syntax.attrs) {
            output.visit_file(&source.syntax);
            pending.extend(production_children(&path, &source.syntax.items)?);
        }
    }
    Ok(())
}

fn production_children(path: &Path, items: &[Item]) -> Result<Vec<PathBuf>, String> {
    Ok(module_decls(path, items)
        .map_err(|err| format!("{}: {err}", path.display()))?
        .into_iter()
        .filter(|decl| !decl.test_only)
        .flat_map(|decl| decl.candidates)
        .map(|path| normalize(&path))
        .collect())
}

fn runtime_references(root: &Path) -> Result<BTreeSet<Reference>, String> {
    let mut output = References::default();
    for krate in RUNTIMES {
        let sources = load_sources(root, krate)?;
        let children: BTreeSet<_> = sources.values().flat_map(|src| &src.children).collect();
        let roots = sources.keys().filter(|path| {
            !children.contains(path) || path.strip_prefix(root).is_ok_and(is_crate_root)
        });
        references(&sources, roots.cloned().collect(), &mut output)?;
    }
    Ok(output.0)
}

#[derive(Default)]
struct Library {
    modules: BTreeMap<String, BTreeSet<Reference>>,
    exports: BTreeMap<String, BTreeSet<Reference>>,
    module_exports: BTreeMap<String, BTreeSet<String>>,
}

fn exported_names(items: &[Item], names: &mut BTreeSet<String>) {
    macro_rules! add {
        ($item:ident) => {
            if matches!($item.vis, Visibility::Public(_)) {
                names.insert(name(&$item.ident));
            }
        };
    }
    for item in items.iter().filter(|item| production(item_attrs(item))) {
        match item {
            Item::Const(item) => add!(item),
            Item::Enum(item) => add!(item),
            Item::Fn(item) if matches!(item.vis, Visibility::Public(_)) => {
                names.insert(name(&item.sig.ident));
            }
            Item::Mod(item) => add!(item),
            Item::Static(item) => add!(item),
            Item::Struct(item) => add!(item),
            Item::Trait(item) => add!(item),
            Item::TraitAlias(item) => add!(item),
            Item::Type(item) => add!(item),
            Item::Union(item) => add!(item),
            Item::Use(item) if matches!(item.vis, Visibility::Public(_)) => {
                imports(&item.tree, &mut Vec::new(), &mut |_, alias| {
                    if alias != "*" && alias != "_" {
                        names.insert(alias.to_owned());
                    }
                });
            }
            Item::ExternCrate(_)
            | Item::Fn(_)
            | Item::ForeignMod(_)
            | Item::Impl(_)
            | Item::Macro(_)
            | Item::Use(_)
            | Item::Verbatim(_)
            | _ => {}
        }
    }
}

fn library(root: &Path, krate: &str, ident: &str) -> Result<Library, String> {
    let mut library = Library::default();
    let dir = root.join("crates").join(krate);
    if !dir.exists() {
        return Ok(library);
    }
    let path = dir.join("src/lib.rs");
    let sources = load_sources(root, krate)?;
    let source = sources
        .get(&path)
        .ok_or_else(|| format!("missing {}", path.display()))?;
    if !production(&source.syntax.attrs) {
        return Ok(library);
    }
    for item in source
        .syntax
        .items
        .iter()
        .filter(|item| production(item_attrs(item)))
    {
        match item {
            Item::Mod(module) if matches!(module.vis, Visibility::Public(_)) => {
                let children = production_children(&path, std::slice::from_ref(item))?;
                let mut refs = References::default();
                let mut names = BTreeSet::new();
                if let Some((_, items)) = &module.content {
                    refs.visit_item(item);
                    exported_names(items, &mut names);
                } else {
                    for source in children.iter().filter_map(|path| sources.get(path)) {
                        if production(&source.syntax.attrs) {
                            exported_names(&source.syntax.items, &mut names);
                        }
                    }
                }
                references(&sources, children, &mut refs)?;
                let module = name(&module.ident);
                library.module_exports.insert(module.clone(), names);
                library.modules.insert(module, refs.0);
            }
            Item::Use(item) if matches!(item.vis, Visibility::Public(_)) => {
                imports(&item.tree, &mut Vec::new(), &mut |path, alias| {
                    let target = match path {
                        [scope, module, ..] if scope == "self" || scope == "crate" => {
                            (ident.to_owned(), module.clone())
                        }
                        [scope, module, ..] if is_feature(scope) => (scope.clone(), module.clone()),
                        [module, ..] => (ident.to_owned(), module.clone()),
                        [] => return,
                    };
                    library
                        .exports
                        .entry(alias.to_owned())
                        .or_default()
                        .insert(target);
                });
            }
            Item::Const(_)
            | Item::Enum(_)
            | Item::ExternCrate(_)
            | Item::Fn(_)
            | Item::ForeignMod(_)
            | Item::Impl(_)
            | Item::Macro(_)
            | Item::Mod(_)
            | Item::Static(_)
            | Item::Struct(_)
            | Item::Trait(_)
            | Item::TraitAlias(_)
            | Item::Type(_)
            | Item::Union(_)
            | Item::Use(_)
            | Item::Verbatim(_)
            | _ => {}
        }
    }
    Ok(library)
}

fn unwired(root: &Path) -> Result<BTreeSet<String>, String> {
    let mut libraries = BTreeMap::new();
    let mut unwired = BTreeSet::new();
    for (krate, ident) in FEATURES {
        let library = library(root, krate, ident)?;
        unwired.extend(
            library
                .modules
                .keys()
                .map(|name| format!("{krate}::{name}")),
        );
        libraries.insert(ident, (krate, library));
    }
    let mut pending = runtime_references(root)?;
    let mut visited = BTreeSet::new();
    while let Some((ident, symbol)) = pending.pop_first() {
        if !visited.insert((ident.clone(), symbol.clone())) {
            continue;
        }
        let Some((krate, library)) = libraries.get(ident.as_str()) else {
            continue;
        };
        if symbol == "*" {
            pending.extend(
                library
                    .modules
                    .keys()
                    .map(|name| (ident.clone(), name.clone())),
            );
            pending.extend(
                library
                    .exports
                    .keys()
                    .filter(|name| *name != "*")
                    .map(|name| (ident.clone(), name.clone())),
            );
        }
        if let Some(references) = library.modules.get(&symbol) {
            unwired.remove(&format!("{krate}::{symbol}"));
            pending.extend(references.iter().cloned());
        }
        if let Some(targets) = library.exports.get(&symbol) {
            pending.extend(targets.iter().cloned());
        }
        for (target_crate, target_module) in library.exports.get("*").into_iter().flatten() {
            if target_module == "*" {
                pending.insert((target_crate.clone(), symbol.clone()));
            } else if symbol == "*"
                || libraries
                    .get(target_crate.as_str())
                    .and_then(|(_, target)| target.module_exports.get(target_module))
                    .is_some_and(|names| names.contains(&symbol))
            {
                pending.insert((target_crate.clone(), target_module.clone()));
            }
        }
    }
    Ok(unwired)
}

pub(crate) fn read_baseline(root: &Path, path: &Path) -> Result<BTreeSet<String>, String> {
    let entries: Vec<String> = serde_json::from_str(&read(&root.join(path))?)
        .map_err(|err| format!("{}: {err}", path.display()))?;
    if entries
        .windows(2)
        .any(|pair| matches!(pair, [left, right] if left >= right))
    {
        return Err(format!(
            "{} must be sorted with unique entries",
            path.display()
        ));
    }
    Ok(entries.into_iter().collect())
}

pub(crate) fn check(root: &Path, path: &Path) -> Findings {
    let baseline = read_baseline(root, path)?;
    let unwired = unwired(root)?;
    Ok(unwired
        .difference(&baseline)
        .map(|name| violation("shelfware-unwired", format!("{name} has no runtime caller")))
        .chain(baseline.difference(&unwired).map(|name| {
            violation(
                "shelfware-stale",
                format!(
                    "{name} is reachable or absent; delete it from {}",
                    path.display()
                ),
            )
        }))
        .collect())
}
