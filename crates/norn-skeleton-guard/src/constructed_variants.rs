//! Enforces that every variant of production status/proof/verdict/grade enums
//! (`*Status`, `*Verdict`, `*Grade`, `*Proof`) in core/checker/CLI/API crates
//! is actually constructed in non-test production code (not merely matched or
//! built in `#[cfg(test)]`).

use std::collections::{BTreeMap, BTreeSet};

use proc_macro2::{Spacing, TokenStream, TokenTree};
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Attribute, Item, Meta, Token};

use crate::Violation;
use crate::production_ast::{
    ModuleGraph, imports, name, production, production_members, production_node, source_crate,
};
use crate::violation;

pub(crate) const GUARD: &str = "production-constructed-variants";

const TARGET_CRATES: [&str; 7] = [
    "norn-checker",
    "norn-checker-wasm",
    "norn-cli",
    "norn-api",
    "norn-kernel",
    "norn-cell",
    "norn-cell-do",
];

const SUFFIXES: [&str; 4] = ["Status", "Verdict", "Grade", "Proof"];

type Definition = (String, String);

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(crate) struct FileConstructed {
    pub(crate) defined: Vec<(Definition, usize)>,
    pub(crate) constructed: BTreeSet<Box<str>>,
}

pub(crate) fn summarize(krate: &str, syntax: &syn::File) -> FileConstructed {
    let mut facts = FileConstructed::default();
    Scan {
        krate,
        facts: &mut facts,
        scopes: Vec::new(),
        self_type: None,
    }
    .visit_file(syntax);
    facts
}

pub(crate) fn check(graph: &ModuleGraph<'_>) -> Vec<Violation> {
    let files = graph.production_files();
    let mut defined: BTreeMap<(String, String, String), String> = BTreeMap::new();
    for file in files.keys() {
        let Some(krate) = source_crate(file) else {
            continue;
        };
        let Some(summary) = graph.file(file) else {
            continue;
        };
        for ((enm, variant), line) in &summary.facts.constructed_variants.defined {
            defined
                .entry((krate.to_owned(), enm.clone(), variant.clone()))
                .or_insert_with(|| format!("{}:{line}", file.display()));
        }
    }
    let names: BTreeSet<(&str, &str)> = defined
        .keys()
        .map(|(_, enm, variant)| (enm.as_str(), variant.as_str()))
        .collect();
    let constructed: BTreeSet<(Option<&str>, &str, &str)> = files
        .keys()
        .filter_map(|file| graph.file(file))
        .flat_map(|summary| &summary.facts.constructed_variants.constructed)
        .filter_map(|entry| {
            let (owner, suffix) = entry.split_once(':')?;
            let (enm, variant) = suffix.split_once(':')?;
            Some(((!owner.is_empty()).then_some(owner), enm, variant))
        })
        .filter(|&(_, enm, variant)| names.contains(&(enm, variant)))
        .collect();

    let mut findings = Vec::new();
    for ((krate, enm, variant), location) in defined {
        if constructed.contains(&(None, enm.as_str(), variant.as_str()))
            || constructed.contains(&(Some(krate.as_str()), enm.as_str(), variant.as_str()))
        {
            continue;
        }
        findings.push(violation(
            GUARD,
            format!(
                "{krate}::{enm}::{variant} is never constructed in production code ({location})"
            ),
        ));
    }
    findings
}

fn has_attribute(attrs: &[Attribute], attr: &str, predicate: impl Fn(&syn::Path) -> bool) -> bool {
    attrs.iter().any(|entry| {
        entry.path().is_ident(attr)
            && entry
                .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .is_ok_and(|args| args.iter().any(|meta| predicate(meta.path())))
    })
}

fn is_target_enum(krate: &str, item: &syn::ItemEnum) -> bool {
    let ident = item.ident.to_string();
    TARGET_CRATES.contains(&krate)
        && SUFFIXES.iter().any(|suffix| ident.ends_with(suffix))
        && !ident.ends_with("Error")
        && !ident.ends_with("Err")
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
    facts: &'a mut FileConstructed,
    scopes: Vec<Scope>,
    self_type: Option<Vec<String>>,
}

fn path_segments(path: &syn::Path) -> Vec<String> {
    path.segments
        .iter()
        .map(|segment| name(&segment.ident))
        .collect()
}

fn crate_from_ident(ident: &str) -> Option<&'static str> {
    match ident {
        "norn_checker" => Some("norn-checker"),
        "norn_checker_wasm" => Some("norn-checker-wasm"),
        "norn_cli" => Some("norn-cli"),
        "norn_api" => Some("norn-api"),
        "norn_kernel" => Some("norn-kernel"),
        "norn_cell" => Some("norn-cell"),
        "norn_cell_do" => Some("norn-cell-do"),
        _ => None,
    }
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
            other => {
                crate_from_ident(other).or_else(|| other.starts_with("norn_").then_some(other))
            }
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
            && variant.chars().next().is_some_and(char::is_uppercase)
        {
            let qualifier = if owner.is_empty() {
                None
            } else {
                self.qualified_owner(path)
            };
            if qualifier.is_none_or(|owner| TARGET_CRATES.contains(&owner)) {
                let qualifier = qualifier.unwrap_or_default();
                let key = format!("{qualifier}:{enm}:{variant}").into_boxed_str();
                self.facts.constructed.insert(key);
            }
        }
    }

    fn record_expr(&mut self, path: &[String]) {
        let resolved = self.resolve(path);
        self.record(&resolved);
        if let [variant] = path
            && variant.chars().next().is_some_and(char::is_uppercase)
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

    fn scan_macro_tokens(&mut self, tokens: TokenStream) {
        let mut iter = tokens.into_iter().peekable();
        while let Some(token) = iter.next() {
            match token {
                TokenTree::Group(group) => self.scan_macro_tokens(group.stream()),
                TokenTree::Ident(ident) => {
                    let mut path = vec![name(&ident)];
                    while iter
                        .next_if(|token| {
                            matches!(
                                token,
                                TokenTree::Punct(p)
                                    if p.as_char() == ':' && p.spacing() == Spacing::Joint
                            )
                        })
                        .is_some()
                        && iter
                            .next_if(
                                |token| matches!(token, TokenTree::Punct(p) if p.as_char() == ':'),
                            )
                            .is_some()
                    {
                        let Some(TokenTree::Ident(next)) =
                            iter.next_if(|token| matches!(token, TokenTree::Ident(_)))
                        else {
                            break;
                        };
                        path.push(name(&next));
                    }
                    self.record_expr(&path);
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
        if is_target_enum(self.krate, node) {
            for variant in node
                .variants
                .iter()
                .filter(|variant| production(&variant.attrs))
            {
                let key = (name(&node.ident), name(&variant.ident));
                self.facts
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

    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        if node.qself.is_none() {
            self.record_expr(&path_segments(&node.path));
        }
        visit::visit_expr_path(self, node);
    }

    fn visit_expr_struct(&mut self, node: &'ast syn::ExprStruct) {
        if node.qself.is_none() {
            self.record_expr(&path_segments(&node.path));
        }
        visit::visit_expr_struct(self, node);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let is_matches = mac
            .path
            .segments
            .last()
            .is_some_and(|seg| seg.ident == "matches");
        if !is_matches {
            self.scan_macro_tokens(mac.tokens.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{Database, HealthCheck, Hegel, Settings, generators as gs};

    #[test]
    fn constructed_variants_distinguishes_construction_from_match() {
        Hegel::new(|tc| {
            let f = tc.draw(gs::vecs(gs::booleans()).min_size(2).max_size(2));
            let sfx = tc.draw(gs::integers::<usize>().max_value(SUFFIXES.len()));
            let stem = tc.draw(gs::from_regex("[a-z]{1,4}"));
            let vars = tc.draw(gs::btree_sets(gs::from_regex("[a-z]{1,4}")).min_size(1).max_size(3));
            let krate = if f[0] { "norn-checker" } else { "norn-ir" };
            let enm = format!("E{stem}{}", SUFFIXES.get(sfx).copied().unwrap_or("Error"));
            let (mut decls, mut prod, mut tst, mut want) =
                (Vec::new(), Vec::new(), Vec::new(), BTreeSet::new());
            for v in vars {
                let (var, m) = (format!("V{v}"), tc.draw(gs::integers::<u8>().max_value(3)));
                decls.push(var.clone());
                match m {
                    1 => prod.push(format!("let _ = matches!(x, {enm}::{var});")),
                    2 => tst.push(format!("let _ = {enm}::{var};")),
                    3 => prod.push(format!("let _ = {enm}::{var};")),
                    _ => {}
                }
                if f[0] && sfx < SUFFIXES.len() && !f[1] && m != 3 {
                    want.insert(var);
                }
            }
            let attr = if f[1] { "#[doc(hidden)] " } else { "" };
            let src = format!(
                "{attr}pub enum {enm} {{ {} }} fn f(x: {enm}) {{ {} }} #[cfg(test)] fn t() {{ {} }}",
                decls.join(", "),
                prod.join(" "),
                tst.join(" ")
            );
            let facts = summarize(krate, &syn::parse_file(&src).expect("parse"));
            let missing: BTreeSet<_> = facts
                .defined
                .iter()
                .filter(|((e, v), _)| {
                    !facts.constructed.contains(format!(":{e}:{v}").as_str())
                        && !facts.constructed.contains(format!("{krate}:{e}:{v}").as_str())
                })
                .map(|((_, v), _)| v.clone())
                .collect();
            assert_eq!(missing, want);
        })
        .settings(
            Settings::new()
                .test_cases(16)
                .database(Database::Disabled)
                .suppress_health_check([HealthCheck::TooSlow]),
        )
        .run();
    }
}
