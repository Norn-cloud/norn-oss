use std::path::Path;

use syn::visit::{self, Visit};

use crate::production_ast::{
    ModuleGraph, name, parse_cfg_attr_metas, production, production_members, production_node,
    source_crate,
};
use crate::workspace_policy::read;
use crate::{Violation, violation};

use super::{CONTRACTS, Contracts};

mod wiring;

struct Caller<'a> {
    guard: &'a str,
    site: usize,
    function: &'a str,
    context: Vec<String>,
    active: bool,
    linked: bool,
}

impl<'ast> Visit<'ast> for Caller<'_> {
    production_members!();
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if item.content.is_some() {
            self.context.push(name(&item.ident));
            visit::visit_item_mod(self, item);
            self.context.pop();
        }
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let owner = if let syn::Type::Path(path) = item.self_ty.as_ref() {
            path.path.segments.last().map_or_default(|s| name(&s.ident))
        } else {
            String::new()
        };
        let owner = match &item.trait_ {
            Some((_, path, _)) => format!(
                "{owner}@{}",
                path.segments
                    .iter()
                    .map(|s| name(&s.ident))
                    .collect::<Vec<_>>()
                    .join("::")
            ),
            None => owner,
        };
        self.context.push(owner);
        visit::visit_item_impl(self, item);
        self.context.pop();
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        self.context.push(name(&item.ident));
        visit::visit_item_trait(self, item);
        self.context.pop();
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        self.check_block(&f.sig, &f.block);
    }

    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        self.check_block(&f.sig, &f.block);
    }

    fn visit_trait_item_fn(&mut self, f: &'ast syn::TraitItemFn) {
        if let Some(block) = &f.default {
            let span = block.brace_token.span;
            let identity = self
                .context
                .iter()
                .cloned()
                .chain([name(&f.sig.ident)])
                .collect::<Vec<_>>()
                .join("::");
            let active = identity == self.function
                && (span.open().start().line..=span.close().end().line).contains(&self.site);
            let outer = std::mem::replace(&mut self.active, active);
            self.visit_block(block);
            self.active = outer;
        }
        visit::visit_trait_item_fn(self, f);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if self.active
            && let syn::Expr::Path(p) = call.func.as_ref()
            && p.qself.is_none()
            && p.path
                .segments
                .iter()
                .map(|s| name(&s.ident))
                .eq(self.guard.split("::"))
        {
            self.linked = true;
        }
        visit::visit_expr_call(self, call);
    }
}

impl Caller<'_> {
    fn check_block(&mut self, sig: &syn::Signature, block: &syn::Block) {
        let span = block.brace_token.span;
        let identity = self
            .context
            .iter()
            .cloned()
            .chain([name(&sig.ident)])
            .collect::<Vec<_>>()
            .join("::");
        let active = identity == self.function
            && (span.open().start().line..=span.close().end().line).contains(&self.site);
        let outer = std::mem::replace(&mut self.active, active);
        self.visit_block(block);
        self.active = outer;
    }
}

fn contracted(syntax: &syn::File, symbol: &str) -> bool {
    syntax.items.iter().any(|item| {
        let syn::Item::Fn(f) = item else { return false };
        name(&f.sig.ident) == symbol && production(&f.attrs) && f.attrs.iter().any(|a| {
            let syn::Meta::List(l) = &a.meta else { return false };
            l.path.is_ident("cfg_attr")
                && matches!(l.tokens.clone().into_iter().next(), Some(proc_macro2::TokenTree::Ident(cfg)) if cfg == "verus_keep_ghost")
                && parse_cfg_attr_metas(l).is_ok_and(|metas| metas.iter().any(|m| m.path().is_ident("verus_spec")))
        })
    })
}

fn syntax(root: &Path, path: &str) -> Result<syn::File, String> {
    syn::parse_file(&read(&root.join(path))?).map_err(|e| format!("{path}: {e}"))
}

fn linked(
    root: &Path,
    graph: &ModuleGraph<'_>,
    contracts: &Contracts,
    key: &str,
    binding: &super::contracts::Mediation,
) -> Result<bool, String> {
    let (path, site) = key.split_once("::").ok_or("missing effect source")?;
    let (function, call) = site.split_once(" -> ").ok_or("missing effect target")?;
    let (module, guard) = binding
        .guard
        .strip_prefix("crate::")
        .and_then(|s| s.rsplit_once("::"))
        .ok_or("expected an absolute, crate-local guard path")?;
    let source = Path::new(path);
    let krate = source_crate(source).ok_or("expected production effect source")?;
    let unit = format!("crates/{krate}/src/{}.rs", module.replace("::", "/"));
    if binding.unit != unit
        || !graph.production_files().contains_key(source)
        || !graph.production_files().contains_key(Path::new(&unit))
        || !contracts.layers.get(&binding.layer).is_some_and(|layer| {
            layer.sources.contains(path)
                && layer.laws.contains(&binding.law)
                && layer.units.contains(&unit)
        })
    {
        return Ok(false);
    }
    let file = graph.file(source).ok_or("missing effect source")?;
    let mut matches = file
        .facts
        .effects
        .iter()
        .filter(|e| e.function == function && e.call == call);
    let Some(effect) = matches.next() else {
        return Ok(false);
    };
    if matches.next().is_some() || !contracted(&syntax(root, &unit)?, guard) {
        return Ok(false);
    }
    let source = syntax(root, path)?;
    Ok(site_calls_guard(
        &source,
        &binding.guard,
        function,
        effect.line,
    ))
}

pub(super) fn site_calls_guard(
    source: &syn::File,
    guard: &str,
    function: &str,
    site: usize,
) -> bool {
    let mut caller = Caller {
        function,
        context: Vec::new(),
        guard,
        site,
        active: false,
        linked: false,
    };
    caller.visit_file(source);
    caller.linked
}

pub(super) fn check(
    root: &Path,
    graph: &ModuleGraph<'_>,
    contracts: &Contracts,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    for (key, binding) in &contracts.mediation {
        if !linked(root, graph, contracts, key, binding)? {
            findings.push(violation("invalid-mediation", format!(
                "{CONTRACTS}: {key} must name one production effect and call its contracted guard {}", binding.guard
            )));
        }
    }
    wiring::check(root, findings)?;
    Ok(())
}
