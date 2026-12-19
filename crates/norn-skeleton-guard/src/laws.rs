use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use serde::Serialize;
use syn::Token;
use syn::parse::ParseStream;
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};

use crate::ci::cache::Summaries;
use crate::violation;
use crate::workspace_policy::{Findings, read};

mod features;
pub(crate) use features::{item_starts_after, theorem_statement};
pub(crate) mod registry;
pub(crate) const MANIFEST: &str = "crates/norn-skeleton-guard/src/laws/registry.rs";

#[derive(Clone, Serialize)]
pub(crate) struct Manifest {
    pub(crate) law: Vec<Law>,
    pub(crate) allowed_env_readers: &'static [&'static str],
    pub(crate) allowed_outbox_writers: &'static [&'static str],
    pub(crate) allowed_wall_clock_readers: &'static [&'static str],
    pub(crate) allowed_rng_readers: &'static [&'static str],
}

#[derive(Clone, Copy, Serialize)]
pub(crate) struct Law {
    id: &'static str,
    statement: &'static str,
    production_symbol: &'static str,
    production_path: &'static str,
    production_owner: Option<&'static str>,
    enforced_by: &'static [Evidence],
    max_escapes: u64,
}

#[derive(Serialize)]
struct Evidence {
    path: &'static str,
    symbol: &'static str,
}

#[derive(Clone, Copy)]
struct ProductionAnchor<'a> {
    path: &'a str,
    owner: Option<&'a str>,
    symbol: &'a str,
}

#[derive(Default)]
struct EvidenceSearch {
    names: Vec<String>,
    mocks_policy: bool,
}

fn disabled(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if attr.path().is_ident("ignore") {
            return true;
        }
        let syn::Meta::List(list) = &attr.meta else {
            return false;
        };
        let parts = flat_tokens(list.tokens.clone());
        (attr.path().is_ident("cfg") && parts == ["any", "(", ")"])
            || (attr.path().is_ident("cfg_attr") && parts.iter().any(|p| p == "ignore"))
    })
}

fn cfg_value(meta: &syn::Meta) -> Option<bool> {
    let syn::Meta::List(list) = meta else {
        return (meta.path().is_ident("test") || meta.path().is_ident("kani")).then_some(false);
    };
    if list.path.is_ident("not") {
        return cfg_value(&list.parse_args::<syn::Meta>().ok()?).map(|value| !value);
    }
    let all = list.path.is_ident("all");
    if !all && !list.path.is_ident("any") {
        return None;
    }
    let terms = list
        .parse_args_with(Punctuated::<syn::Meta, Token![,]>::parse_terminated)
        .ok()?;
    let mut result = Some(all);
    for term in &terms {
        match cfg_value(term) {
            Some(value) if value != all => return Some(value),
            Some(_) => (),
            None => result = None,
        }
    }
    result
}

fn enabled(meta: &syn::Meta) -> bool {
    let syn::Meta::List(list) = meta else {
        return !meta.path().is_ident("ignore") && !meta.path().is_ident("test");
    };
    if list.path.is_ident("cfg") {
        return list
            .parse_args::<syn::Meta>()
            .is_ok_and(|arg| cfg_value(&arg) != Some(false));
    }
    if !list.path.is_ident("cfg_attr") {
        return true;
    }
    list.parse_args_with(|input: ParseStream<'_>| {
        let condition = input.parse::<syn::Meta>()?;
        let _: Token![,] = input.parse()?;
        let attrs = Punctuated::<syn::Meta, Token![,]>::parse_terminated(input)?;
        Ok(cfg_value(&condition) == Some(false)
            || attrs
                .iter()
                .all(|attr| !attr.path().is_ident("path") && enabled(attr)))
    })
    .unwrap_or(false)
}

fn implementation(attrs: &[syn::Attribute]) -> bool {
    crate::production_ast::production(attrs) && attrs.iter().all(|attr| enabled(&attr.meta))
}

fn crate_file(package: &Path, relative: &Path) -> Result<PathBuf, String> {
    if relative.is_absolute() {
        return Err("crate source path must be relative".to_owned());
    }
    let file = package
        .join(relative)
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if !file.starts_with(package) {
        return Err("crate source path resolves outside its package".to_owned());
    }
    Ok(file)
}

fn production_module(
    package: &Path,
    cargo: &toml::Value,
    name: Option<&str>,
) -> Result<PathBuf, String> {
    let relative = cargo
        .get("lib")
        .and_then(|lib| lib.get("path"))
        .and_then(toml::Value::as_str)
        .unwrap_or("src/lib.rs");
    let lib_root = crate_file(package, Path::new(relative))?;
    let lib = syn::parse_file(&read(&lib_root)?).map_err(|error| error.to_string())?;
    if !implementation(&lib.attrs) {
        return Err("crate library root is disabled".to_owned());
    }
    let Some(name) = name else {
        return Ok(lib_root);
    };
    let mut modules = lib.items.iter().filter_map(|item| {
        if let syn::Item::Mod(module) = item
            && module.ident == name
            && crate::production_ast::production(&module.attrs)
        {
            return Some(module);
        }
        None
    });
    let module = modules.next().ok_or("missing implementation module")?;
    if modules.next().is_some() || module.content.is_some() || !implementation(&module.attrs) {
        return Err("disabled, inline or ambiguous implementation module".to_owned());
    }
    let dir = lib_root
        .strip_prefix(package)
        .map_err(|err| err.to_string())?
        .parent()
        .ok_or("missing module directory")?;
    let (paths, _) = crate::production_ast::extract_path_attrs_raw(&module.attrs)
        .map_err(|error| error.to_string())?;
    let path = match paths.as_slice() {
        [] => {
            let plain = dir.join(format!("{name}.rs"));
            let nested = dir.join(name).join("mod.rs");
            if package.join(&plain).is_file() {
                if package.join(&nested).is_file() {
                    return Err("multiple module source candidates".to_owned());
                }
                plain
            } else {
                nested
            }
        }
        [path] => dir.join(path),
        _ => return Err("multiple module path attributes".to_owned()),
    };
    crate_file(package, &path)
}

fn declares(syntax: &syn::File, owner: Option<&str>, symbol: &str) -> bool {
    let has_owner = owner.is_none_or(|name| {
        syntax.items.iter().any(|item| {
            matches!(item, syn::Item::Struct(def) if def.ident == name && implementation(&def.attrs))
                || matches!(item, syn::Item::Enum(def) if def.ident == name && implementation(&def.attrs))
        })
    });
    has_owner
        && implementation(&syntax.attrs)
        && syntax.items.iter().any(|item| {
            if let syn::Item::Fn(function) = item {
                return owner.is_none()
                    && function.sig.ident == symbol
                    && implementation(&function.attrs);
            }
            let (Some(owner), syn::Item::Impl(block)) = (owner, item) else {
                return false;
            };
            let syn::Type::Path(path) = block.self_ty.as_ref() else {
                return false;
            };
            block.trait_.is_none()
                && implementation(&block.attrs)
                && path.path.segments.len() == 1
                && path
                    .path
                    .segments
                    .first()
                    .is_some_and(|part| part.ident == owner)
                && block.items.iter().any(|item| {
                    matches!(item, syn::ImplItem::Fn(method)
                if method.sig.ident == symbol && implementation(&method.attrs))
                })
        })
}

fn check_production(root: &Path, anchor: ProductionAnchor<'_>) -> Result<(), String> {
    let path = Path::new(anchor.path);
    if anchor.symbol.trim().is_empty()
        || anchor.owner.is_some_and(|owner| owner.trim().is_empty())
        || !path.components().all(|c| matches!(c, Component::Normal(_)))
        || path.extension().is_none_or(|e| e != "rs")
    {
        return Err(
            "expected repo-relative .rs path and nonempty production symbol/owner".to_owned(),
        );
    }
    let file = root.join(path).canonicalize().map_err(|e| e.to_string())?;
    if !file.starts_with(root) {
        return Err("production path resolves outside repository".to_owned());
    }
    let package = file
        .ancestors()
        .find(|ancestor| ancestor.join("Cargo.toml").is_file())
        .ok_or("production file is not under a Cargo package")?;
    let cargo = crate::workspace_policy::manifest(&package.join("Cargo.toml"))?;
    let crate_name = cargo
        .get("lib")
        .and_then(|lib| lib.get("name"))
        .and_then(toml::Value::as_str)
        .or_else(|| cargo.get("package")?.get("name")?.as_str())
        .ok_or("crate manifest is missing its name")?
        .replace('-', "_");
    let segments: Vec<_> = anchor.symbol.split("::").collect();
    let symbol = anchor.symbol.rsplit("::").next().unwrap_or(anchor.symbol);
    let tail = segments
        .strip_prefix(&[crate_name.as_str()])
        .ok_or("production symbol has the wrong crate prefix")?;
    let module = match (tail, anchor.owner) {
        ([_], None) => None,
        ([owner, _], Some(expected)) if *owner == expected => None,
        ([name, _], None) => Some(*name),
        ([name, owner, _], Some(expected)) if *owner == expected => Some(*name),
        _ => return Err("implementation symbol has an unexpected module or owner".to_owned()),
    };
    if production_module(package, &cargo, module)? != file {
        return Err("declaration does not resolve to the registered source file".to_owned());
    }
    let syntax = syn::parse_file(&read(&file)?).map_err(|e| e.to_string())?;
    if !declares(&syntax, anchor.owner, symbol) {
        return Err("enabled production function or owner not found".to_owned());
    }
    Ok(())
}

impl<'ast> Visit<'ast> for EvidenceSearch {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if disabled(&item.attrs) {
            return;
        }
        if item.attrs.iter().any(|a| {
            a.path()
                .segments
                .last()
                .is_some_and(|s| s.ident == "test" || s.ident == "proof")
        }) {
            self.names.push(item.sig.ident.to_string());
        }
        visit::visit_item_fn(self, item);
    }
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if !disabled(&item.attrs) {
            visit::visit_item_mod(self, item);
        }
    }
    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        if !disabled(&item.attrs) && item.ident == "Policy" {
            self.mocks_policy = true;
        }
    }
    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        if disabled(&item.attrs) {
            return;
        }
        if let Some((_, p, _)) = &item.trait_
            && p.segments.last().is_some_and(|s| s.ident == "Authorizer")
        {
            self.mocks_policy = true;
        }
        visit::visit_item_impl(self, item);
    }
}

fn modules(source: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let dir = source.parent().ok_or("missing source directory")?;
    let tree = syn::parse_file(&read(source)?).map_err(|e| e.to_string())?;
    let mut files = BTreeSet::new();
    if disabled(&tree.attrs) {
        return Ok(files);
    }
    for item in tree.items {
        let syn::Item::Mod(m) = item else { continue };
        if m.content.is_some() || disabled(&m.attrs) {
            continue;
        }
        let path = if let Some(attr) = m.attrs.iter().find(|a| a.path().is_ident("path")) {
            let syn::Meta::NameValue(meta) = &attr.meta else {
                continue;
            };
            let Some(lit) = str_expr(&meta.value) else {
                continue;
            };
            dir.join(lit)
        } else {
            let base = if source.ends_with("src/suites.rs") {
                dir.join("suites")
            } else {
                dir.to_owned()
            };
            base.join(format!("{}.rs", m.ident))
        };
        if let Ok(p) = path.canonicalize() {
            files.insert(p);
        }
    }
    Ok(files)
}

fn registered_tests(package: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let cargo = crate::workspace_policy::manifest(&package.join("Cargo.toml"))?;
    let mut files = BTreeSet::new();
    for target in cargo
        .get("test")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = target.get("name").and_then(toml::Value::as_str) else {
            continue;
        };
        let path = target
            .get("path")
            .and_then(toml::Value::as_str)
            .map_or_else(
                || package.join(format!("tests/{name}.rs")),
                |p| package.join(p),
            );
        if path == package.join("tests/suites.rs") {
            files.extend(modules(&path)?);
        }
        files.insert(path);
    }
    let lib = package.join("src/lib.rs");
    if lib.is_file()
        && cargo
            .get("lib")
            .and_then(|l| l.get("test"))
            .and_then(toml::Value::as_bool)
            != Some(false)
    {
        let roots = modules(&lib)?;
        let suite = package.join("src/suites.rs");
        if roots.contains(&suite) {
            files.extend(modules(&suite)?);
        }
        files.extend(roots);
    }
    Ok(files)
}

fn check_evidence(
    root: &Path,
    summaries: &Summaries,
    ev: &Evidence,
    regs: &mut BTreeMap<PathBuf, BTreeSet<PathBuf>>,
) -> Result<(), String> {
    let path = Path::new(ev.path);
    if ev.symbol.trim().is_empty()
        || !path.components().all(|c| matches!(c, Component::Normal(_)))
        || path.extension().is_none_or(|e| e != "rs")
    {
        return Err("expected repo-relative .rs path and symbol".to_owned());
    }
    let file = root.join(path).canonicalize().map_err(|e| e.to_string())?;
    if !file.starts_with(root) {
        return Err("path resolves outside repository".to_owned());
    }
    if let Some(dir) = file.parent().filter(|d| d.ends_with("tests")) {
        let pkg = dir.parent().ok_or("missing crate dir")?;
        if !regs.contains_key(pkg) {
            regs.insert(pkg.to_owned(), registered_tests(pkg)?);
        }
        if !regs.get(pkg).is_some_and(|ps| ps.contains(&file)) {
            return Err("witness file missing from test targets/suites".to_owned());
        }
    }
    let scanned;
    let rel = file.strip_prefix(root).map_err(|e| e.to_string())?;
    let (names, mocks) = if let Some(s) = summaries.get(rel) {
        (&s.facts.laws.evidence, s.facts.laws.mocks_policy)
    } else {
        scanned = scan_evidence(&syn::parse_file(&read(&file)?).map_err(|e| e.to_string())?);
        (&scanned.0, scanned.1)
    };
    if names
        .binary_search_by(|n| n.as_str().cmp(ev.symbol))
        .is_err()
    {
        return Err("enabled test or proof function not found".to_owned());
    }
    if ev.path.starts_with("crates/norn-api/") && mocks {
        return Err("norn-api witness must not mock Policy/Authorizer".to_owned());
    }
    Ok(())
}

fn flat_tokens(stream: TokenStream) -> Vec<String> {
    fn walk(stream: TokenStream, out: &mut Vec<String>) {
        for tree in stream {
            match tree {
                TokenTree::Group(g) => {
                    let (o, c) = match g.delimiter() {
                        Delimiter::Parenthesis => ("(", ")"),
                        Delimiter::Brace => ("{", "}"),
                        Delimiter::Bracket => ("[", "]"),
                        Delimiter::None => ("", ""),
                    };
                    if !o.is_empty() {
                        out.push(o.to_owned());
                    }
                    walk(g.stream(), out);
                    if !c.is_empty() {
                        out.push(c.to_owned());
                    }
                }
                TokenTree::Ident(id) => {
                    let s = id.to_string();
                    out.push(s.strip_prefix("r#").unwrap_or(&s).to_owned());
                }
                TokenTree::Punct(p) => out.push(p.as_char().to_string()),
                TokenTree::Literal(l) => out.push(l.to_string()),
            }
        }
    }
    let mut out = Vec::new();
    walk(stream, &mut out);
    out
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(crate) struct LawFacts {
    evidence: Vec<String>,
    pub(crate) assume: usize,
    pub(crate) admit: usize,
    pub(crate) external: usize,
    #[serde(default)]
    pub(crate) mocks_policy: bool,
}

fn scan_evidence(syntax: &syn::File) -> (Vec<String>, bool) {
    let mut t = EvidenceSearch::default();
    if !disabled(&syntax.attrs) {
        t.visit_file(syntax);
    }
    t.names.sort_unstable();
    t.names.dedup();
    (t.names, t.mocks_policy)
}

fn is_escape_call(t: &[&str], i: usize) -> bool {
    let at = |off: usize| i.checked_sub(off).and_then(|j| t.get(j).copied());
    if matches!(at(1), Some("." | "fn")) {
        return false;
    }
    if at(1) == Some(":") && at(2) == Some(":") {
        return matches!(at(3), Some("pervasive" | "vstd"));
    }
    true
}

pub(crate) fn summarize(source: &str, syntax: &syn::File) -> LawFacts {
    let (evidence, mocks_policy) = scan_evidence(syntax);
    let mut facts = LawFacts {
        evidence,
        mocks_policy,
        ..LawFacts::default()
    };
    if (source.contains("assume") || source.contains("admit") || source.contains("external_body"))
        && let Ok(stream) = source.parse::<TokenStream>()
    {
        let owned = flat_tokens(stream);
        let t: Vec<&str> = owned.iter().map(String::as_str).collect();
        facts.assume = t
            .windows(2)
            .enumerate()
            .filter(|&(i, w)| w == ["assume", "("] && is_escape_call(&t, i))
            .count();
        facts.admit = t
            .windows(3)
            .enumerate()
            .filter(|&(i, w)| w == ["admit", "(", ")"] && is_escape_call(&t, i))
            .count();
        facts.external = t
            .windows(4)
            .filter(|&w| w == ["verifier", ":", ":", "external_body"])
            .count();
    }
    facts
}

pub(crate) fn load() -> Manifest {
    Manifest {
        law: registry::LAWS.to_vec(),
        allowed_env_readers: registry::ALLOWED_ENV_READERS,
        allowed_outbox_writers: registry::ALLOWED_OUTBOX_WRITERS,
        allowed_wall_clock_readers: registry::ALLOWED_WALL_CLOCK_READERS,
        allowed_rng_readers: registry::ALLOWED_RNG_READERS,
    }
}

pub(crate) fn check(root: &Path, summaries: &Summaries, manifest: &Manifest) -> Findings {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let (mut findings, mut ids, mut regs) = (Vec::new(), BTreeSet::new(), BTreeMap::new());
    for law in &manifest.law {
        if law.id.trim().is_empty()
            || law.statement.trim().is_empty()
            || law.production_symbol.trim().is_empty()
            || law.production_path.trim().is_empty()
            || law
                .production_owner
                .is_some_and(|owner| owner.trim().is_empty())
            || law.enforced_by.is_empty()
            || law.max_escapes != 0
            || !ids.insert(law.id)
        {
            findings.push(violation(
                "law-manifest",
                format!(
                    "{MANIFEST}: {:?} needs unique ID, statement, symbol, evidence, zero escapes",
                    law.id
                ),
            ));
        }
        if let Err(err) = check_production(
            &root,
            ProductionAnchor {
                path: law.production_path,
                owner: law.production_owner,
                symbol: law.production_symbol,
            },
        ) {
            findings.push(violation(
                "law-production",
                format!("{}: {}: {err}", law.id, law.production_symbol),
            ));
        }
        for ev in law.enforced_by {
            if let Err(err) = check_evidence(&root, summaries, ev, &mut regs) {
                findings.push(violation(
                    "law-evidence",
                    format!("{}: {}::{}: {err}", law.id, ev.path, ev.symbol),
                ));
            }
        }
    }
    findings.extend(features::check(&root, summaries, &ids)?);
    for (path, summary) in summaries {
        if !path.starts_with("crates") || path.iter().any(|p| p == "node_modules") {
            continue;
        }
        let LawFacts {
            assume,
            admit,
            external,
            ..
        } = summary.facts.laws;
        if assume != 0 || external != 0 || admit != 0 {
            findings.push(violation(
                "law-proof-escape",
                format!(
                    "{}: {assume} assume, {external} external_body, {admit} admit",
                    path.display()
                ),
            ));
        }
    }
    Ok(findings)
}

fn str_expr(expr: &syn::Expr) -> Option<String> {
    if let syn::Expr::Reference(r) = expr {
        return str_expr(&r.expr);
    }
    if let syn::Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(v),
        ..
    }) = expr
    {
        return Some(v.value());
    }
    None
}

fn struct_field<'a>(expr: &'a syn::Expr, name: &str) -> Option<&'a syn::Expr> {
    let syn::Expr::Struct(item) = expr else {
        return None;
    };
    item.fields.iter().find_map(|f| match &f.member {
        syn::Member::Named(id) if id == name => Some(&f.expr),
        syn::Member::Named(_) | syn::Member::Unnamed(_) => None,
    })
}

fn array_elems(expr: &syn::Expr) -> Vec<&syn::Expr> {
    if let syn::Expr::Reference(r) = expr {
        return array_elems(&r.expr);
    }
    if let syn::Expr::Array(a) = expr {
        return a.elems.iter().collect();
    }
    Vec::new()
}

type ParsedReg = (
    BTreeMap<String, Vec<String>>,
    BTreeMap<String, BTreeSet<String>>,
);

fn parse_registry(source: &str) -> Result<ParsedReg, String> {
    let file = syn::parse_file(source).map_err(|e| format!("{MANIFEST}: {e}"))?;
    let (mut laws, mut lists) = (BTreeMap::new(), BTreeMap::<String, BTreeSet<String>>::new());
    for item in &file.items {
        let syn::Item::Const(c) = item else { continue };
        let id = c.ident.to_string();
        if id == "LAWS" {
            for law in array_elems(&c.expr) {
                let lid = struct_field(law, "id")
                    .and_then(str_expr)
                    .ok_or_else(|| format!("{MANIFEST}: LAWS needs string IDs"))?;
                let ws = struct_field(law, "enforced_by")
                    .map_or_else(Vec::new, array_elems)
                    .into_iter()
                    .filter_map(|e| struct_field(e, "symbol").and_then(str_expr))
                    .collect();
                laws.insert(lid, ws);
            }
        } else if id == "DATALOG_LAWS" {
            for prog in array_elems(&c.expr)
                .into_iter()
                .filter_map(|l| struct_field(l, "program").and_then(str_expr))
            {
                for (key, pred) in [
                    ("ALLOWED_ENV_READERS", "allowed_env_reader"),
                    ("ALLOWED_OUTBOX_WRITERS", "allowed_outbox_writer"),
                    ("ALLOWED_WALL_CLOCK_READERS", "ambient_wall_clock_waived"),
                    ("ALLOWED_RNG_READERS", "ambient_rng_waived"),
                ] {
                    let pre = format!("{pred}(\"");
                    let found: BTreeSet<String> = prog
                        .lines()
                        .filter_map(|l| {
                            l.trim()
                                .strip_prefix(&pre)?
                                .split_once("\")")
                                .map(|(v, _)| v.to_owned())
                        })
                        .collect();
                    if !found.is_empty() {
                        lists.entry(key.to_owned()).or_default().extend(found);
                    }
                }
            }
        } else if matches!(
            id.as_str(),
            "ALLOWED_ENV_READERS"
                | "ALLOWED_OUTBOX_WRITERS"
                | "ALLOWED_WALL_CLOCK_READERS"
                | "ALLOWED_RNG_READERS"
        ) {
            lists.insert(
                id,
                array_elems(&c.expr)
                    .into_iter()
                    .filter_map(str_expr)
                    .collect(),
            );
        }
    }
    Ok((laws, lists))
}

fn registry_generation(source: &str) -> u32 {
    let Ok(file) = syn::parse_file(source) else {
        return 1;
    };
    for item in &file.items {
        if let syn::Item::Const(c) = item
            && c.ident == "REGISTRY_GENERATION"
            && let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Int(n),
                ..
            }) = &*c.expr
            && let Ok(val) = n.base10_parse::<u32>()
        {
            return val;
        }
    }
    1
}

pub(crate) fn monotonic(old: &str, current: &str) -> Findings {
    if registry_generation(old) == 1
        && registry_generation(current) == registry::REGISTRY_GENERATION
    {
        return Ok(Vec::new());
    }
    let ((old_laws, old_lists), (cur_laws, cur_lists)) =
        (parse_registry(old)?, parse_registry(current)?);
    let mut findings = Vec::new();
    for (id, old_ws) in &old_laws {
        let Some(ws) = cur_laws.get(id) else {
            findings.push(violation(
                "law-removed",
                format!("{MANIFEST}: {id} was removed"),
            ));
            continue;
        };
        for w in old_ws.iter().filter(|w| !ws.contains(*w)) {
            findings.push(violation(
                "law-witness-removed",
                format!("{MANIFEST}: {id} lost witness {w}"),
            ));
        }
    }
    for (name, old_entries) in &old_lists {
        if let Some(new_entries) = cur_lists.get(name) {
            for added in new_entries.difference(old_entries) {
                findings.push(violation(
                    "law-waiver-added",
                    format!("{MANIFEST}: {name} gained entry {added:?}"),
                ));
            }
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod production_tests {
    use super::{EvidenceSearch, ProductionAnchor, check_production, declares, registry};
    use std::path::Path;
    use syn::visit::Visit;

    #[test]
    fn registry_anchors_resolve_and_reject_wrong_crate_or_module() -> Result<(), String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .ok_or("no workspace root")?;
        for law in registry::LAWS {
            let anchor = ProductionAnchor {
                path: law.production_path,
                owner: law.production_owner,
                symbol: law.production_symbol,
            };
            assert_eq!(check_production(root, anchor), Ok(()), "{}", law.id);
            for symbol in ["fake::HostStore::open", "norn_cell::other::HostStore::open"] {
                assert!(check_production(root, ProductionAnchor { symbol, ..anchor }).is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn implementation_and_evidence_are_distinct() -> Result<(), syn::Error> {
        let syntax = syn::parse_file(
            "#[cfg(test)] mod tests { #[test] fn witness() {} }
             #[cfg(all(feature = \"x\", test))] fn fake() {}
             #[cfg(any())] fn fake() {}
             #[test] fn fake() {}
             #[ignore] fn fake() {}
             #[cfg_attr(all(), cfg(any()))] fn fake() {}
             #[cfg(not(test))] fn real() {}
             struct Actual; impl Actual { fn method() {} }
             impl Other for Actual { fn spoof() {} }
             mod nested { fn hidden() {} }",
        )?;
        let mut evidence = EvidenceSearch::default();
        evidence.visit_file(&syntax);
        assert!(evidence.names.iter().any(|name| name == "witness"));
        assert!(!declares(&syntax, None, "fake"));
        assert!(!declares(&syntax, None, "hidden"));
        assert!(declares(&syntax, None, "real"));
        assert!(declares(&syntax, Some("Actual"), "method"));
        assert!(!declares(&syntax, Some("Other"), "method"));
        assert!(!declares(&syntax, Some("Actual"), "spoof"));
        Ok(())
    }

    #[test]
    fn production_anchors_resolve_only_active_sources() -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let package = root.join("crates/sample");
        let src = package.join("src");
        std::fs::create_dir_all(&src)?;
        std::fs::write(
            package.join("Cargo.toml"),
            "[package]\nname = \"sample-crate\"\nversion = \"0.1.0\"\n[lib]\npath = \"src/active.rs\"\n",
        )?;
        let anchor = ProductionAnchor {
            path: "crates/sample/src/worker.rs",
            owner: Some("Target"),
            symbol: "sample_crate::worker::Target::run",
        };
        let target = "struct Target; impl Target { fn run() {} }";
        std::fs::write(src.join("lib.rs"), "mod worker;")?;
        std::fs::write(src.join("worker.rs"), target)?;
        std::fs::write(src.join("decoy.rs"), target)?;
        for (root_source, accepted) in [
            ("pub mod worker;", true),
            (r#"#[path="worker.rs"] pub mod worker;"#, true),
            (
                r#"#[cfg_attr(any(), path="decoy.rs")] pub mod worker;"#,
                true,
            ),
            (r#"#[path="decoy.rs"] pub mod worker;"#, false),
            (
                r#"#[cfg_attr(feature="alternate", path="decoy.rs")] pub mod worker;"#,
                false,
            ),
            (
                r#"#[cfg(feature="a")] mod worker; #[cfg(not(feature="a"))] #[path="decoy.rs"] mod worker;"#,
                false,
            ),
            ("#![cfg(test)]\npub mod worker;", false),
            ("#![cfg(not(all()))]\npub mod worker;", false),
            ("#[cfg_attr(all(), cfg(test))] pub mod worker;", false),
            ("#[cfg_attr(all(), cfg(any()))] pub mod worker;", false),
            ("#[cfg(not(all()))] pub mod worker;", false),
            ("", false),
        ] {
            std::fs::write(src.join("active.rs"), root_source)?;
            assert_eq!(
                check_production(&root, anchor).is_ok(),
                accepted,
                "{root_source}"
            );
        }
        std::fs::write(src.join("active.rs"), "mod worker;")?;
        for source in [
            "#[cfg(not(all()))] struct Target; impl Target { fn run() {} }",
            "struct Target; #[cfg_attr(all(), cfg(test))] impl Target { fn run() {} }",
            "struct Target; impl Target { #[cfg(any())] fn run() {} }",
        ] {
            std::fs::write(src.join("worker.rs"), source)?;
            assert!(check_production(&root, anchor).is_err(), "{source}");
        }
        Ok(())
    }
}
