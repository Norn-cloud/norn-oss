use std::collections::{BTreeMap, BTreeSet};

use proc_macro2::{TokenStream, TokenTree};
use syn::visit::{self, Visit};

use super::{Facts, Read, Target, data_file};

const READ_CALLS: [&str; 8] = [
    "read_to_string",
    "read",
    "read_bytes",
    "open",
    "source",
    "manifest",
    "load",
    "from_path",
];
const READ_MACROS: [&str; 2] = ["include_str", "include_bytes"];

fn token_literals(tokens: TokenStream, out: &mut Vec<Target>) {
    for token in tokens {
        match token {
            TokenTree::Group(group) => token_literals(group.stream(), out),
            TokenTree::Literal(literal) => {
                if let Ok(syn::Lit::Str(text)) = syn::parse_str::<syn::Lit>(&literal.to_string()) {
                    let value = text.value();
                    if data_file(&value) {
                        out.push(Target::Literal(value));
                    }
                }
            }
            TokenTree::Ident(ident) => out.push(Target::Name(vec![ident.to_string()])),
            TokenTree::Punct(_) => {}
        }
    }
}

struct Targets<'a> {
    found: Vec<Target>,
    imports: &'a BTreeMap<String, Vec<String>>,
}

impl Visit<'_> for Targets<'_> {
    fn visit_lit_str(&mut self, lit: &syn::LitStr) {
        let value = lit.value();
        if data_file(&value) {
            self.found.push(Target::Literal(value));
        }
    }

    fn visit_expr_path(&mut self, expr: &syn::ExprPath) {
        let segments: Vec<String> = expr
            .path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();
        let resolved = match segments.as_slice() {
            [name] => self.imports.get(name).cloned().unwrap_or(segments),
            _ => segments,
        };
        self.found.push(Target::Name(resolved));
    }

    fn visit_macro(&mut self, mac: &syn::Macro) {
        token_literals(mac.tokens.clone(), &mut self.found);
    }
}

fn last(path: &syn::Path) -> Option<String> {
    path.segments
        .last()
        .map(|segment| segment.ident.to_string())
}

struct Scan<'a> {
    imports: &'a BTreeMap<String, Vec<String>>,
    consts: &'a BTreeMap<String, Vec<Target>>,
    bindings: BTreeMap<String, Vec<Target>>,
    pending: Vec<(usize, Vec<Target>)>,
    reads: Vec<Read>,
}

impl Scan<'_> {
    fn targets(&self, node: impl FnOnce(&mut Targets<'_>)) -> Vec<Target> {
        let mut targets = Targets {
            found: Vec::new(),
            imports: self.imports,
        };
        node(&mut targets);
        targets.found
    }

    fn bind(&mut self, pat: &syn::Pat, targets: Vec<Target>) {
        if let syn::Pat::Ident(ident) = pat {
            self.bindings
                .entry(ident.ident.to_string())
                .or_default()
                .extend(targets);
        } else if let syn::Pat::Type(typed) = pat {
            self.bind(&typed.pat, targets);
        } else if let syn::Pat::Reference(reference) = pat {
            self.bind(&reference.pat, targets);
        }
    }

    fn scoped(&mut self, body: impl FnOnce(&mut Self)) {
        let bindings = std::mem::take(&mut self.bindings);
        let pending = std::mem::take(&mut self.pending);
        body(self);
        for (line, targets) in std::mem::replace(&mut self.pending, pending) {
            for target in resolve(&targets, &self.bindings, self.consts) {
                self.reads.push(Read { line, target });
            }
        }
        self.bindings = bindings;
    }
}

fn expand(
    name: &str,
    bindings: &BTreeMap<String, Vec<Target>>,
    consts: &BTreeMap<String, Vec<Target>>,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<Target>,
) {
    if !seen.insert(name.to_owned()) {
        return;
    }
    let Some(targets) = bindings.get(name).or_else(|| consts.get(name)) else {
        return;
    };
    for target in targets {
        match target {
            Target::Name(path) if path.len() == 1 => {
                if let Some(next) = path.first() {
                    expand(next, bindings, consts, seen, out);
                }
            }
            Target::Literal(_) | Target::Name(_) => out.push(target.clone()),
        }
    }
}

fn resolve(
    targets: &[Target],
    bindings: &BTreeMap<String, Vec<Target>>,
    consts: &BTreeMap<String, Vec<Target>>,
) -> Vec<Target> {
    let mut out = Vec::new();
    for target in targets {
        match target {
            Target::Name(path) if path.len() == 1 => {
                if let Some(name) = path.first() {
                    expand(name, bindings, consts, &mut BTreeSet::new(), &mut out);
                }
            }
            Target::Name(path)
                if matches!(path.first().map(String::as_str), Some("Self" | "self")) => {}
            Target::Literal(_) | Target::Name(_) => out.push(target.clone()),
        }
    }
    out.sort();
    out.dedup();
    out
}

impl Visit<'_> for Scan<'_> {
    fn visit_item_fn(&mut self, item: &syn::ItemFn) {
        self.scoped(|scan| visit::visit_item_fn(scan, item));
    }

    fn visit_impl_item_fn(&mut self, item: &syn::ImplItemFn) {
        self.scoped(|scan| visit::visit_impl_item_fn(scan, item));
    }

    fn visit_trait_item_fn(&mut self, item: &syn::TraitItemFn) {
        self.scoped(|scan| visit::visit_trait_item_fn(scan, item));
    }

    fn visit_local(&mut self, local: &syn::Local) {
        if let Some(init) = &local.init {
            let targets = self.targets(|t| t.visit_expr(&init.expr));
            self.bind(&local.pat, targets);
        }
        visit::visit_local(self, local);
    }

    fn visit_expr_for_loop(&mut self, expr: &syn::ExprForLoop) {
        let targets = self.targets(|t| t.visit_expr(&expr.expr));
        self.bind(&expr.pat, targets);
        visit::visit_expr_for_loop(self, expr);
    }

    fn visit_expr_call(&mut self, call: &syn::ExprCall) {
        if let syn::Expr::Path(path) = &*call.func
            && last(&path.path).is_some_and(|name| READ_CALLS.contains(&name.as_str()))
        {
            let targets = self.targets(|t| call.args.iter().for_each(|arg| t.visit_expr(arg)));
            self.pending
                .push((call.paren_token.span.open().start().line, targets));
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, call: &syn::ExprMethodCall) {
        if READ_CALLS.contains(&call.method.to_string().as_str()) {
            let targets = self.targets(|t| call.args.iter().for_each(|arg| t.visit_expr(arg)));
            self.pending
                .push((call.method.span().start().line, targets));
        }
        visit::visit_expr_method_call(self, call);
    }

    fn visit_macro(&mut self, mac: &syn::Macro) {
        if last(&mac.path).is_some_and(|name| READ_MACROS.contains(&name.as_str())) {
            let mut targets = Vec::new();
            token_literals(mac.tokens.clone(), &mut targets);
            self.pending
                .push((mac.bang_token.span.start().line, targets));
        } else if let Ok(exprs) = mac.parse_body_with(
            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
        ) {
            exprs.iter().for_each(|expr| self.visit_expr(expr));
        }
    }
}

fn imports(tree: &syn::UseTree, prefix: &mut Vec<String>, out: &mut BTreeMap<String, Vec<String>>) {
    match tree {
        syn::UseTree::Path(path) => {
            prefix.push(path.ident.to_string());
            imports(&path.tree, prefix, out);
            prefix.pop();
        }
        syn::UseTree::Name(name) => {
            let mut full = prefix.clone();
            full.push(name.ident.to_string());
            out.insert(name.ident.to_string(), full);
        }
        syn::UseTree::Rename(rename) => {
            let mut full = prefix.clone();
            full.push(rename.ident.to_string());
            out.insert(rename.rename.to_string(), full);
        }
        syn::UseTree::Group(group) => group
            .items
            .iter()
            .for_each(|item| imports(item, prefix, out)),
        syn::UseTree::Glob(_) => {}
    }
}

struct Items<'a> {
    imports: &'a mut BTreeMap<String, Vec<String>>,
    consts: BTreeMap<String, Vec<Target>>,
}

impl Visit<'_> for Items<'_> {
    fn visit_item_use(&mut self, item: &syn::ItemUse) {
        imports(&item.tree, &mut Vec::new(), self.imports);
    }

    fn visit_item_const(&mut self, item: &syn::ItemConst) {
        let mut targets = Targets {
            found: Vec::new(),
            imports: &BTreeMap::new(),
        };
        targets.visit_expr(&item.expr);
        self.consts.insert(item.ident.to_string(), targets.found);
        visit::visit_item_const(self, item);
    }

    fn visit_item_static(&mut self, item: &syn::ItemStatic) {
        let mut targets = Targets {
            found: Vec::new(),
            imports: &BTreeMap::new(),
        };
        targets.visit_expr(&item.expr);
        self.consts.insert(item.ident.to_string(), targets.found);
        visit::visit_item_static(self, item);
    }
}

pub(super) fn scan(text: &str) -> Facts {
    let file = match syn::parse_file(text) {
        Ok(file) => file,
        Err(err) => return Facts::failed(err.to_string()),
    };
    let mut imported = BTreeMap::new();
    let mut items = Items {
        imports: &mut imported,
        consts: BTreeMap::new(),
    };
    items.visit_file(&file);
    let consts = items.consts;
    let mut scan = Scan {
        imports: &imported,
        consts: &consts,
        bindings: BTreeMap::new(),
        pending: Vec::new(),
        reads: Vec::new(),
    };
    scan.scoped(|scan| scan.visit_file(&file));
    let exported = consts
        .keys()
        .filter_map(|name| {
            let values: Vec<String> = resolve(
                &[Target::Name(vec![name.clone()])],
                &BTreeMap::new(),
                &consts,
            )
            .into_iter()
            .filter_map(|target| match target {
                Target::Literal(value) => Some(value),
                Target::Name(_) => None,
            })
            .collect();
            (!values.is_empty()).then(|| (name.clone(), values))
        })
        .collect();
    Facts {
        reads: scan.reads,
        consts: exported,
        ..Facts::default()
    }
}
