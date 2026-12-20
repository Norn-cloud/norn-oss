use std::collections::BTreeMap;
use std::path::Path;

use syn::{ImplItem, Item, TraitItem};

use crate::production_ast::{name, node_is_production, production, source_crate};
use crate::proofs;
use crate::workspace_policy::read;

use super::{Contracts, Domain, Manifest, Names};

fn is_rust(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|ext| ext == "rs")
}

fn is_production_rust(path: &str) -> bool {
    is_rust(path) && source_crate(Path::new(path)).is_some()
}

fn bridge_domains(manifest: &Manifest) -> Result<Names, String> {
    let mut domains = Names::new();
    for (id, files) in &manifest.proof_inputs {
        if manifest.links.contains_key(id) && files.iter().any(|file| is_rust(file)) {
            let (provider, consumer) = super::endpoints(id)?;
            domains.insert(provider.to_owned());
            domains.insert(consumer.to_owned());
        }
    }
    Ok(domains)
}

pub(super) fn candidate_paths(
    manifest: &Manifest,
    contracts: &Contracts,
    scopes: &BTreeMap<String, proofs::Scope>,
) -> Result<BTreeMap<String, Names>, String> {
    let mut by_domain = BTreeMap::new();
    for id in bridge_domains(manifest)? {
        let mut paths = Names::new();
        if let Some(layer) = contracts.layers.get(&id) {
            for path in &layer.sources {
                if is_production_rust(path) {
                    paths.insert(path.clone());
                }
            }
            for unit_name in &layer.units {
                let unit = scopes
                    .get(unit_name)
                    .ok_or_else(|| format!("unknown proof {unit_name}"))?;
                for input in &unit.inputs {
                    let path = input.to_str().ok_or("non-UTF8 proof input")?;
                    if is_production_rust(path) {
                        paths.insert(path.to_owned());
                    }
                }
            }
        }
        for (prefix, owner) in &manifest.owners {
            if *owner == id && is_production_rust(prefix) {
                paths.insert(prefix.clone());
            }
        }
        by_domain.insert(id, paths);
    }
    for cert in contracts.journey_certificates.values() {
        for site in &cert.dispatch_chain {
            if let Some((path, _)) = site.split_once("::")
                && is_production_rust(path)
                && let Some(owner) = manifest.owner(path)
            {
                by_domain
                    .entry(owner.clone())
                    .or_default()
                    .insert(path.to_owned());
            }
        }
    }
    Ok(by_domain)
}

fn collect_items(items: &[Item], prefix: &str, out: &mut Vec<String>) {
    for item in items.iter().filter(|item| node_is_production(*item)) {
        if let Item::Fn(function) = item {
            out.push(format!("{prefix}{}", name(&function.sig.ident)));
        } else if let Item::Mod(module) = item
            && let Some((_, nested)) = &module.content
        {
            collect_items(nested, &format!("{prefix}{}::", name(&module.ident)), out);
        } else if let Item::Impl(implementation) = item
            && let syn::Type::Path(ty) = &*implementation.self_ty
            && let Some(segment) = ty.path.segments.last()
        {
            let owner = name(&segment.ident);
            for member in &implementation.items {
                if let ImplItem::Fn(method) = member
                    && node_is_production(member)
                {
                    out.push(format!("{prefix}{owner}::{}", name(&method.sig.ident)));
                }
            }
        } else if let Item::Trait(definition) = item {
            let owner = name(&definition.ident);
            for member in &definition.items {
                if let TraitItem::Fn(method) = member
                    && method.default.is_some()
                    && node_is_production(member)
                {
                    out.push(format!("{prefix}{owner}::{}", name(&method.sig.ident)));
                }
            }
        }
    }
}

fn extract(source: &str) -> Result<Vec<String>, String> {
    let file = syn::parse_file(source).map_err(|error| error.to_string())?;
    if !production(&file.attrs) {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    collect_items(&file.items, "", &mut names);
    names.sort();
    Ok(names)
}

pub(super) fn index(
    root: &Path,
    candidates: &BTreeMap<String, Names>,
    domains: &BTreeMap<String, Domain>,
) -> Result<BTreeMap<String, Vec<String>>, String> {
    let mut files = Names::new();
    for (id, paths) in candidates {
        let Some(domain) = domains.get(id) else {
            continue;
        };
        for path in paths {
            if domain.inputs.contains_key(path) {
                files.insert(path.clone());
            }
        }
    }
    let mut result = BTreeMap::new();
    for path in files {
        let text = read(&root.join(&path))?;
        let functions = extract(&text).map_err(|error| format!("{path}: {error}"))?;
        result.insert(path, functions);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::{Manifest, bridge_domains, extract, is_production_rust};

    #[test]
    fn production_signatures_are_bound_to_their_owners() -> Result<(), String> {
        let source = r#"
            const TEXT: &str = "fn dummy() {}";
            const BLOCK: () = { fn nested_in_const() {} };
            #[doc = "fn in_doc_attr() {}"]
            pub fn alpha() { fn nested_in_fn() {} }
            pub const fn r#match() -> u8 { 1 }
            #[test] fn unit_test() {}
            #[cfg(test)] fn cfg_test_helper() {}
            #[cfg(kani)] fn kani_harness() {}
            #[cfg(all(test, unix))] fn all_test_helper() {}
            #[cfg(test)] mod tests { fn test_mod_fn() {} }
            mod inner { pub async fn inner_fn() {} }
            struct Left;
            struct Right;
            impl Left {
                pub fn shared(&self) { fn nested_in_method() {} }
                #[cfg(test)] fn test_only_method(&self) {}
            }
            impl crate::Right { fn shared(&self) {} }
            #[cfg(test)] impl Right { fn cfg_test_impl_method(&self) {} }
            trait Contract {
                fn declaration(&self);
                fn shared(&self) -> bool { false }
                #[cfg(test)] fn test_default(&self) {}
            }
            impl Contract for Left { fn declaration(&self) {} }
            unsafe extern "C" { fn foreign_sig(); }
            verus! { spec fn ghost_spec() -> bool { true } }
        "#;
        assert_eq!(
            extract(source)?,
            [
                "Contract::shared",
                "Left::declaration",
                "Left::shared",
                "Right::shared",
                "alpha",
                "inner::inner_fn",
                "match"
            ]
        );
        assert_eq!(
            extract("#![cfg(test)]\npub fn only_for_tests() {}")?,
            Vec::<String>::new()
        );
        Ok(())
    }

    #[test]
    fn bridge_domains_follow_rust_link_proof_inputs() -> Result<(), String> {
        let manifest = Manifest::parse(
            r#"
version = 1
[owners]
"crates/norn-cell/src" = "durable"
"crates/norn-api/src/authz.rs" = "authority"
"crates/norn-cell/src/search" = "derived"
"crates/norn-kernel/src" = "commit"
[proof_inputs]
commit = ["verification/engine/layer_only.rs"]
"durable->authority" = ["verification/engine/bridge.rs"]
"authority->commit" = ["verification/assurance/Proof.lean"]
[links."durable->authority"]
provides = ["classification-version"]
consumed_by = ["default-denial"]
handoff = "A Rust-bridged handoff."
[links."authority->commit"]
provides = ["default-denial"]
consumed_by = ["atomic-publication"]
handoff = "A Lean-only handoff."
"#,
        )?;
        let selected: Vec<_> = bridge_domains(&manifest)?.into_iter().collect();
        assert_eq!(selected, vec!["authority", "durable"]);
        assert!(is_production_rust("crates/norn-cell/src/model.rs"));
        assert!(!is_production_rust(
            "verification/engine/marking_to_grid.rs"
        ));
        assert!(!is_production_rust("crates/norn-cell/src/tests/fixture.rs"));
        assert!(!is_production_rust("crates/norn-cli/build.rs"));
        Ok(())
    }
}
