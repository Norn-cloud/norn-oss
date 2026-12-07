//! Declarative Datalog architectural & state-machine laws compiled from `LAWS.toml` via `datafox`.
//!
//! Feeds structured facts extracted from:
//! 1. `crates/*/boundary.toml` + `crates/*/Cargo.toml` (`crate_dep`, `norn_crate`,
//!    `crate_ring`, `non_zero_ring`, `allowed_norn`), and
//! 2. Auto-extracted Rust state-machine enums (`sm_state`, `sm_initial`,
//!    `sm_terminal`, `sm_edge`) from production `crates/*/src/**/*.rs` files
//!
//! into `datafox::InMemoryStorage`, then compiles and evaluates every
//! `[[datalog_law]]` declared in `LAWS.toml`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use datafox::{InMemoryStorage, Value, evaluate, parse_program};
use serde::Deserialize;
use syn::visit::{self, Visit};
use syn::{Expr, Item, Pat, Type};
use walkdir::WalkDir;

use crate::laws::{MANIFEST, Manifest};
use crate::production_ast::{node_is_production, production};
use crate::workspace_policy::read;
use crate::{Violation, violation};

#[derive(Deserialize)]
struct BoundaryManifest {
    name: String,
    ring: String,
    #[serde(default)]
    allowed_norn: Vec<String>,
}

fn direct_deps(manifest: &toml::Value) -> Vec<String> {
    let mut deps = BTreeSet::new();
    for section in ["dependencies", "build-dependencies"] {
        if let Some(table) = manifest.get(section).and_then(toml::Value::as_table) {
            for (key, spec) in table {
                let target = spec
                    .as_table()
                    .and_then(|t| t.get("package"))
                    .and_then(toml::Value::as_str)
                    .unwrap_or(key.as_str());
                deps.insert(target.to_owned());
            }
        }
    }
    deps.into_iter().collect()
}

fn load_crate_facts(root: &Path, storage: &mut InMemoryStorage) -> Result<(), String> {
    let crates_dir = root.join("crates");
    let entries =
        fs::read_dir(&crates_dir).map_err(|err| format!("read {}: {err}", crates_dir.display()))?;

    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("read {}: {err}", crates_dir.display()))?;
        let path = entry.path();
        if path.is_dir()
            && path.join("boundary.toml").is_file()
            && path.join("Cargo.toml").is_file()
        {
            dirs.push(path);
        }
    }
    dirs.sort();

    for dir in dirs {
        let boundary_path = dir.join("boundary.toml");
        let boundary: BoundaryManifest = toml::from_str(&read(&boundary_path)?)
            .map_err(|err| format!("parse {}: {err}", boundary_path.display()))?;
        let cargo_path = dir.join("Cargo.toml");
        let manifest: toml::Value = toml::from_str(&read(&cargo_path)?)
            .map_err(|err| format!("parse {}: {err}", cargo_path.display()))?;

        let name = boundary.name;
        storage.insert("norn_crate", vec![Value::string(name.as_str())]);
        storage.insert(
            "crate_ring",
            vec![
                Value::string(name.as_str()),
                Value::string(boundary.ring.as_str()),
            ],
        );
        if boundary.ring != "Zero" {
            storage.insert("non_zero_ring", vec![Value::string(name.as_str())]);
        }
        for allowed in boundary.allowed_norn {
            storage.insert(
                "allowed_norn",
                vec![
                    Value::string(name.as_str()),
                    Value::string(allowed.as_str()),
                ],
            );
        }
        for dep in direct_deps(&manifest) {
            storage.insert(
                "crate_dep",
                vec![Value::string(name.as_str()), Value::string(dep.as_str())],
            );
        }
    }
    Ok(())
}

fn variant_from_path(
    path: &syn::Path,
    enum_name: &str,
    variants: &BTreeSet<String>,
) -> Option<String> {
    let segs: Vec<_> = path.segments.iter().map(|s| s.ident.to_string()).collect();
    if segs.len() == 2 {
        let owner = segs.first()?;
        let var = segs.get(1)?;
        if (owner == "Self" || owner == enum_name) && variants.contains(var.as_str()) {
            return Some(var.clone());
        }
    }
    None
}

fn collect_pat_variants(
    pat: &Pat,
    enum_name: &str,
    variants: &BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    struct PatCollector<'a> {
        enum_name: &'a str,
        variants: &'a BTreeSet<String>,
        out: &'a mut BTreeSet<String>,
    }
    impl<'ast> Visit<'ast> for PatCollector<'_> {
        fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
            if let Some(v) = variant_from_path(&node.path, self.enum_name, self.variants) {
                self.out.insert(v);
            }
            visit::visit_expr_path(self, node);
        }
        fn visit_pat_struct(&mut self, node: &'ast syn::PatStruct) {
            if let Some(v) = variant_from_path(&node.path, self.enum_name, self.variants) {
                self.out.insert(v);
            }
            visit::visit_pat_struct(self, node);
        }
        fn visit_pat_tuple_struct(&mut self, node: &'ast syn::PatTupleStruct) {
            if let Some(v) = variant_from_path(&node.path, self.enum_name, self.variants) {
                self.out.insert(v);
            }
            visit::visit_pat_tuple_struct(self, node);
        }
    }
    PatCollector {
        enum_name,
        variants,
        out,
    }
    .visit_pat(pat);
}

fn collect_expr_variants(
    expr: &Expr,
    enum_name: &str,
    variants: &BTreeSet<String>,
    fn_variants: &BTreeMap<String, BTreeSet<String>>,
    out: &mut BTreeSet<String>,
) {
    struct ExprCollector<'a> {
        enum_name: &'a str,
        variants: &'a BTreeSet<String>,
        fn_variants: &'a BTreeMap<String, BTreeSet<String>>,
        out: &'a mut BTreeSet<String>,
    }
    impl<'ast> Visit<'ast> for ExprCollector<'_> {
        fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
            if let Some(v) = variant_from_path(&node.path, self.enum_name, self.variants) {
                self.out.insert(v);
            }
            visit::visit_expr_path(self, node);
        }
        fn visit_expr_struct(&mut self, node: &'ast syn::ExprStruct) {
            if let Some(v) = variant_from_path(&node.path, self.enum_name, self.variants) {
                self.out.insert(v);
            }
            visit::visit_expr_struct(self, node);
        }
        fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
            if let Expr::Path(path) = node.func.as_ref()
                && let Some(ident) = path.path.get_ident()
                && let Some(ret) = self.fn_variants.get(&ident.to_string())
            {
                self.out.extend(ret.iter().cloned());
            }
            visit::visit_expr_call(self, node);
        }
    }
    ExprCollector {
        enum_name,
        variants,
        fn_variants,
        out,
    }
    .visit_expr(expr);
}

fn is_return_expr(expr: &Expr) -> bool {
    matches!(expr, Expr::Return(_))
}

fn expr_is_true(expr: &Expr) -> bool {
    matches!(expr, Expr::Lit(lit) if matches!(lit.lit, syn::Lit::Bool(ref b) if b.value))
}

fn impl_type_name(ty: &Type) -> Option<String> {
    if let Type::Path(path) = ty {
        return path.path.segments.last().map(|s| s.ident.to_string());
    }
    None
}

struct EdgeWalker<'a> {
    enum_name: &'a str,
    variants: &'a BTreeSet<String>,
    fn_variants: &'a BTreeMap<String, BTreeSet<String>>,
    enclosing_tos: BTreeSet<String>,
    edges: BTreeSet<(String, String)>,
}

impl<'ast> Visit<'ast> for EdgeWalker<'_> {
    fn visit_item(&mut self, item: &'ast Item) {
        if node_is_production(item) {
            visit::visit_item(self, item);
        }
    }
    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        if !production(&node.attrs) {
            return;
        }
        let mut fn_tos = BTreeSet::new();
        for stmt in &node.block.stmts {
            if let syn::Stmt::Expr(expr, _) = stmt
                && !matches!(expr, Expr::Match(_))
            {
                collect_expr_variants(
                    expr,
                    self.enum_name,
                    self.variants,
                    self.fn_variants,
                    &mut fn_tos,
                );
            }
        }
        let prev = std::mem::replace(&mut self.enclosing_tos, fn_tos);
        visit::visit_item_fn(self, node);
        self.enclosing_tos = prev;
    }
    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        if node.sig.ident != "is_terminal" && production(&node.attrs) {
            visit::visit_impl_item_fn(self, node);
        }
    }
    fn visit_expr_match(&mut self, expr: &'ast syn::ExprMatch) {
        for arm in expr.arms.iter().filter(|a| production(&a.attrs)) {
            let mut froms = BTreeSet::new();
            collect_pat_variants(&arm.pat, self.enum_name, self.variants, &mut froms);
            if !froms.is_empty() {
                let mut tos = BTreeSet::new();
                collect_expr_variants(
                    &arm.body,
                    self.enum_name,
                    self.variants,
                    self.fn_variants,
                    &mut tos,
                );
                if tos.is_empty() && !is_return_expr(&arm.body) {
                    tos.extend(self.enclosing_tos.iter().cloned());
                }
                for from in &froms {
                    for to in &tos {
                        self.edges.insert((from.clone(), to.clone()));
                    }
                }
            }
        }
        visit::visit_expr_match(self, expr);
    }
}

fn collect_helper_variants(
    file: &syn::File,
    enum_name: &str,
    variants: &BTreeSet<String>,
) -> BTreeMap<String, BTreeSet<String>> {
    let empty = BTreeMap::new();
    let mut fn_variants = BTreeMap::new();
    for item in &file.items {
        if let Item::Fn(func) = item
            && production(&func.attrs)
            && func.sig.inputs.len() <= 2
        {
            let mut ret = BTreeSet::new();
            for stmt in &func.block.stmts {
                if let syn::Stmt::Expr(expr, _) = stmt {
                    collect_expr_variants(expr, enum_name, variants, &empty, &mut ret);
                }
            }
            if !ret.is_empty() {
                fn_variants.insert(func.sig.ident.to_string(), ret);
            }
        }
    }
    fn_variants
}

fn extract_state_machines_from_file(
    rel_path: &str,
    source: &str,
    storage: &mut InMemoryStorage,
) -> Result<(), String> {
    if !source.contains("fn is_terminal") {
        return Ok(());
    }
    let file = syn::parse_file(source).map_err(|err| format!("parse {rel_path}: {err}"))?;

    let mut enums: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for item in &file.items {
        if let Item::Enum(en) = item
            && production(&en.attrs)
        {
            let vars: Vec<String> = en.variants.iter().map(|v| v.ident.to_string()).collect();
            if !vars.is_empty() {
                enums.insert(en.ident.to_string(), vars);
            }
        }
    }

    let mut machines: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for item in &file.items {
        let Item::Impl(imp) = item else { continue };
        if !production(&imp.attrs) || imp.trait_.is_some() {
            continue;
        }
        let Some(name) = impl_type_name(&imp.self_ty) else {
            continue;
        };
        let Some(var_list) = enums.get(&name) else {
            continue;
        };
        let variants: BTreeSet<String> = var_list.iter().cloned().collect();
        for impl_item in &imp.items {
            let syn::ImplItem::Fn(func) = impl_item else {
                continue;
            };
            if func.sig.ident != "is_terminal" {
                continue;
            }
            let mut terminals = BTreeSet::new();
            for stmt in &func.block.stmts {
                if let syn::Stmt::Expr(Expr::Match(m), _) = stmt {
                    for arm in &m.arms {
                        if expr_is_true(&arm.body) {
                            collect_pat_variants(&arm.pat, &name, &variants, &mut terminals);
                        }
                    }
                }
            }
            machines.insert(name.clone(), terminals);
        }
    }

    for (name, terminals) in machines {
        let Some(var_list) = enums.get(&name) else {
            continue;
        };
        let variants: BTreeSet<String> = var_list.iter().cloned().collect();
        let machine = Value::string(format!("{rel_path}::{name}"));
        for v in var_list {
            storage.insert("sm_state", vec![machine.clone(), Value::string(v.as_str())]);
        }
        if let Some(first) = var_list.first() {
            storage.insert(
                "sm_initial",
                vec![machine.clone(), Value::string(first.as_str())],
            );
        }
        for t in &terminals {
            storage.insert(
                "sm_terminal",
                vec![machine.clone(), Value::string(t.as_str())],
            );
        }
        let fn_variants = collect_helper_variants(&file, &name, &variants);
        let mut walker = EdgeWalker {
            enum_name: &name,
            variants: &variants,
            fn_variants: &fn_variants,
            enclosing_tos: BTreeSet::new(),
            edges: BTreeSet::new(),
        };
        walker.visit_file(&file);
        for (from, to) in walker.edges {
            storage.insert(
                "sm_edge",
                vec![machine.clone(), Value::string(from), Value::string(to)],
            );
        }
    }
    Ok(())
}

fn is_outbox_sql_write(lit: &str) -> bool {
    let targets_outbox = lit.contains("_norn_outbox") || lit.contains("{OUTBOX}");
    if !targets_outbox {
        return false;
    }
    let upper = lit.to_ascii_uppercase();
    upper.contains("UPDATE ") || upper.contains("INSERT ") || upper.contains("DELETE ")
}

struct OutboxSqlVisitor {
    found: bool,
}

impl<'ast> Visit<'ast> for OutboxSqlVisitor {
    fn visit_item(&mut self, item: &'ast Item) {
        if !self.found && node_is_production(item) {
            visit::visit_item(self, item);
        }
    }
    fn visit_lit_str(&mut self, node: &'ast syn::LitStr) {
        if !self.found && is_outbox_sql_write(&node.value()) {
            self.found = true;
        }
    }
}

fn extract_outbox_sql_writes_from_file(
    rel_path: &str,
    source: &str,
    storage: &mut InMemoryStorage,
) -> Result<(), String> {
    if !source.contains("_norn_outbox") && !source.contains("{OUTBOX}") {
        return Ok(());
    }
    let file = syn::parse_file(source).map_err(|err| format!("parse {rel_path}: {err}"))?;
    let mut visitor = OutboxSqlVisitor { found: false };
    visitor.visit_file(&file);
    if visitor.found {
        storage.insert("outbox_sql_write", vec![Value::string(rel_path)]);
    }
    Ok(())
}

fn load_state_machine_facts(root: &Path, storage: &mut InMemoryStorage) -> Result<(), String> {
    let crates_dir = root.join("crates");
    for entry in WalkDir::new(&crates_dir).into_iter().filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_file() || path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel_str = rel.display().to_string();
        if !rel_str.contains("/src/") || rel_str.starts_with("crates/norn-skeleton-guard/") {
            continue;
        }
        let source = read(path)?;
        extract_state_machines_from_file(&rel_str, &source, storage)?;
        extract_outbox_sql_writes_from_file(&rel_str, &source, storage)?;
    }
    Ok(())
}

fn format_tuple(tuple: &[Value]) -> String {
    tuple
        .iter()
        .map(|v| v.as_str().map_or_else(|| format!("{v:?}"), str::to_owned))
        .collect::<Vec<_>>()
        .join(" -> ")
}

fn leak_rule_name(rule: &str) -> &'static str {
    match rule {
        "datalog-crate-cycle" => "datalog-crate-cycle",
        "datalog-ring-inversion" => "datalog-ring-inversion",
        "datalog-undeclared-dep" => "datalog-undeclared-dep",
        "datalog-sm-unreachable" => "datalog-sm-unreachable",
        "datalog-sm-deadlock" => "datalog-sm-deadlock",
        "datalog-outbox-write-boundary" => "datalog-outbox-write-boundary",
        _ => "datalog-law-violation",
    }
}

/// Compile and evaluate all `[[datalog_law]]` rules from `LAWS.toml` via `datafox`.
///
/// # Errors
///
/// Returns an error if `LAWS.toml`, a manifest, or a Datalog program fails to parse/evaluate.
pub(crate) fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let manifest: Manifest =
        toml::from_str(&read(&root.join(MANIFEST))?).map_err(|err| format!("{MANIFEST}: {err}"))?;

    let mut storage = InMemoryStorage::new();
    load_crate_facts(root, &mut storage)?;
    load_state_machine_facts(root, &mut storage)?;

    let mut violations = Vec::new();
    for law in &manifest.datalog_law {
        let program = parse_program(&law.program)
            .map_err(|err| format!("{MANIFEST}: datalog_law `{}` parse error: {err}", law.id))?;
        let wanted = [law.predicate.as_str()];
        let derived = evaluate(&program, &storage, Some(&wanted))
            .map_err(|err| format!("{MANIFEST}: datalog_law `{}` eval error: {err}", law.id))?;
        let rule = leak_rule_name(&law.rule);
        for tuple in derived.tuples(&law.predicate) {
            violations.push(violation(
                rule,
                format!(
                    "{MANIFEST}: `{}` violated by {}",
                    law.id,
                    format_tuple(tuple)
                ),
            ));
        }
    }
    Ok(violations)
}
