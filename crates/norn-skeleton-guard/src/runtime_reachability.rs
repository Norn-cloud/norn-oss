//! Checks that public feature modules have a source-level path from runtime crates.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use syn::visit::{self, Visit};
use syn::{Item, Visibility};

use crate::ci::cache::{ModNode, extract_mod_tree_items, resolve_module_declarations};
use crate::loc_cap::normalize;
use crate::production_ast::{
    ModuleGraph, imports, item_attrs, name, production, production_members, production_node,
    source_crate,
};
use crate::violation;
use crate::workspace_policy::{Findings, read};

pub(crate) const BASELINE: &str = "crates/norn-skeleton-guard/shelfware-baseline.json";
const FEATURES: [(&str, &str); 6] = [
    ("norn-projections", "norn_projections"),
    ("norn-cell", "norn_cell"),
    ("norn-workers", "norn_workers"),
    ("norn-intake-gateway", "norn_intake_gateway"),
    ("norn-checker", "norn_checker"),
    ("norn-authoring", "norn_authoring"),
];
const TRANSIT: [(&str, &str); 2] = [
    ("norn-kernel", "norn_kernel"),
    ("norn-ui-checker", "norn_ui_checker"),
];

fn is_tracked_ident(ident: &str) -> bool {
    FEATURES.iter().any(|(_, feature)| *feature == ident)
        || TRANSIT.iter().any(|(_, transit)| *transit == ident)
}

fn tracked_ident_for_crate(krate: &str) -> Option<&'static str> {
    FEATURES
        .iter()
        .chain(TRANSIT.iter())
        .find_map(|(name, ident)| (*name == krate).then_some(*ident))
}

pub(crate) const RUNTIMES: [&str; 5] = [
    "norn-api",
    "norn-cell-do",
    "norn-cell-rivet",
    "norn-cli",
    "norn-checker-wasm",
];

type Reference = (String, String);

struct References<'a> {
    current_ident: Option<&'a str>,
    found: BTreeSet<Reference>,
}

impl<'a> References<'a> {
    fn new(current_ident: Option<&'a str>) -> Self {
        Self {
            current_ident,
            found: BTreeSet::new(),
        }
    }

    fn record(&mut self, crate_name: &str, member: &str) {
        if crate_name == "crate" {
            if let Some(current) = self.current_ident {
                self.found.insert((current.to_owned(), member.to_owned()));
            }
            return;
        }
        if is_tracked_ident(crate_name) {
            self.found
                .insert((crate_name.to_owned(), member.to_owned()));
        }
    }
}

impl<'ast> Visit<'ast> for References<'_> {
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

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(crate) struct Reachability {
    references: BTreeSet<Reference>,
    names: BTreeSet<String>,
    modules: Vec<LibraryModule>,
    exports: Vec<(Vec<String>, String)>,
    root_items: BTreeMap<String, BTreeSet<Reference>>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
struct LibraryModule {
    node: ModNode,
    public: bool,
    references: BTreeSet<Reference>,
    names: BTreeSet<String>,
}

pub(crate) fn feature_root(path: &Path) -> bool {
    source_crate(path).is_some_and(|krate| tracked_ident_for_crate(krate).is_some())
        && path.ends_with("src/lib.rs")
}

pub(crate) fn summarize(
    krate: &str,
    library: bool,
    syntax: &syn::File,
) -> Result<Reachability, syn::Error> {
    let tracked = tracked_ident_for_crate(krate);
    let mut facts = Reachability::default();
    if tracked.is_none() && !RUNTIMES.contains(&krate) {
        return Ok(facts);
    }
    let mut references = References::new(tracked);
    references.visit_file(syntax);
    facts.references = references.found;
    if tracked.is_some() {
        exported_names(&syntax.items, &mut facts.names);
    }
    if library {
        for item in syntax
            .items
            .iter()
            .filter(|item| production(item_attrs(item)))
        {
            if let Item::Mod(module) = item {
                let public = matches!(module.vis, Visibility::Public(_));
                let mut references = References::new(tracked);
                let mut names = BTreeSet::new();
                if let Some((_, items)) = &module.content {
                    references.visit_item(item);
                    exported_names(items, &mut names);
                }
                for node in extract_mod_tree_items(std::slice::from_ref(item))? {
                    facts.modules.push(LibraryModule {
                        node,
                        public,
                        references: std::mem::take(&mut references.found),
                        names: std::mem::take(&mut names),
                    });
                }
            }
            if let Item::Fn(function) = item
                && matches!(function.vis, Visibility::Public(_))
            {
                let mut references = References::new(tracked);
                references.visit_item(item);
                facts
                    .root_items
                    .entry(name(&function.sig.ident))
                    .or_default()
                    .extend(references.found);
            }
            if let Item::Use(item) = item
                && matches!(item.vis, Visibility::Public(_))
            {
                imports(&item.tree, &mut Vec::new(), &mut |path, alias| {
                    facts.exports.push((path.to_vec(), alias.to_owned()));
                });
            }
        }
    }
    Ok(facts)
}

fn runtime_references(graph: &ModuleGraph<'_>) -> BTreeSet<Reference> {
    let roots = graph
        .roots()
        .filter(|path| source_crate(path).is_some_and(|krate| RUNTIMES.contains(&krate)));
    graph
        .reachable(roots, |_| false)
        .into_keys()
        .filter_map(|path| graph.file(path))
        .flat_map(|file| file.facts.reachability.references.iter().cloned())
        .collect()
}

#[derive(Default)]
struct Library {
    modules: BTreeMap<String, BTreeSet<Reference>>,
    public_modules: BTreeSet<String>,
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

fn library(
    root: &Path,
    graph: &ModuleGraph<'_>,
    krate: &str,
    ident: &str,
) -> Result<Library, String> {
    let mut library = Library::default();
    let dir = Path::new("crates").join(krate);
    if !root.join(&dir).exists() {
        return Ok(library);
    }
    let path = dir.join("src/lib.rs");
    let Some(source) = graph.file(&path) else {
        return if root.join(&path).is_file() {
            Ok(library)
        } else {
            Err(format!("missing {}", path.display()))
        };
    };
    let facts = &source.facts.reachability;
    for module in &facts.modules {
        let children = resolve_module_declarations(&path, std::slice::from_ref(&module.node), true)
            .into_iter()
            .filter(|decl| !decl.test_only)
            .flat_map(|decl| decl.candidates)
            .map(|child| normalize(&child))
            .filter(|child| source_crate(child) == Some(krate))
            .collect::<Vec<_>>();
        let mut refs = module.references.clone();
        let mut names = module.names.clone();
        if module.node.children.is_none() {
            names.extend(
                children
                    .iter()
                    .filter_map(|path| graph.file(path))
                    .flat_map(|source| source.facts.reachability.names.iter().cloned()),
            );
        }
        refs.extend(
            graph
                .reachable(children, |_| false)
                .into_keys()
                .filter_map(|path| graph.file(path))
                .flat_map(|source| source.facts.reachability.references.iter().cloned()),
        );
        library
            .module_exports
            .insert(module.node.name.clone(), names);
        if module.public {
            library.public_modules.insert(module.node.name.clone());
        }
        library.modules.insert(module.node.name.clone(), refs);
    }
    for (item, refs) in &facts.root_items {
        library
            .exports
            .entry(item.clone())
            .or_default()
            .extend(refs.iter().cloned());
    }
    for (path, alias) in &facts.exports {
        let target = match path.as_slice() {
            [scope, module, ..] if scope == "self" || scope == "crate" => {
                (ident.to_owned(), module.clone())
            }
            [scope, module, ..] if is_tracked_ident(scope) => (scope.clone(), module.clone()),
            [module, ..] => (ident.to_owned(), module.clone()),
            [] => continue,
        };
        library
            .exports
            .entry(alias.clone())
            .or_default()
            .insert(target);
    }
    Ok(library)
}

fn unwired(root: &Path, graph: &ModuleGraph<'_>) -> Result<BTreeSet<String>, String> {
    let mut libraries = BTreeMap::new();
    let mut unwired = BTreeSet::new();
    for (krate, ident) in FEATURES {
        let library = library(root, graph, krate, ident)?;
        unwired.extend(
            library
                .public_modules
                .iter()
                .map(|name| format!("{krate}::{name}")),
        );
        libraries.insert(ident, (krate, library));
    }
    for (krate, ident) in TRANSIT {
        let library = library(root, graph, krate, ident)?;
        libraries.insert(ident, (krate, library));
    }
    let mut pending = runtime_references(graph);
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

pub(crate) fn check(root: &Path, path: &Path, graph: &ModuleGraph<'_>) -> Findings {
    let baseline = read_baseline(root, path)?;
    let unwired = unwired(root, graph)?;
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
