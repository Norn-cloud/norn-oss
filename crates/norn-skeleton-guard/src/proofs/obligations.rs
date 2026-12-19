use std::collections::BTreeMap;
use std::path::Path;

use proc_macro2::TokenStream;
use serde::Serialize;
use sha2::{Digest, Sha256};
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Attribute, Meta, Token};

use crate::production_ast::name;

#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum QueryMode {
    Exec,
    Proof,
}

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub(super) struct Obligation {
    pub(super) mode: QueryMode,
    pub(super) function: String,
    pub(super) contract: String,
    pub(super) contract_sha256: String,
}

impl Obligation {
    fn new(mode: QueryMode, function: String, contract: String) -> Self {
        let contract_sha256 = hex::encode(Sha256::digest(contract.as_bytes()));
        Self {
            mode,
            function,
            contract,
            contract_sha256,
        }
    }
}

pub(super) struct Registry(BTreeMap<String, BTreeMap<String, String>>);

impl Registry {
    pub(super) fn read(root: &Path, modules: &[String]) -> Result<Self, String> {
        let path = super::PINNED_CONTRACTS;
        let text = crate::workspace_policy::read(&root.join(path))?;
        let source = super::parse_contracts(&text)?;
        if source.len() != modules.len()
            || modules
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != modules.len()
            || modules
                .iter()
                .any(|key| source.get(key).is_none_or(BTreeMap::is_empty))
        {
            return Err(format!(
                "{path}: every registered module needs a nonempty named contract set"
            ));
        }
        Ok(Self(source))
    }

    pub(super) fn check(&self, module: &str, source: &str) -> Result<Vec<Obligation>, String> {
        let expected = self
            .0
            .get(module)
            .ok_or_else(|| format!("{module}: no registered executable obligations"))?;
        relative_module(module)?;
        let file = syn::parse_file(source).map_err(|error| format!("{module}: {error}"))?;
        let mut actual = collect(module, &file)?;
        let executable_count = expected
            .keys()
            .filter(|key| !key.starts_with("proof:"))
            .count();
        if actual.is_empty() || actual.len() != executable_count {
            return Err(format!(
                "{module}: expected {executable_count} executable contracts, found {}",
                actual.len()
            ));
        }
        for item in &actual {
            let raw = expected
                .get(&item.function)
                .ok_or_else(|| format!("{module}: unregistered contract for {}", item.function))?;
            let tokens = raw
                .parse::<TokenStream>()
                .map_err(|error| format!("{module}: invalid pinned contract: {error}"))?;
            if item.contract != format!("verus_spec({tokens})") {
                return Err(format!(
                    "{module}: changed postcondition for {}",
                    item.function
                ));
            }
        }
        for (key, statement) in expected {
            if let Some(symbol) = key.strip_prefix("proof:") {
                let found = crate::laws::theorem_statement(&file, symbol)
                    .ok_or_else(|| format!("{module}: missing or ambiguous theorem {symbol}"))?
                    .to_string();
                let pinned = statement
                    .parse::<TokenStream>()
                    .map_err(|error| format!("{module}: malformed theorem {symbol}: {error}"))?;
                if found != pinned.to_string() {
                    return Err(format!("{module}: changed statement for theorem {symbol}"));
                }
                actual.push(Obligation::new(QueryMode::Proof, symbol.to_owned(), found));
            }
        }
        Ok(actual)
    }
}

struct Functions {
    owners: Vec<String>,
    obligations: BTreeMap<String, Obligation>,
    error: Option<String>,
}

impl Functions {
    fn new() -> Self {
        Self {
            owners: Vec::new(),
            obligations: BTreeMap::new(),
            error: None,
        }
    }

    fn function(&mut self, attrs: &[Attribute], ident: &syn::Ident) {
        let mut specs = Vec::new();
        for attr in attrs {
            if !attr.path().is_ident("cfg_attr") {
                continue;
            }
            let syn::Meta::List(list) = &attr.meta else {
                continue;
            };
            match list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated) {
                Ok(metas) => {
                    let has_contract = metas
                        .iter()
                        .any(|meta| matches!(meta, Meta::List(inner) if inner.path.is_ident("verus_spec")));
                    if has_contract
                        && !metas
                            .first()
                            .is_some_and(|predicate| predicate.path().is_ident("verus_keep_ghost"))
                    {
                        self.error = Some(format!(
                            "{ident} verus_spec is not gated by verus_keep_ghost"
                        ));
                        return;
                    }
                    specs.extend(metas.into_iter().filter(|meta| {
                        matches!(meta, Meta::List(inner) if inner.path.is_ident("verus_spec"))
                    }));
                }
                Err(error) => {
                    self.error = Some(format!("malformed cfg_attr: {error}"));
                    return;
                }
            }
        }
        if specs.is_empty() {
            return;
        }
        if attrs.iter().any(|attr| attr.path().is_ident("cfg")
            || matches!(&attr.meta, Meta::List(list) if list.path.is_ident("cfg_attr")
                && list.tokens.clone().into_iter().any(|token|
                    matches!(token, proc_macro2::TokenTree::Ident(name) if name == "cfg" || name == "cfg_attr"))))
        {
            self.error = Some(format!("{ident} has a conditional implementation"));
            return;
        }
        if specs.len() != 1 {
            self.error = Some(format!("{ident} has multiple verus_spec attributes"));
            return;
        }
        let function = self
            .owners
            .iter()
            .cloned()
            .chain(std::iter::once(name(ident)))
            .collect::<Vec<_>>()
            .join("::");
        let Some(Meta::List(spec)) = specs.first() else {
            self.error = Some(format!("{ident} has malformed verus_spec"));
            return;
        };
        let canonical = format!("verus_spec({})", spec.tokens);
        let obligation = Obligation::new(QueryMode::Exec, function.clone(), canonical);
        if self
            .obligations
            .insert(function.clone(), obligation)
            .is_some()
        {
            self.error = Some(format!("duplicate verus_spec function identity {function}"));
        }
    }
}

impl<'ast> Visit<'ast> for Functions {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        self.owners.push(name(&item.ident));
        visit::visit_item_mod(self, item);
        self.owners.pop();
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let syn::Type::Path(path) = item.self_ty.as_ref() else {
            let previous = self.obligations.len();
            visit::visit_item_impl(self, item);
            if self.obligations.len() != previous {
                self.error = Some("verus_spec impl receiver must be a named type".to_owned());
            }
            return;
        };
        let owner = path
            .path
            .segments
            .iter()
            .map(|part| name(&part.ident))
            .collect::<Vec<_>>()
            .join("::");
        self.owners.push(owner);
        visit::visit_item_impl(self, item);
        self.owners.pop();
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        self.owners.push(name(&item.ident));
        visit::visit_item_trait(self, item);
        self.owners.pop();
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.function(&item.attrs, &item.sig.ident);
        visit::visit_item_fn(self, item);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.function(&item.attrs, &item.sig.ident);
        visit::visit_impl_item_fn(self, item);
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        self.function(&item.attrs, &item.sig.ident);
        visit::visit_trait_item_fn(self, item);
    }
}

pub(super) fn relative_module(path: &str) -> Result<(), String> {
    let path = Path::new(path);
    if path.is_absolute()
        || path
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        || !path.to_string_lossy().starts_with("crates/")
        || path.extension().is_none_or(|extension| extension != "rs")
    {
        return Err("expected a normalized relative Rust path under crates/".to_owned());
    }
    Ok(())
}

fn collect(module: &str, file: &syn::File) -> Result<Vec<Obligation>, String> {
    let mut functions = Functions::new();
    functions.visit_file(file);
    if let Some(error) = functions.error {
        return Err(format!("{module}: {error}"));
    }
    Ok(functions.obligations.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::{Registry, relative_module};

    #[test]
    fn theorem_statement_is_independent_of_its_proof_body() {
        let path = "crates/norn-kernel/src/example.rs";
        let post = "r => ensures r == value,";
        let theorem = "proof fn preserves(value: u64) ensures value == value,";
        let source = format!(
            "#[cfg_attr(verus_keep_ghost, verus_spec({post}))] fn copy(value: u64) -> u64 {{ value }}
            verus! {{ {theorem} {{}} }}"
        );
        let registry = Registry(
            [(
                path.to_owned(),
                [
                    ("copy".to_owned(), post.to_owned()),
                    ("proof:preserves".to_owned(), theorem.to_owned()),
                ]
                .into(),
            )]
            .into(),
        );
        assert!(registry.check(path, &source).is_ok());
        assert!(
            registry
                .check(path, &source.replace("{}", "{ assert(value == value); }"))
                .is_ok()
        );
        for omitted in [
            source.replace("value == value", "true"),
            source.replace("preserves", "unrelated"),
            source.replace("proof fn", "spec fn"),
            source.replace("proof fn", "#[verifier::external_body] proof fn"),
        ] {
            assert!(registry.check(path, &omitted).is_err());
        }
    }

    #[test]
    fn unrelated_lemma_or_changed_attachment_cannot_replace_the_production_contract() {
        let path = "crates/norn-kernel/src/example.rs";
        let spec = "r => ensures r == value + 1,";
        let source = format!(
            "#[cfg_attr(verus_keep_ghost, verus_spec({spec}))] fn successor(value: u64) -> u64 {{ value + 1 }}
            verus! {{ proof fn unrelated() ensures true {{}} }}"
        );
        let registry = Registry(
            [(
                path.to_owned(),
                [("successor".to_owned(), spec.to_owned())].into(),
            )]
            .into(),
        );
        assert!(registry.check(path, &source).is_ok());
        let conversion =
            "impl From<Marker> for &'static str { fn from(_: Marker) -> Self { STRING } }";
        assert!(
            registry
                .check(path, &format!("{source} {conversion}"))
                .is_ok()
        );
        let stripped = source.replace(
            &format!("#[cfg_attr(verus_keep_ghost, verus_spec({spec}))]"),
            "",
        );
        for changed in [
            stripped,
            source.replace("r == value + 1", "true"),
            source.replace("successor", "other"),
            source.replace("fn successor", "#[cfg(verus_keep_ghost)] fn successor"),
            source.replace(
                "fn successor",
                "#[cfg_attr(unix, cfg(verus_keep_ghost))] fn successor",
            ),
            source.replace("verus_keep_ghost", "other_cfg"),
            format!("{source} {source}"),
            format!("mod other {{ {source} }}"),
            format!("impl Extension for &'static str {{ {source} }}"),
        ] {
            assert!(registry.check(path, &changed).is_err());
        }
        assert!(relative_module("../crates/norn-kernel/src/example.rs").is_err());
    }
}
