use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use syn::visit::{self, Visit};

use crate::baseline_shrink::{base_blob, git};
use crate::production_ast::{
    ModuleGraph, imports, name, production, production_members, production_node, source_crate,
};
use crate::{Violation, violation};

use super::{CONTRACTS, Contracts};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Effect {
    pub(crate) function: String,
    pub(crate) call: String,
    pub(crate) kind: String,
    pub(crate) line: usize,
}

#[derive(Default)]
struct Scanner {
    aliases: BTreeMap<String, String>,
    context: Vec<String>,
    function: String,
    found: Vec<Effect>,
}

fn class(call: &str) -> Option<&'static str> {
    let tail = call.rsplit("::").next()?;
    match tail {
        "write_all" | "write_vectored" | "sync_all" | "sync_data" | "rename" | "persist" => {
            Some("io")
        }
        "write" | "read" | "read_to_string" | "copy" | "remove_file" if call.contains("fs::") => {
            Some("filesystem")
        }
        "create" | "open" if call.contains("File::") || call.contains("OpenOptions::") => {
            Some("filesystem")
        }
        "execute_batch" | "transaction_with_behavior" | "commit" | "rollback" => {
            Some("transaction")
        }
        "query" | "query_ref" | "query_row" | "query_row_ref" | "query_map" | "query_and_then"
        | "query_optional" | "query_optional_ref" => Some("database-read"),
        "execute" | "execute_ref" => Some("database-write"),
        "send" | "send_to" | "publish" | "broadcast" | "subscribe" | "emit" | "notify" => {
            Some("message")
        }
        "connect" | "bind" | "listen" if call.contains("Tcp") || call.contains("Udp") => {
            Some("transport")
        }
        "to_writer" | "to_writer_pretty" | "serialize_into" => Some("serialization"),
        "to_string" | "to_vec" | "to_string_pretty" | "to_vec_pretty"
            if call.contains("serde_json::") =>
        {
            Some("codec")
        }
        "trace!" | "debug!" | "info!" | "warn!" | "error!" | "println!" | "eprintln!"
        | "print!" | "eprint!" => Some("diagnostic"),
        _ => None,
    }
}

impl Scanner {
    fn record(&mut self, call: String, line: usize) {
        if let Some(kind) = class(&call) {
            self.found.push(Effect {
                function: self.function.clone(),
                call,
                kind: kind.to_owned(),
                line,
            });
        }
    }

    fn path(&mut self, path: &syn::Path, suffix: &str) {
        let Some(first) = path.segments.first() else {
            return;
        };
        let mut call = name(&first.ident);
        if let Some(alias) = self.aliases.get(&call) {
            call.clone_from(alias);
        }
        for item in path.segments.iter().skip(1) {
            call.push_str("::");
            call.push_str(&name(&item.ident));
        }
        call.push_str(suffix);
        self.record(call, first.ident.span().start().line);
    }
}

impl Scanner {
    fn identity(&self, ident: &syn::Ident) -> String {
        self.context
            .iter()
            .cloned()
            .chain([name(ident)])
            .collect::<Vec<_>>()
            .join("::")
    }

    fn impl_owner(item: &syn::ItemImpl) -> String {
        let syn::Type::Path(path) = item.self_ty.as_ref() else {
            return String::new();
        };
        let ty = path.path.segments.last().map_or_default(|s| name(&s.ident));
        match &item.trait_ {
            Some((_, path, _)) => format!(
                "{ty}@{}",
                path.segments
                    .iter()
                    .map(|s| name(&s.ident))
                    .collect::<Vec<_>>()
                    .join("::")
            ),
            None => ty,
        }
    }
}

impl<'ast> Visit<'ast> for Scanner {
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
        let owner = Self::impl_owner(item);
        self.context.push(owner);
        visit::visit_item_impl(self, item);
        self.context.pop();
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        self.context.push(name(&item.ident));
        visit::visit_item_trait(self, item);
        self.context.pop();
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let identity = self.identity(&item.sig.ident);
        let outer = std::mem::replace(&mut self.function, identity);
        visit::visit_item_fn(self, item);
        self.function = outer;
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        let identity = self.identity(&item.sig.ident);
        let outer = std::mem::replace(&mut self.function, identity);
        visit::visit_impl_item_fn(self, item);
        self.function = outer;
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        let identity = self.identity(&item.sig.ident);
        let outer = std::mem::replace(&mut self.function, identity);
        visit::visit_trait_item_fn(self, item);
        self.function = outer;
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        self.record(name(&node.method), node.method.span().start().line);
        visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if let syn::Expr::Path(p) = node.func.as_ref() {
            self.path(&p.path, "");
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        self.path(&node.path, "!");
    }
}

pub(crate) fn effects(path: &Path, file: &syn::File) -> Vec<Effect> {
    if !production(&file.attrs)
        || source_crate(path).is_none_or(|krate| krate == crate::GUARD_CRATE)
    {
        return Vec::new();
    }
    let mut scan = Scanner::default();
    for item in &file.items {
        if let syn::Item::Use(u) = item
            && production(&u.attrs)
        {
            imports(&u.tree, &mut Vec::new(), &mut |parts, alias| {
                scan.aliases.insert(alias.to_owned(), parts.join("::"));
            });
        }
    }
    scan.visit_file(file);
    scan.found
}

pub(super) fn new_calls<'a>(old: &[Effect], current: &'a [Effect]) -> Vec<&'a Effect> {
    let mut remaining = BTreeMap::<(&str, &str), usize>::new();
    for effect in old {
        let n = remaining
            .entry((&effect.function, &effect.call))
            .or_default();
        *n = n.saturating_add(1);
    }
    current
        .iter()
        .filter(|e| {
            let n = remaining.entry((&e.function, &e.call)).or_default();
            if let Some(left) = n.checked_sub(1) {
                *n = left;
                false
            } else {
                true
            }
        })
        .collect()
}

pub(super) fn newly_reachable_paths(
    old: &[crate::production_ast::ModDecl],
    current: &[crate::production_ast::ModDecl],
) -> BTreeSet<std::path::PathBuf> {
    let candidates = |edges: &[crate::production_ast::ModDecl]| {
        edges
            .iter()
            .filter(|edge| !edge.test_only)
            .flat_map(|edge| edge.candidates.iter().cloned())
            .collect::<BTreeSet<_>>()
    };
    candidates(current)
        .difference(&candidates(old))
        .cloned()
        .collect()
}

pub(super) fn active_site(graph: &ModuleGraph<'_>, key: &str) -> bool {
    let Some((path, site)) = key.split_once("::") else {
        return false;
    };
    let Some((function, call)) = site.split_once(" -> ") else {
        return false;
    };
    let source = Path::new(path);
    graph.production_files().contains_key(source)
        && graph.file(source).is_some_and(|file| {
            file.facts
                .effects
                .iter()
                .any(|effect| effect.function == function && effect.call == call)
        })
}

pub(super) fn changed(root: &Path, commit: &str) -> Result<BTreeSet<String>, String> {
    let mut paths = BTreeSet::new();
    for args in [
        &["diff", "--no-renames", "--name-only", "-z", commit, "--"][..],
        &["ls-files", "-z", "--others", "--exclude-standard"],
    ] {
        paths.extend(git(root, args)?.split_terminator('\0').map(str::to_owned));
    }
    Ok(paths)
}

pub(super) fn compare(
    root: &Path,
    commit: &str,
    graph: &ModuleGraph<'_>,
    contracts: &Contracts,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    let changed = changed(root, commit)?;
    let mut newly_reachable = BTreeSet::new();
    for path in &changed {
        let file_path = Path::new(path);
        let Some(current) = graph.summary(file_path) else {
            continue;
        };
        let old_edges = if let Some(old) = base_blob(root, commit, path)? {
            let old_tree = crate::ci::cache::extract_mod_tree(
                &syn::parse_file(&old).map_err(|e| format!("{commit}:{path}: {e}"))?,
            )
            .map_err(|e| format!("{commit}:{path}: {e}"))?;
            crate::ci::cache::resolve_module_declarations(file_path, &old_tree, true)
        } else {
            Vec::new()
        };
        let new_edges =
            crate::ci::cache::resolve_module_declarations(file_path, &current.mod_tree, true);
        newly_reachable.extend(
            newly_reachable_paths(&old_edges, &new_edges)
                .into_iter()
                .filter(|candidate| {
                    graph.production_files().contains_key(candidate.as_path())
                        && !changed.contains(candidate.to_string_lossy().as_ref())
                })
                .map(|candidate| candidate.to_string_lossy().into_owned()),
        );
    }
    for path in changed.iter().chain(&newly_reachable) {
        let file_path = Path::new(&path);
        let Some(current) = graph.file(file_path).filter(|s| {
            !s.facts.effects.is_empty() && graph.production_files().contains_key(file_path)
        }) else {
            continue;
        };
        let old = if changed.contains(path) {
            base_blob(root, commit, path)?
                .map(|s| {
                    syn::parse_file(&s)
                        .map(|file| effects(file_path, &file))
                        .map_err(|e| format!("{commit}:{path}: {e}"))
                })
                .transpose()?
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        for effect in new_calls(&old, &current.facts.effects) {
            let key = format!("{path}::{} -> {}", effect.function, effect.call);
            if !contracts.mediation.contains_key(&key) || !seen.insert(key.clone()) {
                findings.push(violation("unregistered-effect", format!(
                    "{path}:{}: new {} boundary {key} needs a distinct law and proof unit in {CONTRACTS}",
                    effect.line, effect.kind
                )));
            }
        }
    }
    Ok(())
}
