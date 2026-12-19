use std::path::Path;

use syn::visit::{self, Visit};
use syn::visit_mut::{self, VisitMut};

use crate::production_ast::{node_is_production, production};

use crate::{Violation, violation};

mod actor;
mod catalog;
mod disclosure;
mod quantity;
mod search;
mod storage;

const CHECK: &str = "assurance-production-wiring";

struct Production;

impl VisitMut for Production {
    fn visit_file_mut(&mut self, file: &mut syn::File) {
        if !production(&file.attrs) {
            file.items.clear();
        }
        file.items.retain(node_is_production);
        visit_mut::visit_file_mut(self, file);
    }

    fn visit_item_mod_mut(&mut self, module: &mut syn::ItemMod) {
        if let Some((_, items)) = &mut module.content {
            items.retain(node_is_production);
        }
        visit_mut::visit_item_mod_mut(self, module);
    }

    fn visit_item_impl_mut(&mut self, item: &mut syn::ItemImpl) {
        item.items.retain(node_is_production);
        visit_mut::visit_item_impl_mut(self, item);
    }

    fn visit_item_trait_mut(&mut self, item: &mut syn::ItemTrait) {
        item.items.retain(node_is_production);
        visit_mut::visit_item_trait_mut(self, item);
    }

    fn visit_block_mut(&mut self, block: &mut syn::Block) {
        block.stmts.retain(|stmt| match stmt {
            syn::Stmt::Expr(expr, _) => node_is_production(expr),
            syn::Stmt::Local(local) => production(&local.attrs),
            syn::Stmt::Macro(item) => production(&item.attrs),
            syn::Stmt::Item(item) => node_is_production(item),
        });
        visit_mut::visit_block_mut(self, block);
    }

    fn visit_expr_match_mut(&mut self, expression: &mut syn::ExprMatch) {
        expression.arms.retain(|arm| production(&arm.attrs));
        visit_mut::visit_expr_match_mut(self, expression);
    }

    fn visit_expr_mut(&mut self, expr: &mut syn::Expr) {
        if node_is_production(expr) {
            visit_mut::visit_expr_mut(self, expr);
        } else {
            *expr = syn::Expr::Verbatim(proc_macro2::TokenStream::new());
        }
    }
}

fn production_source(text: &str) -> syn::Result<syn::File> {
    let mut file = syn::parse_file(text)?;
    Production.visit_file_mut(&mut file);
    Ok(file)
}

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

fn method_on(expr: &syn::Expr, method: &str, receiver: &str) -> bool {
    matches!(expr, syn::Expr::MethodCall(call)
        if call.method == method && is_ident(call.receiver.as_ref(), receiver))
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
    disclosure::check(root, findings)?;
    search::check(root, findings)?;
    actor::check(root, findings)?;
    catalog::check(root, findings)?;
    quantity::check(root, findings)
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
