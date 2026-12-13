//! Declarative Datalog architectural & state-machine laws compiled from `LAWS.toml` via `datafox`.
//!
//! Feeds structured facts extracted from:
//! 1. `crates/*/boundary.toml` + `crates/*/Cargo.toml` (`crate_dep`, `norn_crate`,
//!    `crate_ring`, `non_zero_ring`, `allowed_norn`), and
//! 2. Auto-extracted Rust state-machine enums (`sm_state`, `sm_initial`,
//!    `sm_terminal`, `sm_edge`) from production `crates/*/src/**/*.rs` files
//!
//! 3. Production wiring facts from `datalog_wiring` (extension slots,
//!    trait hooks and overrides, cross-crate references)
//!
//! into `datafox::InMemoryStorage`, then compiles and evaluates every
//! `[[datalog_law]]` declared in `LAWS.toml`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use datafox::{InMemoryStorage, Value, parse_program};
use serde::{Deserialize, Serialize};
use syn::visit::{self, Visit};
use syn::{Expr, Item, Pat, Type};
use walkdir::WalkDir;

use crate::laws::{MANIFEST, Manifest};
use crate::production_ast::{
    ModuleGraph, imports, node_is_production, production, production_members, production_node,
};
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

fn normal_dep_keys(manifest: &toml::Value) -> Vec<String> {
    let mut deps = BTreeSet::new();
    if let Some(table) = manifest.get("dependencies").and_then(toml::Value::as_table) {
        for key in table.keys() {
            deps.insert(key.clone());
        }
    }
    deps.into_iter().collect()
}

fn contains_ident(source: &str, ident: &str) -> bool {
    let bytes = source.as_bytes();
    let ident_len = ident.len();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut offset = 0;
    while let Some(pos) = source.get(offset..).and_then(|s| s.find(ident)) {
        let start = offset.saturating_add(pos);
        let end = start.saturating_add(ident_len);
        let left_ok = start == 0
            || bytes
                .get(start.saturating_sub(1))
                .is_none_or(|&b| !is_word(b));
        let right_ok = bytes.get(end).is_none_or(|&b| !is_word(b));
        if left_ok && right_ok {
            return true;
        }
        offset = start.saturating_add(1);
    }
    false
}

fn load_crate_facts(
    root: &Path,
    storage: &mut InMemoryStorage,
) -> Result<BTreeMap<String, Vec<String>>, String> {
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

    let mut normal_deps = BTreeMap::new();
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
        let keys = normal_dep_keys(&manifest);
        for key in &keys {
            storage.insert(
                "crate_normal_dep",
                vec![Value::string(name.as_str()), Value::string(key.as_str())],
            );
        }
        if let Some(dir_name) = dir.file_name().and_then(|s| s.to_str()) {
            normal_deps.insert(dir_name.to_owned(), keys);
        }
    }
    Ok(normal_deps)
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct SourceFacts {
    machines: Vec<Machine>,
    writes_outbox: bool,
    reads_env: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Machine {
    name: String,
    states: Vec<String>,
    terminals: BTreeSet<String>,
    edges: BTreeSet<(String, String)>,
}

fn state_machines(file: &syn::File) -> Vec<Machine> {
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

    let mut result = Vec::new();
    for (name, terminals) in machines {
        let Some(var_list) = enums.get(&name) else {
            continue;
        };
        let variants: BTreeSet<String> = var_list.iter().cloned().collect();
        let fn_variants = collect_helper_variants(file, &name, &variants);
        let mut walker = EdgeWalker {
            enum_name: &name,
            variants: &variants,
            fn_variants: &fn_variants,
            enclosing_tos: BTreeSet::new(),
            edges: BTreeSet::new(),
        };
        walker.visit_file(file);
        result.push(Machine {
            edges: walker.edges,
            name,
            states: var_list.clone(),
            terminals,
        });
    }
    result
}

impl SourceFacts {
    /// Keep facts independent of file names. A moved file can reuse the same content hash.
    pub(crate) fn scan(source: &str, file: &syn::File) -> Self {
        Self {
            machines: if source.contains("fn is_terminal") {
                state_machines(file)
            } else {
                Vec::new()
            },
            writes_outbox: has_outbox_sql_write(source, file),
            reads_env: has_ambient_env_read(source, file),
        }
    }

    fn insert(&self, path: &str, storage: &mut InMemoryStorage) {
        if self.writes_outbox {
            storage.insert("outbox_sql_write", vec![Value::string(path)]);
        }
        if self.reads_env {
            storage.insert("ambient_env_read", vec![Value::string(path)]);
        }
        for facts in &self.machines {
            let machine = Value::string(format!("{path}::{}", facts.name));
            for state in &facts.states {
                storage.insert(
                    "sm_state",
                    vec![machine.clone(), Value::string(state.as_str())],
                );
            }
            if let Some(first) = facts.states.first() {
                storage.insert(
                    "sm_initial",
                    vec![machine.clone(), Value::string(first.as_str())],
                );
            }
            for state in &facts.terminals {
                storage.insert(
                    "sm_terminal",
                    vec![machine.clone(), Value::string(state.as_str())],
                );
            }
            for (from, to) in &facts.edges {
                storage.insert(
                    "sm_edge",
                    vec![
                        machine.clone(),
                        Value::string(from.as_str()),
                        Value::string(to.as_str()),
                    ],
                );
            }
        }
    }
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

fn has_outbox_sql_write(source: &str, file: &syn::File) -> bool {
    if !source.contains("_norn_outbox") && !source.contains("{OUTBOX}") {
        return false;
    }
    let mut visitor = OutboxSqlVisitor { found: false };
    visitor.visit_file(file);
    visitor.found
}

#[derive(Default)]
struct AmbientEnvVisitor {
    found: bool,
    env_aliases: BTreeSet<String>,
}

impl<'ast> Visit<'ast> for AmbientEnvVisitor {
    fn visit_item(&mut self, item: &'ast Item) {
        if !self.found && node_is_production(item) {
            visit::visit_item(self, item);
        }
    }

    production_node!(visit_expr, Expr);
    production_members!();

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        if self.found {
            return;
        }
        imports(&item.tree, &mut Vec::new(), &mut |path, alias| {
            let is_std_env = path.first().map(String::as_str) == Some("std")
                && path.get(1).map(String::as_str) == Some("env");
            let is_rel_env = path.first().map(String::as_str) == Some("env");
            if is_std_env && path.len() == 2 {
                self.env_aliases.insert(alias.to_owned());
            } else if ((is_std_env && path.len() == 3) || (is_rel_env && path.len() == 2))
                && matches!(
                    path.last().map(String::as_str),
                    Some("var" | "var_os" | "vars" | "vars_os" | "*")
                )
            {
                self.found = true;
            }
        });
    }

    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        if !self.found {
            let segs: Vec<_> = node
                .path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect();
            if let (Some(prev), Some(last)) = (
                segs.len()
                    .checked_sub(2)
                    .and_then(|idx| segs.get(idx))
                    .map(String::as_str),
                segs.last().map(String::as_str),
            ) && (prev == "env" || self.env_aliases.contains(prev))
                && matches!(last, "var" | "var_os" | "vars" | "vars_os")
            {
                self.found = true;
            }
        }
        visit::visit_expr_path(self, node);
    }
}

fn has_ambient_env_read(source: &str, file: &syn::File) -> bool {
    if !source.contains("env") || (!source.contains("var") && !source.contains("env::*")) {
        return false;
    }
    let mut visitor = AmbientEnvVisitor::default();
    visitor.visit_file(file);
    visitor.found
}

/// Read declarations on every run so a manifest edit cannot reuse stale dependency facts.
/// A crate reference is existential. Once found, later files cannot change that tuple.
fn load_source_facts(
    root: &Path,
    normal_deps: BTreeMap<String, Vec<String>>,
    summaries: &crate::ci::cache::Summaries,
    storage: &mut InMemoryStorage,
) -> Result<(), String> {
    let mut remaining: BTreeMap<_, Vec<_>> = normal_deps
        .into_iter()
        .map(|(name, mut deps)| {
            if deps.iter().any(|key| key == "hegeltest") {
                deps.push("hegel".to_owned());
            }
            let names = deps
                .into_iter()
                .map(|key| (key.replace('-', "_"), key))
                .collect();
            (name, names)
        })
        .collect();
    for entry in WalkDir::new(root.join("crates")).sort_by_file_name() {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "rs") || !path.is_file() {
            continue;
        }
        let rel = path.strip_prefix(root).map_err(|err| err.to_string())?;
        let rel_str = rel.display().to_string();
        if !rel_str.contains("/src/") && !rel_str.ends_with("/build.rs") {
            continue;
        }
        let mut source = None;
        if let Some(krate) = rel_str
            .strip_prefix("crates/")
            .and_then(|rest| rest.split('/').next())
            && let Some(deps) = remaining.get_mut(krate)
            && !deps.is_empty()
        {
            let text = read(path)?;
            deps.retain(|(ident, dep)| {
                if !contains_ident(&text, ident) {
                    return true;
                }
                storage.insert(
                    "crate_ident_ref",
                    vec![Value::string(krate), Value::string(dep.as_str())],
                );
                false
            });
            source = Some(text);
        }
        if !rel_str.contains("/src/")
            || rel_str.starts_with("crates/norn-skeleton-guard/")
            || rel_str.ends_with("_tests.rs")
            || rel_str.ends_with("_test.rs")
            || rel_str.ends_with("/tests.rs")
        {
            continue;
        }
        if let Some(summary) = summaries.get(rel) {
            summary.facts.datalog.insert(&rel_str, storage);
        } else {
            let text = match source {
                Some(text) => text,
                None => read(path)?,
            };
            let syntax = syn::parse_file(&text).map_err(|err| format!("parse {rel_str}: {err}"))?;
            SourceFacts::scan(&text, &syntax).insert(&rel_str, storage);
        }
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
        "datalog-ambient-env" => "datalog-ambient-env",
        "datalog-unused-dep" => "datalog-unused-dep",
        "datalog-orphan-extension-slot" => "datalog-orphan-extension-slot",
        "datalog-dead-trait-hook" => "datalog-dead-trait-hook",
        "datalog-unreachable-engine-crate" => "datalog-unreachable-engine-crate",
        "datalog-v2-consumer-matrix" => "datalog-v2-consumer-matrix",
        "datalog-shelfware-bypass" => "datalog-shelfware-bypass",
        "datalog-kernel-record-registry-sync" => "datalog-kernel-record-registry-sync",
        "datalog-silent-policy-degrade" => "datalog-silent-policy-degrade",
        "datalog-ambient-wall-clock" => "datalog-ambient-wall-clock",
        "datalog-ambient-rng" => "datalog-ambient-rng",
        _ => "datalog-law-violation",
    }
}

/// Compile and evaluate all `[[datalog_law]]` rules from `LAWS.toml` via `datafox`.
///
/// # Errors
///
/// Returns an error if `LAWS.toml`, a manifest, or a Datalog program fails to parse/evaluate.
pub(crate) fn check(
    root: &Path,
    graph: &ModuleGraph<'_>,
    summaries: &crate::ci::cache::Summaries,
    manifest: &Manifest,
) -> Result<Vec<Violation>, String> {
    let mut storage = InMemoryStorage::new();
    let normal_deps = load_crate_facts(root, &mut storage)?;
    load_source_facts(root, normal_deps, summaries, &mut storage)?;
    crate::datalog_wiring::load(graph, &mut storage);
    evaluate(manifest, &storage)
}

/// Scanner ownership is independent of whether this checkout produced a row.
fn scanner_arity(name: &str) -> Option<usize> {
    match name {
        "norn_crate"
        | "non_zero_ring"
        | "outbox_sql_write"
        | "ambient_env_read"
        | "kernel_system_type"
        | "reserved_kernel_type"
        | "dummy_size_of_marker"
        | "silent_policy_degrade"
        | "ambient_wall_clock"
        | "ambient_rng"
        | "runtime_entry" => Some(1),
        "crate_ring"
        | "allowed_norn"
        | "crate_dep"
        | "crate_normal_dep"
        | "crate_ident_ref"
        | "sm_state"
        | "sm_initial"
        | "sm_terminal"
        | "ext_slot_in_path"
        | "ext_slot_literal"
        | "ext_slot_major_literal"
        | "ext_key_read"
        | "trait_hook_called"
        | "prod_code_uses_crate" => Some(2),
        "sm_edge"
        | "ext_key_written"
        | "trait_default_hook"
        | "trait_default_deny"
        | "trait_prod_override" => Some(3),
        _ => None,
    }
}

/// Evaluate every `[[datalog_law]]` of `manifest` over `storage`.
/// A law must never shadow or augment scanned facts, even indirectly via
/// rule heads. Only negated shrink-only waivers may have zero definitions.
/// Reject ambiguity before delegating to the engine.
pub(crate) fn evaluate(
    manifest: &Manifest,
    storage: &InMemoryStorage,
) -> Result<Vec<Violation>, String> {
    let scanned: BTreeSet<_> = storage.predicates().collect();
    let mut violations = Vec::new();
    for law in &manifest.datalog_law {
        let program = parse_program(&law.program)
            .map_err(|err| format!("{MANIFEST}: datalog_law `{}` parse error: {err}", law.id))?;
        let defined = program.defined();
        if let Some(name) = defined
            .iter()
            .copied()
            .find(|name| scanned.contains(name) || scanner_arity(name).is_some())
        {
            return Err(format!(
                "{MANIFEST}: datalog_law `{}` defines scanned predicate `{name}`",
                law.id
            ));
        }
        if !program
            .rules
            .iter()
            .any(|rule| rule.head.predicate == law.predicate)
        {
            return Err(format!(
                "{MANIFEST}: datalog_law {} has no rule for output {}",
                law.id, law.predicate
            ));
        }
        let arities = program
            .arities()
            .map_err(|err| format!("{MANIFEST}: datalog_law {}: {err}", law.id))?;
        for (name, arity) in arities {
            if let Some(expected) = scanner_arity(&name) {
                if expected != arity {
                    return Err(format!(
                        "{MANIFEST}: datalog_law {} reads {name} with arity {arity}, expected {expected}",
                        law.id
                    ));
                }
            } else if !defined.contains(name.as_str())
                && !scanned.contains(name.as_str())
                && (!name.ends_with("_waived") || program.rules.iter().flat_map(|rule| &rule.body)
                    .any(|clause| matches!(clause, datafox::Clause::Atom(atom) if atom.predicate == name)))
            {
                return Err(format!("{MANIFEST}: datalog_law {} reads unknown input {name}", law.id));
            }
        }
        let wanted = [law.predicate.as_str()];
        let derived = datafox::evaluate(&program, storage, Some(&wanted))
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

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{Database, HealthCheck, Hegel, Settings, generators as gs};

    #[test]
    fn datalog_inputs_and_ambient_env_match_reference_model() {
        let base = include_str!("../../../LAWS.toml");
        Hegel::new(|tc| {
            let kind = tc.draw(gs::integers::<u8>().max_value(6));
            let with_fact = tc.draw(gs::booleans());
            let id = tc.draw(gs::from_regex("[a-z]{2,4}"));
            let form = tc.draw(gs::integers::<u8>().max_value(6));
            let var_fn = tc.draw(gs::integers::<u8>().max_value(4));
            let in_test = tc.draw(gs::booleans());
            let progs = [
                format!("crate_dep(\"a\", \"{id}\"). out(X) :- crate_dep(X, _)."),
                "crate_dep(X, Y) :- t(X, Y). t(1, 2). out(X) :- crate_dep(X, _).".to_owned(),
                format!("other_{id}(X) :- crate_dep(X, _)."),
                format!("out(X) :- unk_{id}(X)."),
                "out(X) :- sm_state(X, _, X).".to_owned(),
                format!("out(X) :- {id}_waived(X)."),
            ];
            let diags = [
                "defines scanned predicate `crate_dep`".to_owned(),
                "defines scanned predicate `crate_dep`".to_owned(),
                "no rule for output out".to_owned(),
                format!("unknown input unk_{id}"),
                "reads sm_state with arity 3".to_owned(),
                format!("unknown input {id}_waived"),
            ];
            let idx = usize::from(kind);
            let hdr =
                "law=[]\n[[datalog_law]]\nid=\"t\"\nrule=\"r\"\npredicate=\"out\"\nstatement=\"s\"";
            let text = progs.get(idx).map_or_else(
                || base.to_owned(),
                |prog| format!("{hdr}\nprogram='''{prog}'''"),
            );
            let laws: Manifest = toml::from_str(&text).expect("laws");
            let mut storage = InMemoryStorage::new();
            if with_fact {
                storage.insert(
                    "crate_dep",
                    vec![Value::string("a"), Value::string(id.as_str())],
                );
            }
            let res = evaluate(&laws, &storage);
            match diags.get(idx) {
                Some(want) => assert!(res.is_err_and(|e| e.contains(want.as_str()))),
                None => assert!(res.is_ok()),
            }
            let name = ["var", "var_os", "vars", "vars_os", "current_dir"][usize::from(var_fn)];
            let attr = if in_test { "#[cfg(test)] " } else { "" };
            let forms = [
                format!("{attr}use std::env::{name}; fn f() {{ let _ = {name}(); }}"),
                format!("{attr}use std::env::{name} as ev_{id}; fn f() {{ let _ = ev_{id}(); }}"),
                format!("{attr}use std::env::{{self, {name}}}; fn f() {{ let _ = {name}(); }}"),
                format!("{attr}use std::env::*; fn f() {{ let _ = {name}(); }}"),
                format!("{attr}use std::env as ev_{id}; fn f() {{ let _ = ev_{id}::{name}(); }}"),
                format!("{attr}fn f() {{ let _ = std::env::{name}(); }}"),
                format!("{attr}mod m {{ use std::env::{name}; fn f() {{ let _ = {name}(); }} }}"),
            ];
            let src = &forms[usize::from(form)];
            let got = SourceFacts::scan(src, &syn::parse_file(src).expect("parse")).reads_env;
            assert_eq!(got, !in_test && (form == 3 || var_fn < 4));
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
