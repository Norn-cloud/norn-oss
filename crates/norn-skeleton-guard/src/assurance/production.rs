use syn::visit_mut::{self, VisitMut};

use crate::production_ast::{Attributes, runtime as production};

fn node_is_production(node: &impl Attributes) -> bool {
    production(node.attrs())
}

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

pub(super) fn production_source(text: &str) -> syn::Result<syn::File> {
    let mut file = syn::parse_file(text)?;
    Production.visit_file_mut(&mut file);
    Ok(file)
}
