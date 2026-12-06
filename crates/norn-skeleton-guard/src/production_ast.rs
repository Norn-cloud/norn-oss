//! Production AST traversal shared by source guards.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use syn::ext::IdentExt;
use syn::parse::ParseStream;
use syn::{Attribute, Item, Meta, Token, UseTree};
use walkdir::{DirEntry, WalkDir};

use crate::loc_cap::{ModDecl, is_crate_root, module_decls_with, normalize};
use crate::ratchet::is_test_attr;
use crate::workspace_policy::read;

pub(crate) fn name(ident: &syn::Ident) -> String {
    ident.unraw().to_string()
}

fn nonproduction_cfg(meta: &Meta) -> bool {
    match meta {
        Meta::Path(path) => path.is_ident("test") || path.is_ident("kani"),
        Meta::List(list) if list.path.is_ident("all") || list.path.is_ident("any") => {
            let all = list.path.is_ident("all");
            list.parse_args_with(|input: ParseStream<'_>| {
                let mut excluded = !all;
                while !input.is_empty() {
                    let term = if input.peek(syn::LitBool) {
                        !input.parse::<syn::LitBool>()?.value
                    } else {
                        nonproduction_cfg(&input.parse()?)
                    };
                    excluded = if all {
                        excluded || term
                    } else {
                        excluded && term
                    };
                    if !input.is_empty() {
                        input.parse::<Token![,]>()?;
                    }
                }
                Ok(excluded)
            })
            .unwrap_or(false)
        }
        Meta::List(_) | Meta::NameValue(_) => false,
    }
}

pub(crate) fn production(attrs: &[Attribute]) -> bool {
    !attrs.iter().any(|attr| {
        is_test_attr(attr)
            || (attr.path().is_ident("cfg")
                && attr
                    .parse_args::<Meta>()
                    .is_ok_and(|meta| nonproduction_cfg(&meta)))
    })
}

pub(crate) fn module_decls(path: &Path, items: &[Item]) -> Result<Vec<ModDecl>, syn::Error> {
    module_decls_with(path, items, |attrs| !production(attrs))
}

pub(crate) fn source_entry(entry: &DirEntry) -> bool {
    !entry.file_type().is_dir()
        || !matches!(
            entry.file_name().to_str(),
            Some("tests" | "benches" | "examples")
        )
}

macro_rules! attrs {
    ($node:ident, $($kind:ident),+ $(,)?) => {
        match $node {
            $(Self::$kind(node) => &node.attrs,)+
            Self::Verbatim(_) | _ => &[],
        }
    };
}

pub(crate) trait Attributes {
    fn attrs(&self) -> &[Attribute];
}

impl Attributes for Item {
    fn attrs(&self) -> &[Attribute] {
        attrs!(
            self,
            Const,
            Enum,
            ExternCrate,
            Fn,
            ForeignMod,
            Impl,
            Macro,
            Mod,
            Static,
            Struct,
            Trait,
            TraitAlias,
            Type,
            Union,
            Use
        )
    }
}

pub(crate) fn item_attrs(item: &Item) -> &[Attribute] {
    item.attrs()
}

impl Attributes for syn::Expr {
    fn attrs(&self) -> &[Attribute] {
        attrs!(
            self, Array, Assign, Async, Await, Binary, Block, Break, Call, Cast, Closure, Const,
            Continue, Field, ForLoop, Group, If, Index, Infer, Let, Lit, Loop, Macro, Match,
            MethodCall, Paren, Path, Range, RawAddr, Reference, Repeat, Return, Struct, Try,
            TryBlock, Tuple, Unary, Unsafe, While, Yield
        )
    }
}

impl Attributes for syn::ImplItem {
    fn attrs(&self) -> &[Attribute] {
        attrs!(self, Const, Fn, Macro, Type)
    }
}

impl Attributes for syn::TraitItem {
    fn attrs(&self) -> &[Attribute] {
        attrs!(self, Const, Fn, Macro, Type)
    }
}

impl Attributes for syn::ForeignItem {
    fn attrs(&self) -> &[Attribute] {
        attrs!(self, Fn, Macro, Static, Type)
    }
}

impl Attributes for syn::Pat {
    fn attrs(&self) -> &[Attribute] {
        attrs!(
            self,
            Const,
            Ident,
            Lit,
            Macro,
            Or,
            Paren,
            Path,
            Range,
            Reference,
            Rest,
            Slice,
            Struct,
            Tuple,
            TupleStruct,
            Type,
            Wild
        )
    }
}

macro_rules! production_node {
    ($method:ident, $ty:ident) => {
        fn $method(&mut self, node: &'ast syn::$ty) {
            if $crate::production_ast::node_is_production(node) {
                syn::visit::$method(self, node);
            }
        }
    };
}

pub(crate) use production_node;

pub(crate) fn node_is_production(node: &impl Attributes) -> bool {
    production(node.attrs())
}

macro_rules! production_attr_node {
    ($method:ident, $ty:ident) => {
        fn $method(&mut self, node: &'ast syn::$ty) {
            if $crate::production_ast::production(&node.attrs) {
                syn::visit::$method(self, node);
            }
        }
    };
}

pub(crate) use production_attr_node;

macro_rules! production_members {
    () => {
        $crate::production_ast::production_node!(visit_impl_item, ImplItem);
        $crate::production_ast::production_node!(visit_trait_item, TraitItem);
        $crate::production_ast::production_node!(visit_foreign_item, ForeignItem);
        $crate::production_ast::production_node!(visit_pat, Pat);
        $crate::production_ast::production_attr_node!(visit_local, Local);
        $crate::production_ast::production_attr_node!(visit_arm, Arm);
        $crate::production_ast::production_attr_node!(visit_field, Field);
        $crate::production_ast::production_attr_node!(visit_variant, Variant);
        $crate::production_ast::production_attr_node!(visit_pat_type, PatType);
        $crate::production_ast::production_attr_node!(visit_field_value, FieldValue);
        $crate::production_ast::production_attr_node!(visit_field_pat, FieldPat);
    };
}

pub(crate) use production_members;

pub(crate) fn imports(
    tree: &UseTree,
    prefix: &mut Vec<String>,
    found: &mut impl FnMut(&[String], &str),
) {
    match tree {
        UseTree::Path(path) => {
            prefix.push(name(&path.ident));
            imports(&path.tree, prefix, found);
            prefix.pop();
        }
        UseTree::Group(group) => {
            for branch in &group.items {
                imports(branch, prefix, found);
            }
        }
        UseTree::Name(item) if item.ident == "self" => {
            if let Some(last) = prefix.last() {
                found(prefix, last);
            }
        }
        UseTree::Name(item) => {
            let item = name(&item.ident);
            prefix.push(item.clone());
            found(prefix, &item);
            prefix.pop();
        }
        UseTree::Rename(item) => {
            let push = item.ident != "self";
            if push {
                prefix.push(name(&item.ident));
            }
            found(prefix, &name(&item.rename));
            if push {
                prefix.pop();
            }
        }
        UseTree::Glob(_) => {
            prefix.push("*".into());
            found(prefix, "*");
            prefix.pop();
        }
    }
}

struct Source {
    text: String,
    syntax: syn::File,
    children: Vec<ModDecl>,
}

/// Visit production source files once. The scope predicate also applies to a
/// module's declared name when a path attribute gives it a different file name.
pub(crate) fn scan_crate(
    root: &Path,
    src: &Path,
    in_scope: fn(&str) -> bool,
    mut visit: impl FnMut(&Path, &str, &syn::File, bool),
) -> Result<(), String> {
    let mut sources = BTreeMap::new();
    let mut declared = BTreeSet::new();
    for entry in WalkDir::new(src).into_iter().filter_entry(source_entry) {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        if !entry.file_type().is_file() || path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let text = read(path)?;
        let syntax = syn::parse_file(&text).map_err(|err| format!("{}: {err}", path.display()))?;
        let children = module_decls(path, &syntax.items)
            .map_err(|err| format!("{}: {err}", path.display()))?;
        declared.extend(
            children
                .iter()
                .flat_map(|decl| decl.candidates.iter().map(|path| normalize(path))),
        );
        sources.insert(
            path.to_path_buf(),
            Source {
                text,
                syntax,
                children,
            },
        );
    }
    let mut pending: Vec<_> = sources
        .keys()
        .filter(|path| {
            !declared.contains(*path) || path.strip_prefix(root).is_ok_and(is_crate_root)
        })
        .cloned()
        .map(|path| (path, false))
        .collect();
    let mut visited = BTreeMap::new();
    while let Some((path, parent_in_scope)) = pending.pop() {
        let Some(source) = sources.get(&path) else {
            continue;
        };
        if !production(&source.syntax.attrs) {
            continue;
        }
        let relative = path.strip_prefix(root).unwrap_or(&path);
        let scoped = parent_in_scope || in_scope(&relative.to_string_lossy());
        if visited.get(&path).is_some_and(|&seen| seen || !scoped) {
            continue;
        }
        visited.insert(path, scoped);
        for decl in source.children.iter().filter(|decl| !decl.test_only) {
            let scoped = scoped || decl.modules.iter().any(|part| in_scope(part));
            pending.extend(decl.candidates.iter().map(|path| (normalize(path), scoped)));
        }
    }
    for (path, scoped) in visited {
        if let Some(source) = sources.get(&path) {
            visit(
                path.strip_prefix(root).unwrap_or(&path),
                &source.text,
                &source.syntax,
                scoped,
            );
        }
    }
    Ok(())
}
