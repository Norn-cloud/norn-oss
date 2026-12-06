//! Raw record references in production interface code.

use proc_macro2::{Ident, TokenStream, TokenTree};
use syn::visit::{self, Visit};

use crate::production_ast::{production_attr_node, production_members, production_node};
use crate::source_guards::{Allowance, Allowances, Occurrences, Rule, occurrence};

pub(crate) const GUARD: &str = "disclosure-boundary";
pub(crate) const BASELINE: &str = "crates/norn-skeleton-guard/disclosure-boundary-baseline.json";

pub(crate) fn boundary_crate(name: &str) -> bool {
    matches!(name, "norn-api" | "norn-cell-do" | "norn-cli")
}

pub(crate) struct Scan<'a> {
    pub(crate) findings: &'a mut Occurrences,
    pub(crate) allowances: &'a Allowances,
}

impl Scan<'_> {
    fn check(&mut self, ident: &Ident) {
        let raw = ["ObjectRecord", "QueryResult", "NumericTrace"]
            .into_iter()
            .find(|name| ident == *name);
        if let Some(raw) = raw
            && !self
                .allowances
                .allows(Allowance::Disclosure, ident.span().start().line)
        {
            self.findings
                .push(occurrence(ident.span(), Rule::Disclosure, raw.to_owned()));
        }
    }

    fn tokens(&mut self, stream: TokenStream) {
        for token in stream {
            match token {
                TokenTree::Ident(ident) => self.check(&ident),
                TokenTree::Group(group) => self.tokens(group.stream()),
                TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for Scan<'_> {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();
    production_attr_node!(visit_stmt_macro, StmtMacro);

    fn visit_attribute(&mut self, _: &'ast syn::Attribute) {}

    fn visit_path_segment(&mut self, node: &'ast syn::PathSegment) {
        self.check(&node.ident);
        visit::visit_path_segment(self, node);
    }

    fn visit_use_name(&mut self, node: &'ast syn::UseName) {
        self.check(&node.ident);
    }

    fn visit_use_rename(&mut self, node: &'ast syn::UseRename) {
        self.check(&node.ident);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        self.tokens(node.tokens.clone());
    }
}
