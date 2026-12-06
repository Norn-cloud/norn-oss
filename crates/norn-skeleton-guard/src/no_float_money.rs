//! Flags floating-point data types and casts in monetary source.

use proc_macro2::Span;
use syn::visit::{self, Visit};

use crate::production_ast::{production, production_members, production_node};
use crate::source_guards::{Allowance, Allowances, Occurrences, Rule, occurrence};

pub(crate) const GUARD: &str = "no-float-money";
pub(crate) const BASELINE: &str = "crates/norn-skeleton-guard/no-float-money-baseline.json";

pub(crate) fn monetary(path_or_module: &str) -> bool {
    path_or_module.split(['/', '_', '-', '.']).any(|word| {
        matches!(
            word,
            "money"
                | "currency"
                | "accounting"
                | "invoice"
                | "clearing"
                | "quantity"
                | "billing"
                | "ledger"
                | "price"
                | "amount"
                | "fx"
                | "settlement"
                | "tax"
        )
    })
}

pub(crate) struct Scan<'a> {
    findings: &'a mut Occurrences,
    allowances: &'a Allowances,
    scoped: bool,
    record_field: bool,
}

impl<'a> Scan<'a> {
    pub(crate) fn new(
        findings: &'a mut Occurrences,
        allowances: &'a Allowances,
        scoped: bool,
    ) -> Self {
        Self {
            findings,
            allowances,
            scoped,
            record_field: false,
        }
    }

    fn check(&mut self, ty: &syn::Type, declaration: Option<Span>) {
        if self.scoped {
            TypeScan {
                findings: self.findings,
                allowances: self.allowances,
                declaration,
            }
            .visit_type(ty);
        }
    }

    fn fields(&mut self, visit: impl FnOnce(&mut Self)) {
        let previous = std::mem::replace(&mut self.record_field, true);
        visit(self);
        self.record_field = previous;
    }
}

struct TypeScan<'a> {
    findings: &'a mut Occurrences,
    allowances: &'a Allowances,
    declaration: Option<Span>,
}

impl<'ast> Visit<'ast> for TypeScan<'_> {
    fn visit_type_path(&mut self, node: &'ast syn::TypePath) {
        if let Some(segment) = node.path.segments.last()
            && matches!(segment.ident.to_string().as_str(), "f32" | "f64")
        {
            let span = segment.ident.span();
            if !self.allowances.allows(Allowance::Float, span.start().line)
                && !self
                    .declaration
                    .is_some_and(|span| self.allowances.allows(Allowance::Float, span.start().line))
            {
                self.findings.push(occurrence(
                    span,
                    Rule::Float,
                    format!("{} in a monetary module", segment.ident),
                ));
            }
        }
        visit::visit_type_path(self, node);
    }

    fn visit_expr(&mut self, _: &'ast syn::Expr) {}
}

impl<'ast> Visit<'ast> for Scan<'_> {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();

    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        let previous = self.scoped;
        self.scoped |= monetary(&node.ident.to_string());
        visit::visit_item_mod(self, node);
        self.scoped = previous;
    }

    fn visit_item_struct(&mut self, node: &'ast syn::ItemStruct) {
        self.fields(|this| visit::visit_item_struct(this, node));
    }

    fn visit_item_enum(&mut self, node: &'ast syn::ItemEnum) {
        self.fields(|this| visit::visit_item_enum(this, node));
    }

    fn visit_fields(&mut self, node: &'ast syn::Fields) {
        if self.record_field {
            for field in node.iter().filter(|field| production(&field.attrs)) {
                let start = field.ident.as_ref().map(syn::Ident::span);
                self.check(&field.ty, start);
            }
        }
        let previous = std::mem::take(&mut self.record_field);
        visit::visit_fields(self, node);
        self.record_field = previous;
    }

    fn visit_signature(&mut self, node: &'ast syn::Signature) {
        for input in &node.inputs {
            match input {
                syn::FnArg::Typed(arg) if production(&arg.attrs) => {
                    self.check(&arg.ty, Some(arg.colon_token.span));
                }
                syn::FnArg::Receiver(arg) if production(&arg.attrs) => {
                    self.check(&arg.ty, Some(arg.self_token.span));
                }
                syn::FnArg::Typed(_) | syn::FnArg::Receiver(_) => {}
            }
        }
        if let syn::ReturnType::Type(arrow, ty) = &node.output {
            self.check(ty, arrow.spans.first().copied());
        }
        visit::visit_signature(self, node);
    }

    fn visit_item_type(&mut self, node: &'ast syn::ItemType) {
        self.check(&node.ty, Some(node.ident.span()));
        visit::visit_item_type(self, node);
    }

    fn visit_impl_item_type(&mut self, node: &'ast syn::ImplItemType) {
        self.check(&node.ty, Some(node.ident.span()));
        visit::visit_impl_item_type(self, node);
    }

    fn visit_trait_item_type(&mut self, node: &'ast syn::TraitItemType) {
        if let Some((_, ty)) = &node.default {
            self.check(ty, Some(node.ident.span()));
        }
        visit::visit_trait_item_type(self, node);
    }

    fn visit_expr_cast(&mut self, node: &'ast syn::ExprCast) {
        self.check(&node.ty, Some(node.as_token.span));
        visit::visit_expr_cast(self, node);
    }
}
