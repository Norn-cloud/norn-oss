//! Kernel system record type extraction for `kernel-record-registry-sync`.

use std::collections::{BTreeMap, BTreeSet};

use syn::visit::{self, Visit};
use syn::{ImplItem, Type};

use crate::production_ast::{name, node_is_production, production_members, production_node};

pub(super) const DEFINITION_SCOPE_FILE: &str = "crates/norn-cell/src/definition_scope.rs";
pub(super) const SYSTEM_TYPES_FILE: &str = "crates/norn-kernel/src/system_types.rs";
const KERNEL_KIND_REF: &str = "$KernelRecordKind";

fn is_kernel_type_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.'
}

pub(super) fn is_kernel_system_type_literal(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("norn.") else {
        return false;
    };
    rest.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
        && rest.bytes().all(is_kernel_type_byte)
}

struct ReservedKernelRefVisitor<'a> {
    refs: &'a mut BTreeSet<String>,
    allow_kind_delegation: bool,
}

impl<'ast> Visit<'ast> for ReservedKernelRefVisitor<'_> {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();

    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        if node.qself.is_none()
            && let Some(last) = node.path.segments.last()
        {
            let ident = name(&last.ident);
            if ident.ends_with("_TYPE") {
                self.refs.insert(ident);
            } else if self.allow_kind_delegation
                && matches!(
                    ident.as_str(),
                    "from_name_ignore_ascii_case" | "from_name" | "ALL"
                )
                && node
                    .path
                    .segments
                    .iter()
                    .any(|seg| name(&seg.ident) == "KernelRecordKind")
            {
                self.refs.insert(KERNEL_KIND_REF.to_owned());
            }
        }
        visit::visit_expr_path(self, node);
    }

    fn visit_lit_str(&mut self, lit: &'ast syn::LitStr) {
        let value = lit.value();
        if is_kernel_system_type_literal(&value) {
            self.refs.insert(value);
        }
    }
}

pub(super) fn collect_reserved_refs(block: &syn::Block, refs: &mut BTreeSet<String>) {
    ReservedKernelRefVisitor {
        refs,
        allow_kind_delegation: true,
    }
    .visit_block(block);
}

pub(super) fn collect_kernel_kind_impl(item: &syn::ItemImpl, refs: &mut BTreeSet<String>) {
    let Type::Path(type_path) = item.self_ty.as_ref() else {
        return;
    };
    if !type_path
        .path
        .segments
        .last()
        .is_some_and(|seg| name(&seg.ident) == "KernelRecordKind")
    {
        return;
    }
    for member in item
        .items
        .iter()
        .filter(|member| node_is_production(*member))
    {
        if let ImplItem::Fn(func) = member
            && name(&func.sig.ident) == "as_str"
        {
            ReservedKernelRefVisitor {
                refs,
                allow_kind_delegation: false,
            }
            .visit_block(&func.block);
        }
    }
}

pub(super) fn emit_reserved_facts(
    refs: &BTreeSet<String>,
    kind_refs: &BTreeSet<&str>,
    const_to_type: &BTreeMap<&str, &str>,
    facts: &mut BTreeSet<(&str, Vec<String>)>,
) {
    let mut emit = |reference: &str| {
        if reference.starts_with("norn.") {
            facts.insert(("reserved_kernel_type", vec![reference.to_owned()]));
        } else if let Some(&type_name) = const_to_type.get(reference) {
            facts.insert(("reserved_kernel_type", vec![type_name.to_owned()]));
        }
    };
    for reference in refs {
        if reference == KERNEL_KIND_REF {
            for &kind_ref in kind_refs {
                emit(kind_ref);
            }
        } else {
            emit(reference);
        }
    }
}
