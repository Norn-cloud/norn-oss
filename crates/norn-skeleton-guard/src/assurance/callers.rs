use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use syn::visit::{self, Visit};
use syn::{Block, Expr, ImplItem, Item, Stmt, Type};

use crate::baseline_shrink::base_blob;
use crate::production_ast::{ModuleGraph, imports, name};
use crate::proofs::Scope;
use crate::soundness_guards::VERUS_MANIFEST_PATH;
use crate::workspace_policy::read;

use super::contracts::Contracts;
use super::production::production_source;

type Names = BTreeSet<String>;
pub(super) type Index = BTreeMap<String, BTreeMap<String, Names>>;

#[derive(Default)]
struct Imports(BTreeMap<String, Option<Vec<String>>>);

impl Imports {
    fn add(&mut self, item: &syn::ItemUse) {
        imports(&item.tree, &mut Vec::new(), &mut |path, alias| {
            self.0
                .entry(alias.to_owned())
                .and_modify(|p| *p = None)
                .or_insert_with(|| Some(path.to_vec()));
        });
    }

    fn resolve(&self, module: &str, path: &syn::Path) -> Option<String> {
        let mut parts = path.segments.iter().map(|s| name(&s.ident));
        let first = parts.next()?;
        let mut full = if let Some(alias) = self.0.get(&first) {
            alias.as_ref()?.clone()
        } else {
            vec![first]
        };
        full.extend(parts);
        let mut prefix: Vec<_> = module.split("::").collect();
        let mut rest = full.iter().map(String::as_str).peekable();
        match rest.peek().copied()? {
            "crate" => {
                prefix.truncate(1);
                rest.next();
            }
            "super" => {
                while rest.next_if_eq(&"super").is_some() {
                    prefix.pop()?;
                }
                if prefix.is_empty() {
                    return None;
                }
            }
            "self" => {
                rest.next();
            }
            s if s.starts_with("norn_") => prefix.clear(),
            _ => {}
        }
        prefix.extend(rest);
        Some(prefix.join("::"))
    }
}

fn type_name(ty: &Type) -> Option<String> {
    let Type::Path(path) = ty else { return None };
    Some(name(&path.path.segments.last()?.ident))
}

fn caller<'a>(
    file: &'a syn::File,
    symbol: &str,
) -> Option<(&'a syn::Signature, &'a Block, Option<&'a Type>)> {
    let mut found = Vec::new();
    for item in &file.items {
        if let Item::Fn(f) = item
            && name(&f.sig.ident) == symbol
        {
            found.push((&f.sig, &*f.block, None));
        }
        if let Item::Impl(i) = item
            && let Some(owner) = type_name(&i.self_ty)
        {
            for member in &i.items {
                if let ImplItem::Fn(f) = member
                    && format!("{owner}::{}", name(&f.sig.ident)) == symbol
                {
                    found.push((&f.sig, &f.block, Some(i.self_ty.as_ref())));
                }
            }
        }
    }
    match found.as_slice() {
        [one] => Some(*one),
        _ => None,
    }
}

struct Calls<'a> {
    module: &'a str,
    imports: Imports,
    fields: BTreeMap<String, String>,
    names: Names,
    shadowed: Names,
}

impl<'a> Calls<'a> {
    fn extract(file: &syn::File, module: &'a str, symbol: &str) -> Option<Names> {
        let (sig, body, ty) = caller(file, symbol)?;
        let mut imports = Imports::default();
        for item in &file.items {
            if let Item::Use(u) = item {
                imports.add(u);
            }
        }
        let mut fields = BTreeMap::new();
        if let Some(owner) = ty.and_then(type_name) {
            for item in &file.items {
                if let Item::Struct(s) = item
                    && name(&s.ident) == owner
                {
                    for field in &s.fields {
                        if let (Some(key), Type::Path(path)) = (&field.ident, &field.ty)
                            && let Some(target) = imports.resolve(module, &path.path)
                        {
                            fields.insert(name(key), target);
                        }
                    }
                }
            }
        }
        let mut visitor = Self {
            module,
            imports,
            fields,
            names: Names::new(),
            shadowed: Names::new(),
        };
        for arg in &sig.inputs {
            visitor.visit_fn_arg(arg);
        }
        visitor.visit_block(body);
        Some(visitor.names)
    }
}

impl<'ast> Visit<'ast> for Calls<'_> {
    fn visit_block(&mut self, block: &'ast Block) {
        let prior = self.shadowed.clone();
        for stmt in &block.stmts {
            if let Stmt::Item(item) = stmt {
                if let Item::Fn(f) = item {
                    self.shadowed.insert(name(&f.sig.ident));
                } else if let Item::Mod(m) = item {
                    self.shadowed.insert(name(&m.ident));
                } else if let Item::Use(u) = item {
                    imports(&u.tree, &mut Vec::new(), &mut |_, alias| {
                        self.shadowed.insert(alias.to_owned());
                    });
                }
            }
        }
        visit::visit_block(self, block);
        self.shadowed = prior;
    }

    fn visit_item(&mut self, _: &'ast Item) {}

    fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
        self.shadowed.insert(name(&pat.ident));
        visit::visit_pat_ident(self, pat);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let Expr::Path(p) = &*call.func
            && p.qself.is_none()
            && let Some(first) = p.path.segments.first()
            && !self.shadowed.contains(&name(&first.ident))
            && let Some(target) = self.imports.resolve(self.module, &p.path)
        {
            self.names.insert(target);
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if let Expr::Field(field) = &*call.receiver
            && matches!(&*field.base, Expr::Path(p) if p.path.is_ident("self"))
            && let syn::Member::Named(key) = &field.member
            && let Some(target) = self.fields.get(&name(key))
        {
            self.names
                .insert(format!("{target}::{}", name(&call.method)));
        }
        visit::visit_expr_method_call(self, call);
    }
}

fn module_path<'a>(paths: &'a BTreeMap<&Path, Names>, path: &str) -> Result<&'a str, String> {
    let Some(set) = paths.get(Path::new(path)) else {
        return Err(format!("{path}: no production library path"));
    };
    set.first()
        .filter(|_| set.len() == 1)
        .map(String::as_str)
        .ok_or_else(|| format!("{path}: ambiguous library paths {set:?}"))
}

fn declared(contracts: &Contracts, units: &BTreeMap<String, Scope>) -> Result<Index, String> {
    let mut index: Index = units
        .iter()
        .filter(|(_, s)| s.kind == "implementation-contract")
        .map(|(unit, _)| (unit.clone(), BTreeMap::new()))
        .collect();
    for (domain, layer) in &contracts.layers {
        for (binding, sites) in &layer.callers {
            let error = || {
                format!(
                    "{domain}: expected a pinned executable and a distinct production source for {binding}"
                )
            };
            let (unit, symbol) = binding.split_once('#').ok_or_else(error)?;
            if sites.is_empty()
                || !layer.units.contains(unit)
                || !units
                    .get(unit)
                    .is_some_and(|s| s.executable_names().any(|name| name == symbol))
                || sites.iter().any(|site| {
                    !site.split_once("::").is_some_and(|(path, f)| {
                        path != unit && layer.sources.contains(path) && !f.is_empty()
                    })
                })
            {
                return Err(error());
            }
            if index
                .get_mut(unit)
                .ok_or_else(error)?
                .insert(symbol.to_owned(), sites.clone())
                .is_some()
            {
                return Err(format!(
                    "duplicate production caller declaration for {binding}"
                ));
            }
        }
    }
    Ok(index)
}

pub(super) fn check(
    root: &Path,
    graph: &ModuleGraph<'_>,
    contracts: &Contracts,
    units: &BTreeMap<String, Scope>,
    base: Option<&str>,
) -> Result<Index, String> {
    let index = declared(contracts, units)?;
    if let Some(base) = base {
        require_new_callers(root, base, &index)?;
    }
    let modules = graph.library_paths();
    let mut files = BTreeMap::new();
    for (unit, symbols) in &index {
        for (symbol, sites) in symbols {
            let target = format!("{}::{symbol}", module_path(&modules, unit)?);
            for site in sites {
                let (path, f) = site.split_once("::").ok_or("missing caller")?;
                let module = module_path(&modules, path)?;
                let file = match files.entry(path) {
                    std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::btree_map::Entry::Vacant(e) => e.insert(
                        production_source(&read(&root.join(path))?)
                            .map_err(|error| format!("{path}: {error}"))?,
                    ),
                };
                if !Calls::extract(file, module, f).is_some_and(|names| names.contains(&target)) {
                    return Err(format!(
                        "{site}: missing or ambiguous production call to {target} ({unit})"
                    ));
                }
            }
        }
    }
    Ok(index)
}

fn require_new_callers(root: &Path, base: &str, index: &Index) -> Result<(), String> {
    #[derive(serde::Deserialize)]
    struct Inventory {
        modules: Names,
    }
    let previous = base_blob(root, base, VERUS_MANIFEST_PATH)?
        .map(|raw| serde_json::from_str::<Inventory>(&raw).map(|manifest| manifest.modules))
        .transpose()
        .map_err(|e| format!("{VERUS_MANIFEST_PATH}: {e}"))?
        .unwrap_or_default();
    for (unit, functions) in index {
        if functions.is_empty() && !previous.contains(unit) {
            return Err(format!(
                "{unit}: a new implementation proof requires a production caller"
            ));
        }
    }
    Ok(())
}

#[test]
fn anchors_require_direct_calls_in_the_named_production_body() -> Result<(), syn::Error> {
    let calls = |source: &str| {
        let file = production_source(source)?;
        Ok::<_, syn::Error>(
            Calls::extract(&file, "engine::actions::check", "admit")
                .is_some_and(|targets| targets.contains("engine::actions::gate::permit")),
        )
    };
    for source in [
        "fn admit() { super::gate::permit(); }",
        "use super::gate::{self as g}; fn admit() { g::permit(); }",
        "use crate::actions::gate::permit as allow; fn admit() { allow(); }",
        "#[cfg(feature = \"cedar\")] fn admit() { crate::actions::gate::permit(); }",
    ] {
        assert!(calls(source)?, "{source}");
    }
    for source in [
        "fn admit() {} fn decoy() { super::gate::permit(); }",
        "fn admit() { fn unused() { super::gate::permit(); } }",
        "fn admit() { #[cfg(test)] super::gate::permit(); }",
        "fn admit() { #[cfg(verus_keep_ghost)] super::gate::permit(); }",
        "#[cfg(kani)] fn admit() { super::gate::permit(); }",
        "#[cfg(test)] fn admit() { super::gate::permit(); }",
        "fn admit() { other::gate::permit(); }",
        "use super::wrong as gate; fn admit() { gate::permit(); }",
        "use super::gate::permit; fn admit(permit: fn()) { permit(); }",
        "use super::gate::permit; fn admit() { let permit = || (); permit(); }",
        "use super::gate as g; fn admit() { use other as g; g::permit(); }",
        "use super::gate as g; fn admit() { mod g {} g::permit(); }",
        "fn admit() { read!(super::gate::permit()); }",
        "fn admit() { super::gate::permit(); } fn admit() {}",
    ] {
        assert!(!calls(source)?, "{source}");
    }
    Ok(())
}

#[test]
fn field_methods_need_the_declared_type_and_owner() -> Result<(), syn::Error> {
    let source = "use crate::limits::Fuel; struct Meter { state: Fuel } impl Meter { fn charge(&mut self) { self.state.charge(); } }";
    let refers = |source: &str| {
        let file = production_source(source)?;
        Ok::<_, syn::Error>(
            Calls::extract(&file, "engine::budget", "Meter::charge")
                .is_some_and(|targets| targets.contains("engine::limits::Fuel::charge")),
        )
    };
    assert!(refers(source)?);
    for (from, to) in [
        ("crate::limits", "crate::test_double"),
        ("impl Meter", "impl Other"),
        ("state: Fuel", "state: Other"),
        ("self.state", "other.state"),
        ("state.charge", "state.skip"),
    ] {
        assert!(!refers(&source.replace(from, to))?);
    }
    Ok(())
}
