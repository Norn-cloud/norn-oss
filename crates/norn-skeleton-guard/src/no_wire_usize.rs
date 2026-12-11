//! Flags platform-width `usize`/`isize` fields on `Serialize`/`Deserialize`
//! wire types in `norn-ir` and `norn-canonical`.

use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};

use crate::production_ast::{name, production, production_members, production_node};
use crate::source_guards::{Occurrences, Rule, occurrence};

pub(crate) const GUARD: &str = "no-wire-usize";

const TARGET_CRATES: [&str; 2] = ["norn-ir", "norn-canonical"];

type DerivePaths = Punctuated<syn::Path, syn::Token![,]>;

pub(crate) fn scans(krate: &str) -> bool {
    TARGET_CRATES.contains(&krate)
}

fn is_serde_derive(path: &syn::Path) -> bool {
    let Some(last) = path.segments.last() else {
        return false;
    };
    matches!(name(&last.ident).as_str(), "Serialize" | "Deserialize")
}

fn derives_serde(attrs: &[syn::Attribute]) -> bool {
    for attr in attrs {
        if !attr.path().is_ident("derive") {
            continue;
        }
        let parsed = attr.parse_args_with(DerivePaths::parse_terminated);
        if parsed.is_ok_and(|paths| paths.iter().any(is_serde_derive)) {
            return true;
        }
    }
    false
}

struct TypeScan<'a> {
    findings: &'a mut Occurrences,
    owner: &'a str,
}

impl<'ast> Visit<'ast> for TypeScan<'_> {
    fn visit_type_path(&mut self, node: &'ast syn::TypePath) {
        if node.qself.is_none()
            && let Some(segment) = node.path.segments.last()
            && matches!(name(&segment.ident).as_str(), "usize" | "isize")
        {
            let ty = &segment.ident;
            let owner = self.owner;
            self.findings.push(occurrence(
                ty.span(),
                Rule::WireUsize,
                format!("platform-width `{ty}` in wire type `{owner}`"),
            ));
        }
        visit::visit_type_path(self, node);
    }

    fn visit_expr(&mut self, _: &'ast syn::Expr) {}
}

pub(crate) struct Scan<'a> {
    pub(crate) findings: &'a mut Occurrences,
}

impl Scan<'_> {
    fn check_fields(&mut self, owner: &str, fields: &syn::Fields) {
        for field in fields.iter().filter(|field| production(&field.attrs)) {
            TypeScan {
                findings: self.findings,
                owner,
            }
            .visit_type(&field.ty);
        }
    }
}

impl<'ast> Visit<'ast> for Scan<'_> {
    production_members!();
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);

    fn visit_item_struct(&mut self, node: &'ast syn::ItemStruct) {
        if derives_serde(&node.attrs) {
            let owner = name(&node.ident);
            self.check_fields(&owner, &node.fields);
        }
        visit::visit_item_struct(self, node);
    }

    fn visit_item_enum(&mut self, node: &'ast syn::ItemEnum) {
        if derives_serde(&node.attrs) {
            let owner = name(&node.ident);
            for variant in node.variants.iter().filter(|v| production(&v.attrs)) {
                self.check_fields(&owner, &variant.fields);
            }
        }
        visit::visit_item_enum(self, node);
    }
}

#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::*;
    #[test] fn flags_usize_and_isize_only_on_serde_types() -> Result<(), syn::Error> {
        for (src, want) in [("#[derive(Serialize)] struct A { n: usize, m: Vec<isize> }", 2usize), ("#[derive(serde::Deserialize)] enum E { X(usize), Y { k: Option<isize> } }", 2), ("#[derive(Serialize)] struct Ok { n: u64, buf: [u8; 32] }", 0), ("#[derive(Debug, Clone)] struct Internal { offset: usize }", 0), ("#[cfg(test)] #[derive(Serialize)] struct TestOnly { n: usize }", 0)] { let mut findings = Vec::new(); Scan { findings: &mut findings }.visit_file(&syn::parse_file(src)?); assert_eq!(findings.len(), want, "{src}"); }
        Ok(()) }
}
