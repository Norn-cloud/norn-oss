//! Finds domain enum variants with no production references.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use proc_macro2::{Spacing, TokenStream, TokenTree};
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Attribute, Item, Meta, Token};

use crate::Violation;
use crate::production_ast::{imports, name, production, production_members, production_node};
use crate::violation;

pub(crate) const GUARD: &str = "dead-enum-variants";
pub(crate) const BASELINE: &str = "crates/norn-skeleton-guard/dead-variant-baseline.json";
const DOMAIN: [&str; 3] = ["norn-kernel", "norn-cell", "norn-cell-do"];

type Definition = (String, String);

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(crate) struct FileVariants {
    pub(crate) defined: Vec<(Definition, usize)>,
    referenced: BTreeSet<Box<str>>,
}

#[derive(Default)]
pub(crate) struct Variants {
    defined: BTreeMap<(String, String, String), String>,
}

pub(crate) fn summarize(krate: &str, syntax: &syn::File) -> FileVariants {
    let mut variants = FileVariants::default();
    Scan {
        krate,
        variants: &mut variants,
        scopes: Vec::new(),
        self_type: None,
    }
    .visit_file(syntax);
    variants
}

impl Variants {
    pub(crate) fn add_definitions(&mut self, krate: &str, file: &Path, facts: &FileVariants) {
        for ((enm, variant), line) in &facts.defined {
            self.defined
                .entry((krate.to_owned(), enm.clone(), variant.clone()))
                .or_insert_with(|| format!("{}:{line}", file.display()));
        }
    }

    pub(crate) fn check<'a>(
        self,
        baseline: &BTreeSet<String>,
        files: impl Iterator<Item = &'a FileVariants>,
    ) -> Vec<Violation> {
        let names: BTreeSet<_> = self
            .defined
            .keys()
            .map(|(_, enm, variant)| (enm.as_str(), variant.as_str()))
            .collect();
        let referenced: BTreeSet<_> = files
            .flat_map(|file| &file.referenced)
            .filter_map(|reference| {
                let (owner, suffix) = reference.split_once(':')?;
                let (enm, variant) = suffix.split_once(':')?;
                Some(((!owner.is_empty()).then_some(owner), enm, variant))
            })
            .filter(|&(_, enm, variant)| names.contains(&(enm, variant)))
            .collect();
        let mut findings = Vec::new();
        let mut unseen = BTreeSet::new();
        for ((krate, enm, variant), location) in self.defined {
            if referenced.contains(&(None, enm.as_str(), variant.as_str()))
                || referenced.contains(&(Some(krate.as_str()), enm.as_str(), variant.as_str()))
            {
                continue;
            }
            let key = format!("{krate}::{enm}::{variant}");
            if !baseline.contains(&key) {
                findings.push(violation(
                    "dead-enum-variant",
                    format!("{key} has no production reference ({location})"),
                ));
            }
            unseen.insert(key);
        }
        findings.extend(baseline.difference(&unseen).map(|key| {
            violation(
                "dead-variant-baseline-stale",
                format!("{key}: remove the entry from the dead variant baseline"),
            )
        }));
        findings
    }
}

fn has_attribute(attrs: &[Attribute], attr: &str, predicate: impl Fn(&syn::Path) -> bool) -> bool {
    attrs.iter().any(|entry| {
        entry.path().is_ident(attr)
            && entry
                .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .is_ok_and(|args| args.iter().any(|meta| predicate(meta.path())))
    })
}

fn is_domain_enum(krate: &str, item: &syn::ItemEnum) -> bool {
    let name = item.ident.to_string();
    DOMAIN.contains(&krate)
        && !name.ends_with("Error")
        && !name.ends_with("Err")
        && !has_attribute(&item.attrs, "doc", |path| path.is_ident("hidden"))
        && !has_attribute(&item.attrs, "derive", |path| {
            path.segments
                .last()
                .is_some_and(|segment| segment.ident == "Error")
        })
}

#[derive(Default)]
struct Scope {
    imports: BTreeMap<String, Vec<String>>,
    globs: Vec<Vec<String>>,
}

impl Scope {
    fn new<'a>(items: impl Iterator<Item = &'a Item>) -> Self {
        let mut scope = Self::default();
        for item in items {
            if let Item::Use(item) = item
                && production(&item.attrs)
            {
                imports(&item.tree, &mut Vec::new(), &mut |path, alias| {
                    if alias == "*" {
                        if let Some((_, prefix)) = path.split_last() {
                            scope.globs.push(prefix.to_vec());
                        }
                    } else {
                        scope.imports.insert(alias.to_owned(), path.to_vec());
                    }
                });
            }
        }
        scope
    }
}

struct Scan<'a> {
    krate: &'a str,
    variants: &'a mut FileVariants,
    scopes: Vec<Scope>,
    self_type: Option<Vec<String>>,
}

fn path_segments(path: &syn::Path) -> Vec<String> {
    path.segments
        .iter()
        .map(|segment| name(&segment.ident))
        .collect()
}

impl Scan<'_> {
    fn scoped(&mut self, scope: Scope, visit: impl FnOnce(&mut Self)) {
        self.scopes.push(scope);
        visit(self);
        self.scopes.pop();
    }

    fn qualified_owner<'a>(&'a self, path: &'a [String]) -> Option<&'a str> {
        let [first, _, ..] = path else { return None };
        match first.as_str() {
            "crate" | "self" | "super" => Some(self.krate),
            "norn_kernel" => Some("norn-kernel"),
            "norn_cell" => Some("norn-cell"),
            "norn_cell_do" => Some("norn-cell-do"),
            name if name.starts_with("norn_") => Some(name),
            _ => None,
        }
    }

    fn resolve(&self, path: &[String]) -> Vec<String> {
        let Some((first, rest)) = path.split_first() else {
            return Vec::new();
        };
        let prefix = if first == "Self" {
            self.self_type.as_ref()
        } else {
            self.scopes
                .iter()
                .rev()
                .find_map(|scope| scope.imports.get(first))
        };
        prefix.map_or_else(
            || path.to_vec(),
            |prefix| prefix.iter().chain(rest).cloned().collect(),
        )
    }

    fn record(&mut self, path: &[String]) {
        if let [owner @ .., enm, variant] = path
            && variant != "*"
        {
            let qualifier = if owner.is_empty() {
                None
            } else {
                self.qualified_owner(path)
            };
            if qualifier.is_none_or(|name| DOMAIN.contains(&name)) {
                let qualifier = qualifier.unwrap_or_default();
                let key = format!("{qualifier}:{enm}:{variant}").into_boxed_str();
                self.variants.referenced.insert(key);
            }
        }
    }

    fn reference(&mut self, path: &[String]) {
        let resolved = self.resolve(path);
        self.record(&resolved);
        if let [variant] = path
            && self.scopes.iter().any(|scope| !scope.globs.is_empty())
        {
            let names: Vec<_> = self
                .scopes
                .iter()
                .flat_map(|scope| &scope.globs)
                .map(|glob| {
                    let mut glob = self.resolve(glob);
                    glob.push(variant.clone());
                    glob
                })
                .collect();
            for name in names {
                self.record(&name);
            }
        }
    }

    fn tokens(&mut self, tokens: TokenStream) {
        let mut tokens = tokens.into_iter().peekable();
        while let Some(token) = tokens.next() {
            match token {
                TokenTree::Group(group) => self.tokens(group.stream()),
                TokenTree::Ident(ident) => {
                    let mut path = vec![name(&ident)];
                    while tokens.next_if(|token| matches!(token, TokenTree::Punct(p) if p.as_char() == ':' && p.spacing() == Spacing::Joint)).is_some()
                        && tokens.next_if(|token| matches!(token, TokenTree::Punct(p) if p.as_char() == ':')).is_some()
                    {
                        let Some(TokenTree::Ident(ident)) = tokens.next_if(|token| matches!(token, TokenTree::Ident(_))) else { break };
                        path.push(name(&ident));
                    }
                    self.reference(&path);
                }
                TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for Scan<'_> {
    production_members!();
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);

    fn visit_file(&mut self, node: &'ast syn::File) {
        self.scoped(Scope::new(node.items.iter()), |this| {
            visit::visit_file(this, node);
        });
    }

    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        if let Some((_, items)) = &node.content {
            let outer = std::mem::take(&mut self.scopes);
            self.scoped(Scope::new(items.iter()), |this| {
                visit::visit_item_mod(this, node);
            });
            self.scopes = outer;
        }
    }

    fn visit_block(&mut self, node: &'ast syn::Block) {
        let items = node.stmts.iter().filter_map(|stmt| {
            if let syn::Stmt::Item(item) = stmt {
                Some(item)
            } else {
                None
            }
        });
        self.scoped(Scope::new(items), |this| visit::visit_block(this, node));
    }

    fn visit_item_enum(&mut self, node: &'ast syn::ItemEnum) {
        if is_domain_enum(self.krate, node) {
            for variant in node
                .variants
                .iter()
                .filter(|variant| production(&variant.attrs))
            {
                let key = (name(&node.ident), name(&variant.ident));
                self.variants
                    .defined
                    .push((key, variant.ident.span().start().line));
            }
        }
    }

    fn visit_item_impl(&mut self, node: &'ast syn::ItemImpl) {
        let owner = if let syn::Type::Path(ty) = node.self_ty.as_ref()
            && ty.qself.is_none()
        {
            Some(self.resolve(&path_segments(&ty.path)))
        } else {
            None
        };
        let outer = std::mem::replace(&mut self.self_type, owner);
        visit::visit_item_impl(self, node);
        self.self_type = outer;
    }

    fn visit_item_use(&mut self, node: &'ast syn::ItemUse) {
        imports(&node.tree, &mut Vec::new(), &mut |path, _| {
            self.reference(path);
        });
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        self.reference(&path_segments(path));
        visit::visit_path(self, path);
    }

    fn visit_pat_ident(&mut self, node: &'ast syn::PatIdent) {
        self.reference(&[name(&node.ident)]);
        visit::visit_pat_ident(self, node);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.tokens(mac.tokens.clone());
    }
}
