//! Production AST traversal shared by source guards.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::ci::cache::{Summaries, resolve_module_declarations};
use syn::ext::IdentExt;
use syn::parse::ParseStream;
use syn::{Attribute, Item, Meta, Token, UseTree};

use crate::loc_cap::{ModDecl, is_crate_root, normalize};
use crate::ratchet::is_test_attr;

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

pub(crate) fn source_crate(path: &Path) -> Option<&str> {
    let mut parts = path.iter();
    if parts.next()? != "crates" {
        return None;
    }
    let krate = parts.next()?.to_str()?;
    if parts.next()? != "src" {
        return None;
    }
    parts.next_back()?;
    (!parts.any(|part| matches!(part.to_str(), Some("tests" | "benches" | "examples"))))
        .then_some(krate)
}

pub(crate) struct ModuleGraph<'a> {
    summaries: &'a Summaries,
    nodes: BTreeMap<&'a Path, Vec<ModDecl>>,
    roots: Vec<&'a Path>,
    production_files: OnceLock<BTreeMap<&'a Path, bool>>,
}

impl<'a> ModuleGraph<'a> {
    pub(crate) fn new(summaries: &'a Summaries) -> Self {
        let nodes: BTreeMap<_, _> = summaries
            .iter()
            .filter(|(path, _)| source_crate(path).is_some())
            .map(|(path, summary)| {
                let mut children = resolve_module_declarations(path, &summary.mod_tree, true);
                for child in &mut children {
                    for path in &mut child.candidates {
                        *path = normalize(path);
                    }
                }
                (path.as_path(), children)
            })
            .collect();
        let declared: BTreeSet<_> = nodes
            .iter()
            .flat_map(|(path, edges)| {
                edges
                    .iter()
                    .flat_map(|edge| &edge.candidates)
                    .filter(move |child| source_crate(path) == source_crate(child))
            })
            .map(PathBuf::as_path)
            .collect();
        let roots = nodes
            .keys()
            .copied()
            .filter(|path| !declared.contains(*path) || is_crate_root(path))
            .collect();
        Self {
            summaries,
            nodes,
            roots,
            production_files: OnceLock::new(),
        }
    }

    pub(crate) fn file(&self, path: &Path) -> Option<&'a crate::ci::cache::FileScanSummary> {
        self.summaries
            .get(path)
            .filter(|summary| summary.facts.production)
    }

    pub(crate) fn roots(&self) -> impl Iterator<Item = &'a Path> + '_ {
        self.roots.iter().copied()
    }

    pub(crate) fn production_files(&self) -> &BTreeMap<&'a Path, bool> {
        self.production_files
            .get_or_init(|| self.reachable(self.roots(), crate::no_float_money::monetary))
    }

    pub(crate) fn module_parents(&self) -> BTreeMap<&'a Path, Vec<&'a Path>> {
        let mut parents: BTreeMap<&'a Path, Vec<&'a Path>> = BTreeMap::new();
        for (&parent, edges) in &self.nodes {
            if is_crate_root(parent) || !self.production_files().contains_key(parent) {
                continue;
            }
            let krate = source_crate(parent);
            for edge in edges.iter().filter(|edge| !edge.test_only) {
                for child in &edge.candidates {
                    if source_crate(child) == krate
                        && let Some((&key, _)) = self.nodes.get_key_value(child.as_path())
                    {
                        parents.entry(key).or_default().push(parent);
                    }
                }
            }
        }
        parents
    }

    pub(crate) fn reachable<P: AsRef<Path>>(
        &self,
        paths: impl IntoIterator<Item = P>,
        in_scope: fn(&str) -> bool,
    ) -> BTreeMap<&'a Path, bool> {
        let key = |path: &Path| self.nodes.get_key_value(path).map(|(&path, _)| path);
        let mut pending: Vec<_> = paths
            .into_iter()
            .filter_map(|path| Some((key(path.as_ref())?, false)))
            .collect();
        let mut visited = BTreeMap::new();
        while let Some((path, parent_in_scope)) = pending.pop() {
            if self.file(path).is_none() {
                continue;
            }
            let scoped = parent_in_scope || in_scope(&path.to_string_lossy());
            if visited.get(path).is_some_and(|&seen| seen || !scoped) {
                continue;
            }
            let krate = source_crate(path);
            if let Some(edges) = self.nodes.get(path) {
                for edge in edges.iter().filter(|edge| !edge.test_only) {
                    let scoped = scoped || edge.modules.iter().any(|part| in_scope(part));
                    pending.extend(
                        edge.candidates
                            .iter()
                            .filter(|child| source_crate(child) == krate)
                            .filter_map(|child| Some((key(child)?, scoped))),
                    );
                }
            }
            visited.insert(path, scoped);
        }
        visited
    }
}
