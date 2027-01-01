use std::path::Path;

use crate::assurance::production::production_source;
use syn::visit::{self, Visit};

use crate::{Violation, violation};

mod actor;
mod canonical_key;
mod capacity;
mod catalog;
mod disclosure;
mod flow;
mod frontier;
mod projection;
mod quantity;
mod ranks;
mod read;
mod replay;
mod search;
mod storage;
mod versions;

const CHECK: &str = "assurance-production-wiring";

fn parse(root: &Path, path: &str) -> Result<syn::File, String> {
    let source =
        std::fs::read_to_string(root.join(path)).map_err(|error| format!("{path}: {error}"))?;
    production_source(&source).map_err(|error| format!("{path}: {error}"))
}

struct Function<'ast> {
    name: &'static str,
    found: Vec<&'ast syn::Block>,
}

impl<'ast> Visit<'ast> for Function<'ast> {
    crate::production_ast::production_node!(visit_item, Item);
    crate::production_ast::production_members!();
    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        if node.sig.ident == self.name {
            self.found.push(&node.block);
        }
        visit::visit_item_fn(self, node);
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        if node.sig.ident == self.name {
            self.found.push(&node.block);
        }
        visit::visit_impl_item_fn(self, node);
    }
}

fn body<'ast>(file: &'ast syn::File, name: &'static str) -> Option<&'ast syn::Block> {
    let mut visitor = Function {
        name,
        found: Vec::new(),
    };
    visitor.visit_file(file);
    if visitor.found.len() == 1 {
        visitor.found.first().copied()
    } else {
        None
    }
}

fn same_body(file: &syn::File, name: &'static str, expected: &str) -> bool {
    let Some(actual) = body(file, name) else {
        return false;
    };
    syn::parse_str::<syn::Block>(expected).is_ok_and(|wanted| wanted == *actual)
}

fn owned_body<'ast>(file: &'ast syn::File, template: &str) -> Option<&'ast syn::Block> {
    let wanted = syn::parse_str::<syn::ItemImpl>(template).ok()?;
    let [syn::ImplItem::Fn(method)] = wanted.items.as_slice() else {
        return None;
    };
    let mut named = NamedFunctions {
        name: method.sig.ident.to_string(),
        found: 0,
    };
    named.visit_file(file);
    if named.found != 1 {
        return None;
    }
    file.items.iter().find_map(|item| {
        let syn::Item::Impl(owner) = item else {
            return None;
        };
        if owner.generics != wanted.generics
            || owner.trait_ != wanted.trait_
            || owner.self_ty != wanted.self_ty
        {
            return None;
        }
        owner.items.iter().find_map(|item| match item {
            syn::ImplItem::Fn(found) if found.vis == method.vis && found.sig == method.sig => {
                Some(&found.block)
            }
            _ => None,
        })
    })
}

fn same_method(file: &syn::File, template: &str) -> bool {
    let Ok(wanted) = syn::parse_str::<syn::ItemImpl>(template) else {
        return false;
    };
    let [syn::ImplItem::Fn(method)] = wanted.items.as_slice() else {
        return false;
    };
    owned_body(file, template) == Some(&method.block)
}

struct NamedFunctions {
    name: String,
    found: usize,
}

impl<'ast> Visit<'ast> for NamedFunctions {
    fn visit_signature(&mut self, node: &'ast syn::Signature) {
        if node.ident == self.name {
            self.found = self.found.saturating_add(1);
        }
        visit::visit_signature(self, node);
    }
}

fn call_name(expr: &syn::ExprCall) -> Option<String> {
    let syn::Expr::Path(path) = expr.func.as_ref() else {
        return None;
    };
    path.path
        .segments
        .last()
        .map(|segment| segment.ident.to_string())
}

struct Calls<'a> {
    wanted: &'a str,
    found: usize,
}

impl<'ast> Visit<'ast> for Calls<'_> {
    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if call_name(node).as_deref() == Some(self.wanted) {
            self.found = self.found.saturating_add(1);
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        if node.method == self.wanted {
            self.found = self.found.saturating_add(1);
        }
        visit::visit_expr_method_call(self, node);
    }
}

fn has_call(block: &syn::Block, name: &str) -> bool {
    let mut calls = Calls {
        wanted: name,
        found: 0,
    };
    calls.visit_block(block);
    calls.found > 0
}

fn is_ident(expr: &syn::Expr, expected: &str) -> bool {
    matches!(expr, syn::Expr::Path(path) if path.path.is_ident(expected))
}

struct SomeBinding {
    wanted: &'static str,
    found: bool,
}

impl<'ast> Visit<'ast> for SomeBinding {
    fn visit_pat_tuple_struct(&mut self, node: &'ast syn::PatTupleStruct) {
        if node
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "Some")
            && node
                .elems
                .iter()
                .any(|pat| matches!(pat, syn::Pat::Ident(ident) if ident.ident == self.wanted))
        {
            self.found = true;
        }
        visit::visit_pat_tuple_struct(self, node);
    }
}

fn fail(findings: &mut Vec<Violation>, component: &str, message: &str) {
    findings.push(violation(CHECK, format!("{component}: {message}")));
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    storage::check(root, findings)?;
    versions::check(root, findings)?;
    canonical_key::check(root, findings)?;
    disclosure::check(root, findings)?;
    flow::check(root, findings)?;
    search::check(root, findings)?;
    actor::check(root, findings)?;
    catalog::check(root, findings)?;
    quantity::check(root, findings)?;
    read::check(root, findings)?;
    ranks::check(root, findings)?;
    frontier::check(root, findings)?;
    projection::check(root, findings)?;
    capacity::check(root, findings)?;
    replay::check(root, findings)
}

#[cfg(test)]
fn parsed(source: &str) -> syn::File {
    production_source(source).expect("valid fixture")
}

#[test]
fn instrumentation_and_decoys_do_not_change_production_calls() {
    let file = parsed(
        r"
        #[cfg(test)] fn route() { guard(); }
        fn route() {
            #[cfg(test)] { latest.insert(key, value); }
            #[cfg(test)] let unused = guard();
            match input {
                #[cfg(test)] None => guard(),
                Some(_) => allowed(),
                None => return,
            }
        }
    ",
    );
    let route = body(&file, "route").expect("one production route");
    assert!(has_call(route, "allowed"));
    assert!(!has_call(route, "guard") && !has_call(route, "insert"));
}
