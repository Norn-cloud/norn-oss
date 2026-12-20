use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use proc_macro2::TokenTree;
use syn::ext::IdentExt;
use syn::parse::ParseStream;
use syn::punctuated::Punctuated;
use syn::{Attribute, Item, Meta, Token, UseTree};

use crate::ci::cache::{Summaries, resolve_module_declarations};

pub(crate) struct ModDecl {
    pub(crate) candidates: Vec<PathBuf>,
    pub(crate) test_only: bool,
    pub(crate) modules: Vec<String>,
}

pub(crate) fn name(ident: &syn::Ident) -> String {
    ident.unraw().to_string()
}

pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            Component::Normal(_) | Component::RootDir | Component::Prefix(_) => out.push(part),
        }
    }
    out
}

pub(crate) fn is_crate_root(rel: &Path) -> bool {
    let parts: Vec<&str> = rel
        .components()
        .filter_map(|p| {
            if let Component::Normal(s) = p {
                s.to_str()
            } else {
                None
            }
        })
        .collect();
    matches!(
        parts.as_slice(),
        ["crates", _, "build.rs"]
            | ["crates", _, "src", "lib.rs" | "main.rs"]
            | ["crates", _, "src", "bin", _]
            | ["crates", _, "src", "bin", _, "main.rs"]
            | ["crates", _, "examples" | "benches", _]
            | ["crates", _, "examples" | "benches", _, "main.rs"]
    )
}

pub(crate) fn is_test_attr(attr: &Attribute) -> bool {
    let seg = attr
        .path()
        .segments
        .last()
        .map_or_default(|s| name(&s.ident));
    seg == "test" || seg == "rstest" || seg == "test_case" || seg.ends_with("_test")
}

pub(crate) fn parse_cfg_attr_metas(list: &syn::MetaList) -> Result<Vec<Meta>, syn::Error> {
    list.parse_args_with(|input: ParseStream<'_>| {
        let mut saw_comma = false;
        while !input.is_empty() {
            if input.peek(Token![,]) {
                let _: Token![,] = input.parse()?;
                saw_comma = true;
                break;
            }
            let _: TokenTree = input.parse()?;
        }
        if !saw_comma {
            return Err(input.error("cfg_attr missing comma"));
        }
        Punctuated::<Meta, Token![,]>::parse_terminated(input).map(|m| m.into_iter().collect())
    })
}

fn cfg_is_test(meta: &Meta) -> bool {
    match meta {
        Meta::Path(p) => p.is_ident("test"),
        Meta::List(l) if l.path.is_ident("all") => l
            .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            .is_ok_and(|m| m.iter().any(cfg_is_test)),
        Meta::List(_) | Meta::NameValue(_) => false,
    }
}

pub(crate) fn has_cfg_test(attrs: &[Attribute]) -> bool {
    attrs
        .iter()
        .any(|a| a.path().is_ident("cfg") && a.parse_args::<Meta>().is_ok_and(|m| cfg_is_test(&m)))
}

fn collect_path_meta(
    meta: &Meta,
    cond: bool,
    direct: &mut Vec<String>,
    conditional: &mut Vec<String>,
) -> Result<(), syn::Error> {
    let is_name = |p: &syn::Path, t: &str| p.get_ident().is_some_and(|i| name(i) == t);
    match meta {
        Meta::NameValue(pair) if is_name(&pair.path, "path") => {
            if let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(p),
                ..
            }) = &pair.value
            {
                if cond { conditional } else { direct }.push(p.value());
            }
        }
        Meta::List(list) if is_name(&list.path, "cfg_attr") => {
            for nested in parse_cfg_attr_metas(list)? {
                collect_path_meta(&nested, true, direct, conditional)?;
            }
        }
        Meta::Path(_) | Meta::List(_) | Meta::NameValue(_) => {}
    }
    Ok(())
}

pub(crate) fn extract_path_attrs_raw(
    attrs: &[Attribute],
) -> Result<(Vec<String>, Vec<String>), syn::Error> {
    let (mut direct, mut conditional) = (Vec::new(), Vec::new());
    for attr in attrs {
        collect_path_meta(&attr.meta, false, &mut direct, &mut conditional)?;
    }
    Ok((direct, conditional))
}

fn nonproduction_cfg(meta: &Meta, runtime: bool) -> bool {
    match meta {
        Meta::Path(p) => {
            p.is_ident("test") || p.is_ident("kani") || (runtime && p.is_ident("verus_keep_ghost"))
        }
        Meta::List(l) if l.path.is_ident("all") || l.path.is_ident("any") => {
            let all = l.path.is_ident("all");
            l.parse_args_with(|input: ParseStream<'_>| {
                let mut excluded = !all;
                while !input.is_empty() {
                    let term = if input.peek(syn::LitBool) {
                        !input.parse::<syn::LitBool>()?.value
                    } else {
                        nonproduction_cfg(&input.parse()?, runtime)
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
    available(attrs, false)
}

pub(crate) fn runtime(attrs: &[Attribute]) -> bool {
    available(attrs, true)
}

fn available(attrs: &[Attribute], runtime: bool) -> bool {
    !attrs.iter().any(|a| {
        is_test_attr(a)
            || (a.path().is_ident("cfg")
                && a.parse_args::<Meta>()
                    .is_ok_and(|m| nonproduction_cfg(&m, runtime)))
    })
}

pub(crate) trait Attributes {
    fn attrs(&self) -> &[Attribute];
}

macro_rules! impl_attrs {
    ($($ty:path => [$($kind:ident),+]),+ $(,)?) => {
        $(
            impl Attributes for $ty {
                fn attrs(&self) -> &[Attribute] {
                    match self {
                        $(Self::$kind(node) => &node.attrs,)+
                        Self::Verbatim(_) | _ => &[],
                    }
                }
            }
        )+
    };
}

impl_attrs!(
    Item => [Const, Enum, ExternCrate, Fn, ForeignMod, Impl, Macro, Mod, Static, Struct, Trait, TraitAlias, Type, Union, Use],
    syn::Expr => [Array, Assign, Async, Await, Binary, Block, Break, Call, Cast, Closure, Const, Continue, Field, ForLoop, Group, If, Index, Infer, Let, Lit, Loop, Macro, Match, MethodCall, Paren, Path, Range, RawAddr, Reference, Repeat, Return, Struct, Try, TryBlock, Tuple, Unary, Unsafe, While, Yield],
    syn::ImplItem => [Const, Fn, Macro, Type],
    syn::TraitItem => [Const, Fn, Macro, Type],
    syn::ForeignItem => [Fn, Macro, Static, Type],
    syn::Pat => [Const, Ident, Lit, Macro, Or, Paren, Path, Range, Reference, Rest, Slice, Struct, Tuple, TupleStruct, Type, Wild],
);

pub(crate) fn node_is_production(node: &impl Attributes) -> bool {
    production(node.attrs())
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
        UseTree::Path(p) => {
            prefix.push(name(&p.ident));
            imports(&p.tree, prefix, found);
            prefix.pop();
        }
        UseTree::Group(g) => g.items.iter().for_each(|b| imports(b, prefix, found)),
        UseTree::Name(i) if i.ident == "self" => {
            if let Some(last) = prefix.last() {
                found(prefix, last);
            }
        }
        UseTree::Name(i) => {
            let item = name(&i.ident);
            prefix.push(item.clone());
            found(prefix, &item);
            prefix.pop();
        }
        UseTree::Rename(i) => {
            let push = i.ident != "self";
            if push {
                prefix.push(name(&i.ident));
            }
            found(prefix, &name(&i.rename));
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
    (!parts.any(|p| matches!(p.to_str(), Some("tests" | "benches" | "examples")))).then_some(krate)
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
            .filter(|(p, _)| source_crate(p).is_some())
            .map(|(p, s)| {
                let mut children = resolve_module_declarations(p, &s.mod_tree, true);
                for c in &mut children {
                    for cand in &mut c.candidates {
                        *cand = normalize(cand);
                    }
                }
                (p.as_path(), children)
            })
            .collect();
        let declared: BTreeSet<_> = nodes
            .iter()
            .flat_map(|(p, edges)| {
                edges
                    .iter()
                    .flat_map(|e| &e.candidates)
                    .filter(move |c| source_crate(p) == source_crate(c))
            })
            .map(PathBuf::as_path)
            .collect();
        let roots = nodes
            .keys()
            .copied()
            .filter(|p| !declared.contains(*p) || is_crate_root(p))
            .collect();
        Self {
            summaries,
            nodes,
            roots,
            production_files: OnceLock::new(),
        }
    }

    pub(crate) fn file(&self, path: &Path) -> Option<&'a crate::ci::cache::FileScanSummary> {
        self.summaries.get(path).filter(|s| s.facts.production)
    }

    pub(crate) fn reachable_from_crates(
        &self,
        replacements: &BTreeMap<PathBuf, Option<Vec<ModDecl>>>,
    ) -> BTreeSet<PathBuf> {
        let mut pending: Vec<_> = self
            .nodes
            .keys()
            .copied()
            .chain(replacements.keys().map(PathBuf::as_path))
            .filter(|p| is_crate_root(p))
            .map(Path::to_owned)
            .collect();
        let mut reached = BTreeSet::new();
        while let Some(path) = pending.pop() {
            if reached.contains(&path) {
                continue;
            }
            let edges = if let Some(replacement) = replacements.get(&path) {
                replacement.as_ref()
            } else {
                self.nodes
                    .get(path.as_path())
                    .filter(|_| self.file(&path).is_some())
            };
            let Some(edges) = edges else { continue };
            let krate = source_crate(&path);
            for edge in edges.iter().filter(|e| !e.test_only) {
                pending.extend(
                    edge.candidates
                        .iter()
                        .map(|p| normalize(p))
                        .filter(|p| source_crate(p) == krate),
                );
            }
            reached.insert(path);
        }
        reached
    }

    pub(crate) fn library_paths(&self) -> BTreeMap<&'a Path, BTreeSet<String>> {
        let mut pending = self
            .nodes
            .keys()
            .copied()
            .filter_map(|path| {
                let krate = source_crate(path)?;
                (is_crate_root(path) && path.ends_with("src/lib.rs"))
                    .then(|| (path, krate.replace('-', "_")))
            })
            .collect::<Vec<_>>();
        let mut modules = BTreeMap::<_, BTreeSet<_>>::new();
        while let Some((path, module)) = pending.pop() {
            if self.file(path).is_none() {
                continue;
            }
            let paths = modules.entry(path).or_default();
            if !paths.insert(module.clone()) || paths.len() > 1 {
                continue;
            }
            let Some(edges) = self.nodes.get(path) else {
                continue;
            };
            for edge in edges.iter().filter(|e| !e.test_only) {
                let mut candidates = edge.candidates.iter().filter_map(|p| {
                    let (&candidate, _) = self.nodes.get_key_value(p.as_path())?;
                    (source_crate(candidate) == source_crate(path)).then_some(candidate)
                });
                if let (Some(next), None) = (candidates.next(), candidates.next()) {
                    let mut child = module.clone();
                    for part in edge.modules.iter().rev() {
                        child.push_str("::");
                        child.push_str(part);
                    }
                    pending.push((next, child));
                }
            }
        }
        modules
    }

    pub(crate) fn production_files(&self) -> &BTreeMap<&'a Path, bool> {
        self.production_files.get_or_init(|| {
            let key = |p: &Path| self.nodes.get_key_value(p).map(|(&p, _)| p);
            let mut pending: Vec<_> = self
                .roots
                .iter()
                .filter_map(|p| Some((key(p)?, false)))
                .collect();
            let mut visited = BTreeMap::new();
            while let Some((path, parent_money)) = pending.pop() {
                if self.file(path).is_none() {
                    continue;
                }
                let scoped = parent_money || crate::ast_guards::monetary(&path.to_string_lossy());
                if visited.get(path).is_some_and(|&seen| seen || !scoped) {
                    continue;
                }
                let krate = source_crate(path);
                if let Some(edges) = self.nodes.get(path) {
                    for edge in edges.iter().filter(|e| !e.test_only) {
                        let scoped =
                            scoped || edge.modules.iter().any(|m| crate::ast_guards::monetary(m));
                        pending.extend(
                            edge.candidates
                                .iter()
                                .filter(|c| source_crate(c) == krate)
                                .filter_map(|c| Some((key(c)?, scoped))),
                        );
                    }
                }
                visited.insert(path, scoped);
            }
            visited
        })
    }
}
