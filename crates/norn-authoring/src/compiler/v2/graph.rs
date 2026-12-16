#![doc = " Multi-file v2 modules. A module graph is a set of v2 files that import"]
#![doc = " each other's `const` bindings by relative specifier"]
#![doc = " (`import { treasury, CashDrawer } from \"./drawer\"`). Files compile in"]
#![doc = " dependency order against one shared symbol registry, so a binding declared"]
#![doc = " in one file is the same declaration in every file that imports it. Every"]
#![doc = " top-level binding name is unique across the graph, every relative import"]
#![doc = " names a file of the graph, and an import cycle is refused with the cycle"]
#![doc = " spelled out."]

use std::collections::{BTreeMap, BTreeSet};

use tsrs_ast::{Kind, Node, SourceFile};
use tsrs_core::P;

use super::syntax::{Exports, is_relative, resolve};
use crate::ProfileDiagnostic;
use crate::compiler::types::CompileError;

#[doc = " The top-level `const` bindings of `source`, by name."]
pub(super) fn top_consts(source: P<SourceFile>) -> BTreeMap<&'static str, P<Node>> {
    let mut out = BTreeMap::new();
    for &stmt in source.as_node().statements() {
        if stmt.kind() != Kind::VariableStatement {
            continue;
        }
        let list = stmt.as_variable_statement().declaration_list;
        for &decl in list.as_variable_declaration_list().declarations.nodes() {
            let declaration = decl.as_variable_declaration();
            if let Some(init) = declaration.initializer()
                && declaration.name().kind() == Kind::Identifier
            {
                out.entry(declaration.name().text()).or_insert(init);
            }
        }
    }
    out
}

#[doc = " A binding name declared by more than one file of the graph."]
pub(super) fn duplicates(exports: &Exports) -> Vec<ProfileDiagnostic> {
    let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
    let mut out = Vec::new();
    for (file, consts) in exports {
        for (&name, &init) in consts {
            if let Some(first) = seen.insert(name, file) {
                out.push(error(
                    "NORN-V2-NAME",
                    format!("{name:?} is declared in {first} and {file}; a binding name is unique across the module graph"),
                    init,
                ));
            }
        }
    }
    out
}

#[doc = " The files of the graph, every import before its importer."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns a diagnostic for a relative import outside the graph and for every"]
#[doc = " import cycle."]
pub(super) fn order(
    sources: &BTreeMap<String, P<SourceFile>>,
    tool_root: &str,
) -> Result<Vec<String>, Vec<ProfileDiagnostic>> {
    let mut edges: BTreeMap<&str, Vec<(String, P<Node>)>> = BTreeMap::new();
    let mut diagnostics = Vec::new();
    for (file, source) in sources {
        let targets = edges.entry(file.as_str()).or_default();
        for &stmt in source.as_node().statements() {
            if stmt.kind() != Kind::ImportDeclaration {
                continue;
            }
            let specifier = stmt.as_import_declaration().module_specifier;
            if !is_relative(specifier.text()) {
                continue;
            }
            match resolve(file, specifier.text()).filter(|path| sources.contains_key(path)) {
                Some(path) => targets.push((path, stmt)),
                None => diagnostics.push(error(
                    "NORN-V2-IMPORT",
                    format!("{:?} is not a file of this module graph", specifier.text()),
                    specifier,
                )),
            }
        }
    }
    let mut walk = Walk {
        tool_root: tool_root.trim_end_matches('/'),
        edges: &edges,
        done: BTreeSet::new(),
        path: Vec::new(),
        open: BTreeMap::new(),
        order: Vec::new(),
        diagnostics,
    };
    for file in sources.keys() {
        walk.visit(file);
    }
    if walk.diagnostics.is_empty() {
        Ok(walk.order)
    } else {
        Err(walk.diagnostics)
    }
}

struct Walk<'e> {
    tool_root: &'e str,
    edges: &'e BTreeMap<&'e str, Vec<(String, P<Node>)>>,
    done: BTreeSet<String>,
    path: Vec<String>,
    open: BTreeMap<String, usize>,
    order: Vec<String>,
    diagnostics: Vec<ProfileDiagnostic>,
}

impl Walk<'_> {
    fn visit(&mut self, file: &str) {
        if self.done.contains(file) {
            return;
        }
        self.open.insert(file.to_owned(), self.path.len());
        self.path.push(file.to_owned());
        for (target, stmt) in self.edges.get(file).into_iter().flatten() {
            if let Some(&start) = self.open.get(target) {
                let mut cycle: Vec<&str> =
                    self.path.iter().skip(start).map(String::as_str).collect();
                cycle.push(target);
                for name in &mut cycle {
                    if let Some(relative) = name.strip_prefix(self.tool_root)
                        && relative.starts_with('/')
                    {
                        *name = relative;
                    }
                }
                self.diagnostics.push(error(
                    "NORN-V2-IMPORT",
                    format!("circular import: {}", cycle.join(" -> ")),
                    *stmt,
                ));
                continue;
            }
            self.visit(target);
        }
        self.path.pop();
        self.open.remove(file);
        self.done.insert(file.to_owned());
        self.order.push(file.to_owned());
    }
}

#[doc = " `sources` partitioned into the connected components of their relative"]
#[doc = " imports: each in `sources` order, components ordered by their first file."]
pub(super) fn groups(sources: &[(String, P<SourceFile>)]) -> Vec<Vec<String>> {
    let order: BTreeMap<&str, usize> = sources
        .iter()
        .enumerate()
        .map(|(at, (file, _))| (file.as_str(), at))
        .collect();
    let mut links: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (file, source) in sources {
        links.entry(file.as_str()).or_default();
        for &stmt in source.as_node().statements() {
            if stmt.kind() != Kind::ImportDeclaration {
                continue;
            }
            let specifier = stmt.as_import_declaration().module_specifier.text();
            let target = Some(specifier)
                .filter(|specifier| is_relative(specifier))
                .and_then(|specifier| resolve(file, specifier))
                .and_then(|path| order.get_key_value(path.as_str()).map(|(key, _)| *key));
            if let Some(target) = target {
                links.entry(file.as_str()).or_default().insert(target);
                links.entry(target).or_default().insert(file.as_str());
            }
        }
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut out = Vec::new();
    for (file, _) in sources {
        if !seen.insert(file.as_str()) {
            continue;
        }
        let mut members: BTreeMap<usize, &str> = BTreeMap::new();
        let mut stack = vec![file.as_str()];
        while let Some(at) = stack.pop() {
            if let Some(&index) = order.get(at) {
                members.insert(index, at);
            }
            for &linked in links.get(at).into_iter().flatten() {
                if seen.insert(linked) {
                    stack.push(linked);
                }
            }
        }
        out.push(members.into_values().map(str::to_owned).collect());
    }
    out
}

fn error(code: &str, message: String, node: P<Node>) -> ProfileDiagnostic {
    CompileError::new(code, message, node).into_diagnostic()
}
