//! The v2 commit and authoring pipelines stay on the live path:
//! `check_v2_commit` and `commit_v2` each need a production caller outside
//! `#[cfg(test)]` in a runtime commit crate, and `norn-cli` must reference
//! the v2 authoring compiler, so none can regress to test-only shelfware.

use std::collections::BTreeSet;

use syn::visit::{self, Visit};

use crate::production_ast::{
    ModuleGraph, imports, production_members, production_node, source_crate,
};
use crate::{Violation, violation};

pub(crate) const GUARD: &str = "v2-runtime-reachability";
const CALLERS: [&str; 3] = ["norn-api", "norn-kernel", "norn-cell"];
const ENTRY_POINTS: [&str; 2] = ["check_v2_commit", "commit_v2"];
const CLI: &str = "norn-cli";
const CLI_COMPILER: &str = "compiler::v2";
/// Require a production v2 compiler reference in `norn-cli`.
const CLI_COMPILER_V2: bool = true;

fn is_v2_compiler_path(segments: &[String]) -> bool {
    segments.windows(2).any(|pair| {
        matches!(
            pair,
            [module, child] if (module == "compiler" || module == "norn_authoring") && child == "v2"
        )
    })
}

pub(crate) fn scans(krate: &str) -> bool {
    CALLERS.contains(&krate) || krate == CLI
}

#[derive(Default)]
struct Calls {
    found: BTreeSet<String>,
}

impl Calls {
    fn entry_point(&mut self, name: &str) {
        if ENTRY_POINTS.contains(&name) {
            self.found.insert(name.to_owned());
        }
    }

    fn compiler_path(&mut self, segments: &[String]) {
        if is_v2_compiler_path(segments) {
            self.found.insert(CLI_COMPILER.to_owned());
        }
    }
}

impl<'ast> Visit<'ast> for Calls {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        imports(&item.tree, &mut Vec::new(), &mut |path, _| {
            self.compiler_path(path);
        });
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(path) = call.func.as_ref()
            && let Some(last) = path.path.segments.last()
        {
            self.entry_point(&last.ident.to_string());
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        self.entry_point(&call.method.to_string());
        visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
        let segments: Vec<String> = path
            .path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();
        self.compiler_path(&segments);
        visit::visit_expr_path(self, path);
    }
}

/// The v2 entry points and `compiler::v2` paths `syntax` reaches outside
/// test code.
pub(crate) fn summarize(syntax: &syn::File) -> Vec<String> {
    let mut calls = Calls::default();
    calls.visit_file(syntax);
    calls.found.into_iter().collect()
}

/// Every requirement `seen` (crate, reference) pairs leave unmet.
fn missing(seen: &BTreeSet<(String, String)>, cli_compiler_v2: bool) -> Vec<String> {
    let reached = |crates: &[&str], name: &str| {
        seen.iter()
            .any(|(krate, found)| found == name && crates.contains(&krate.as_str()))
    };
    let mut missing: Vec<String> = ENTRY_POINTS
        .iter()
        .filter(|name| !reached(&CALLERS, name))
        .map(|name| {
            format!(
                "`{name}` has no production caller in {}",
                CALLERS.join(", ")
            )
        })
        .collect();
    if cli_compiler_v2 && !reached(&[CLI], CLI_COMPILER) {
        missing.push(format!(
            "`{CLI}` has no production `{CLI_COMPILER}` reference"
        ));
    }
    missing
}

pub(crate) fn check(graph: &ModuleGraph<'_>) -> Vec<Violation> {
    let mut seen = BTreeSet::new();
    for path in graph.production_files().keys().copied() {
        let (Some(krate), Some(file)) = (source_crate(path), graph.file(path)) else {
            continue;
        };
        for found in &file.facts.v2_calls {
            seen.insert((krate.to_owned(), found.clone()));
        }
    }
    missing(&seen, CLI_COMPILER_V2)
        .into_iter()
        .map(|message| violation(GUARD, message))
        .collect()
}
