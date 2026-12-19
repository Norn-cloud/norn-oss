use std::collections::BTreeMap;
use std::path::Path;

use proc_macro2::TokenStream;
use serde::Serialize;
use sha2::{Digest, Sha256};
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Attribute, Meta, Token};

use crate::production_ast::name;

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub(super) struct Obligation {
    pub(super) function: String,
    pub(super) contract: String,
    pub(super) contract_sha256: String,
}

pub(super) struct Registry(BTreeMap<String, BTreeMap<String, String>>);

impl Registry {
    pub(super) fn read(root: &Path, modules: &[String]) -> Result<Self, String> {
        let path = "crates/norn-skeleton-guard/verus-obligations.json";
        let text = crate::workspace_policy::read(&root.join(path))?;
        let source: BTreeMap<String, BTreeMap<String, String>> =
            serde_json::from_str(&text).map_err(|error| format!("{path}: {error}"))?;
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
        let actual = collect(module, source)?;
        if actual.len() != expected.len() {
            return Err(format!(
                "{module}: expected {} named contracts, found {}",
                expected.len(),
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
        let digest = hex::encode(Sha256::digest(canonical.as_bytes()));
        let obligation = Obligation {
            function: function.clone(),
            contract: canonical,
            contract_sha256: digest,
        };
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

fn relative_module(path: &str) -> Result<(), String> {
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

fn collect(module: &str, source: &str) -> Result<Vec<Obligation>, String> {
    relative_module(module)?;
    let file = syn::parse_file(source).map_err(|error| format!("{module}: {error}"))?;
    let mut functions = Functions::new();
    functions.visit_file(&file);
    if let Some(error) = functions.error {
        return Err(format!("{module}: {error}"));
    }
    Ok(functions.obligations.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::{Registry, collect};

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
            source.replace("verus_keep_ghost", "other_cfg"),
            format!("{source} {source}"),
            format!("mod other {{ {source} }}"),
            format!("impl Extension for &'static str {{ {source} }}"),
        ] {
            assert!(registry.check(path, &changed).is_err());
        }
        assert!(collect("../crates/norn-kernel/src/example.rs", &source).is_err());
    }
}
