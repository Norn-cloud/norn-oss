//! Production wiring facts for the anti-shelfware `[[datalog_law]]` rules.
//!
//! Every fact comes from a production module of a `crates/*/src` tree, never
//! from `#[cfg(test)]`/`#[cfg(kani)]` items, test-only module files, `tests/`,
//! `benches/` or `examples/`:
//!
//! - `ext_slot_literal(crate, slot)`: a `"norn.<ident>/<major>.<minor>.<patch>"`
//!   string literal, also inside macro invocations;
//! - `trait_default_hook(crate, trait, method)`: a non-private trait method whose
//!   default body is a trivial fallback (`None`, `false`, `Ok(<trivial>)`,
//!   `Default::default()`, an empty collection);
//! - `trait_hook_called(crate, method)`: a `.method(..)` call of a hook name;
//! - `trait_prod_override(crate, trait, method)`: a method of an
//!   `impl Trait for Type` block;
//! - `prod_code_uses_crate(from, to)`: a `use`, path or macro reference whose
//!   first segment is another `norn_*` crate;
//! - `runtime_entry(crate)`: the runtime crates of `RUNTIMES`.

use std::borrow::Borrow;
use std::collections::BTreeSet;

use datafox::{InMemoryStorage, Value};
use proc_macro2::{TokenStream, TokenTree};
use serde::{Deserialize, Serialize};
use syn::visit::{self, Visit};
use syn::{Expr, ImplItem, Pat, Stmt, TraitItem, Visibility};

use crate::production_ast::{
    ModuleGraph, imports, name, node_is_production, production_members, production_node,
    source_crate,
};
use crate::runtime_reachability::RUNTIMES;

const EMPTY_COLLECTIONS: [&str; 6] = [
    "Vec", "BTreeMap", "BTreeSet", "HashMap", "HashSet", "String",
];

/// Wiring facts of one production source file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Wiring {
    slots: BTreeSet<String>,
    hooks: BTreeSet<(String, String)>,
    calls: BTreeSet<String>,
    overrides: BTreeSet<(String, String)>,
    uses: BTreeSet<String>,
}

impl Wiring {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn slot(&mut self, text: &str) {
        if is_slot(text) {
            self.slots.insert(text.to_owned());
        }
    }

    fn crate_ref(&mut self, ident: &str) {
        if ident.starts_with("norn_") {
            self.uses.insert(ident.replace('_', "-"));
        }
    }

    fn tokens(&mut self, tokens: TokenStream) {
        for token in tokens {
            match token {
                TokenTree::Group(group) => self.tokens(group.stream()),
                TokenTree::Ident(ident) => self.crate_ref(&ident.to_string()),
                TokenTree::Literal(literal) => {
                    if let Ok(text) = syn::parse2::<syn::LitStr>(TokenTree::Literal(literal).into())
                    {
                        self.slot(&text.value());
                    }
                }
                TokenTree::Punct(_) => {}
            }
        }
    }
}

fn is_slot(text: &str) -> bool {
    let Some((ident, version)) = text
        .strip_prefix("norn.")
        .and_then(|rest| rest.split_once('/'))
    else {
        return false;
    };
    let parts: Vec<&str> = version.split('.').collect();
    ident
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && ident.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

fn trivial(expr: &Expr) -> bool {
    match expr {
        Expr::Lit(lit) => matches!(&lit.lit, syn::Lit::Bool(value) if !value.value),
        Expr::Path(path) => path.path.is_ident("None"),
        Expr::Paren(inner) => trivial(&inner.expr),
        Expr::Macro(mac) => mac.mac.path.is_ident("vec") && mac.mac.tokens.is_empty(),
        Expr::Tuple(tuple) => tuple.elems.is_empty(),
        Expr::Call(call) => {
            let Expr::Path(func) = call.func.as_ref() else {
                return false;
            };
            let segments: Vec<String> = func.path.segments.iter().map(|s| name(&s.ident)).collect();
            match (segments.as_slice(), call.args.first(), call.args.len()) {
                ([ok], Some(arg), 1) if ok == "Ok" => trivial(arg),
                ([owner, method], None, 0) => {
                    (owner == "Default" && method == "default")
                        || (method == "new" && EMPTY_COLLECTIONS.contains(&owner.as_str()))
                }
                _ => false,
            }
        }
        Expr::Array(_)
        | Expr::Assign(_)
        | Expr::Async(_)
        | Expr::Await(_)
        | Expr::Binary(_)
        | Expr::Block(_)
        | Expr::Break(_)
        | Expr::Cast(_)
        | Expr::Closure(_)
        | Expr::Const(_)
        | Expr::Continue(_)
        | Expr::Field(_)
        | Expr::ForLoop(_)
        | Expr::Group(_)
        | Expr::If(_)
        | Expr::Index(_)
        | Expr::Infer(_)
        | Expr::Let(_)
        | Expr::Loop(_)
        | Expr::Match(_)
        | Expr::MethodCall(_)
        | Expr::Range(_)
        | Expr::RawAddr(_)
        | Expr::Reference(_)
        | Expr::Repeat(_)
        | Expr::Return(_)
        | Expr::Struct(_)
        | Expr::Try(_)
        | Expr::TryBlock(_)
        | Expr::Unary(_)
        | Expr::Unsafe(_)
        | Expr::Verbatim(_)
        | Expr::While(_)
        | Expr::Yield(_)
        | _ => false,
    }
}

fn trivial_body(block: &syn::Block) -> bool {
    let Some((Stmt::Expr(last, None), rest)) = block.stmts.split_last() else {
        return false;
    };
    trivial(last)
        && rest
            .iter()
            .all(|stmt| matches!(stmt, Stmt::Local(local) if matches!(local.pat, Pat::Wild(_))))
}

impl<'ast> Visit<'ast> for Wiring {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();

    fn visit_lit_str(&mut self, lit: &'ast syn::LitStr) {
        self.slot(&lit.value());
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.tokens(mac.tokens.clone());
        visit::visit_macro(self, mac);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        if path.segments.len() >= 2
            && let Some(first) = path.segments.first()
        {
            self.crate_ref(&name(&first.ident));
        }
        visit::visit_path(self, path);
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        imports(&item.tree, &mut Vec::new(), &mut |path, _| {
            if let Some(first) = path.first() {
                self.crate_ref(first);
            }
        });
    }

    fn visit_item_extern_crate(&mut self, item: &'ast syn::ItemExternCrate) {
        self.crate_ref(&name(&item.ident));
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        self.calls.insert(name(&call.method));
        visit::visit_expr_method_call(self, call);
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        if !matches!(item.vis, Visibility::Inherited) {
            for member in item
                .items
                .iter()
                .filter(|member| node_is_production(*member))
            {
                if let TraitItem::Fn(func) = member
                    && func.default.as_ref().is_some_and(trivial_body)
                {
                    self.hooks
                        .insert((name(&item.ident), name(&func.sig.ident)));
                }
            }
        }
        visit::visit_item_trait(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        if let Some((_, path, _)) = &item.trait_
            && let Some(last) = path.segments.last()
        {
            for member in item
                .items
                .iter()
                .filter(|member| node_is_production(*member))
            {
                if let ImplItem::Fn(func) = member {
                    self.overrides
                        .insert((name(&last.ident), name(&func.sig.ident)));
                }
            }
        }
        visit::visit_item_impl(self, item);
    }
}

/// The wiring facts `syntax` holds outside test code.
pub(crate) fn summarize(syntax: &syn::File) -> Wiring {
    let mut wiring = Wiring::default();
    wiring.visit_file(syntax);
    wiring
}

fn insert<W: Borrow<Wiring>>(storage: &mut InMemoryStorage, files: &[(&str, W)]) {
    let hooks: BTreeSet<&str> = files
        .iter()
        .flat_map(|(_, wiring)| {
            Borrow::<Wiring>::borrow(wiring)
                .hooks
                .iter()
                .map(|(_, method)| method.as_str())
        })
        .collect();
    let mut facts: BTreeSet<(&str, Vec<&str>)> = RUNTIMES
        .iter()
        .map(|entry| ("runtime_entry", vec![*entry]))
        .collect();
    for (krate, wiring) in files {
        let (krate, wiring) = (*krate, Borrow::<Wiring>::borrow(wiring));
        facts.extend(
            wiring
                .slots
                .iter()
                .map(|slot| ("ext_slot_literal", vec![krate, slot.as_str()])),
        );
        for (relation, set) in [
            ("trait_default_hook", &wiring.hooks),
            ("trait_prod_override", &wiring.overrides),
        ] {
            facts.extend(
                set.iter().map(|(owner, method)| {
                    (relation, vec![krate, owner.as_str(), method.as_str()])
                }),
            );
        }
        facts.extend(
            wiring
                .calls
                .iter()
                .filter(|method| hooks.contains(method.as_str()))
                .map(|method| ("trait_hook_called", vec![krate, method.as_str()])),
        );
        facts.extend(
            wiring
                .uses
                .iter()
                .filter(|to| to.as_str() != krate)
                .map(|to| ("prod_code_uses_crate", vec![krate, to.as_str()])),
        );
    }
    for (relation, tuple) in facts {
        storage.insert(relation, tuple.into_iter().map(Value::string).collect());
    }
}

/// Insert the wiring facts of every production file `graph` reaches.
pub(crate) fn load(graph: &ModuleGraph<'_>, storage: &mut InMemoryStorage) {
    let files: Vec<(&str, &Wiring)> = graph
        .production_files()
        .keys()
        .filter_map(|path| Some((source_crate(path)?, &graph.file(path)?.facts.wiring)))
        .collect();
    insert(storage, &files);
}

#[cfg(test)]
mod tests {
    use datafox::{InMemoryStorage, Value};
    use std::collections::BTreeSet;
    const LAWS: &str = include_str!("../../../LAWS.toml");
    const WORLD: [&str; 8] = [
        "norn-cli|use norn_kernel::r; fn f() { norn_checker::c(); norn_authoring::a(); }",
        "norn-cli|#[cfg(test)] mod t { use norn_foo::f; impl Auth for X { fn hook() {} } }",
        r#"norn-authoring|const S: &str = "norn.v2/1.0.0";"#,
        r#"norn-checker|fn c() { json!({ "norn.v2/1.0.0": 1 }); }"#,
        r#"norn-kernel|const S: &str = "norn.v2/1.0.0";"#,
        "norn-kernel|pub trait Auth { fn hook(&self) -> Result<(), u8> { Ok(()) } }",
        "norn-kernel|fn r(a: &dyn Auth, norn_foo: u8) { let _ = (a.hook(), norn_foo); }",
        "norn-foo|pub fn f() {}",
    ];
    const HOOK: &str = "Auth -> hook";
    const FOO: &str = "norn-foo";
    const CHECKER: &str = "norn.v2/1.0.0 -> norn-checker";
    const KERNEL: &str = "norn.v2/1.0.0 -> norn-kernel";
    #[test]
    #[rustfmt::skip]
    fn laws_catch_orphan_slots_dead_hooks_and_test_only_crates() -> Result<(), Box<dyn std::error::Error>> {
        for (from, to) in [("waived(\"norn-mc", "waived(\"norn-x"), ("waived(\"norn-mc\").", "waived(C) :- c(C)."), ("crate(\"norn-kpi-bench\").", "crate(C) :- c(C).")] {
            assert_eq!(crate::laws::monotonic(LAWS, &LAWS.replacen(from, to, 1))?.len(), 1);
        }
        let laws = toml::from_str(LAWS)?;
        let parse = |src: &str| syn::parse_file(src).map(|file| super::summarize(&file));
        let s = |text: &str| Value::string(text);
        let cases: [(&[usize], &str, &[&str]); 5] = [
            (&[], "", &[HOOK, FOO]),
            (&[3], "", &[HOOK, FOO, CHECKER]),
            (&[4], "", &[HOOK, FOO, KERNEL]),
            (&[], "impl Auth for X { fn hook() {} }", &[FOO]),
            (&[], "fn g() { norn_foo::f(); }", &[HOOK]),
        ];
        for (drop, extra, want) in cases {
            let mut files = vec![("norn-cli", parse(extra)?)];
            for (_, file) in WORLD.iter().enumerate().filter(|(i, _)| !drop.contains(i)) {
                let (krate, src) = file.split_once('|').ok_or("world")?;
                files.push((krate, parse(src)?));
            }
            let mut storage = InMemoryStorage::new();
            for krate in ["norn-kernel", "norn-checker"] {
                storage.insert("crate_ring", vec![s(krate), s("Zero")]);
            }
            for (krate, _) in &files {
                storage.insert("norn_crate", vec![s(krate)]);
            }
            super::insert(&mut storage, &files);
            let got: BTreeSet<String> = crate::datalog_laws::evaluate(&laws, &storage)?
                .into_iter()
                .filter_map(|v| Some(v.message.split_once("violated by ")?.1.to_owned()))
                .collect();
            assert_eq!(got.into_iter().collect::<Vec<_>>(), want, "{drop:?} {extra}");
        }
        Ok(())
    }
}
