use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use serde::Deserialize;
use serde_json::Value;

use crate::ci::cache::Summaries;
use crate::soundness_guards::VERUS_MANIFEST_PATH;
use crate::workspace_policy::{Findings, read};
use crate::{Violation, violation};

#[derive(Deserialize)]
struct Domain {
    features: Vec<Feature>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Feature {
    id: String,
    surfaces: Vec<String>,
    evidence_tier: Tier,
    evidence_scope: Option<String>,
    invariants: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Tier {
    CheckedProof,
    ExhaustiveFinite,
    Bounded,
    RuntimeEnforced,
    E2eDriven,
    Unverified,
}

fn names(root: &Path, file: &str, pointer: &str) -> Result<BTreeSet<String>, String> {
    let doc: Value = serde_json::from_str(&read(&root.join(file))?)
        .map_err(|error| format!("{file}: {error}"))?;
    let entries = doc
        .pointer(pointer)
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .ok_or_else(|| format!("{file}: missing {pointer}"))?;
    entries
        .iter()
        .map(|name| {
            name.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{file}: invalid name in {pointer}"))
        })
        .collect()
}

fn identifier(token: Option<&TokenTree>, expected: &str) -> bool {
    matches!(token, Some(TokenTree::Ident(name)) if name == expected)
}

fn proof_start(tokens: &[TokenTree], index: usize, symbol: &str) -> bool {
    let Some(tail) = tokens.get(index..) else {
        return false;
    };
    matches!(tail, [TokenTree::Ident(proof), TokenTree::Ident(function), TokenTree::Ident(name), ..]
        if proof == "proof" && function == "fn" && name == symbol)
}

pub(crate) fn item_starts_after(tokens: &[TokenTree]) -> bool {
    let mut tail = tokens;
    while let [
        TokenTree::Punct(hash),
        TokenTree::Group(attribute),
        rest @ ..,
    ] = tail
    {
        if hash.as_char() != '#' || attribute.delimiter() != Delimiter::Bracket {
            break;
        }
        tail = rest;
    }
    if let [
        TokenTree::Ident(public),
        TokenTree::Group(visibility),
        rest @ ..,
    ] = tail
    {
        if public == "pub" && visibility.delimiter() == Delimiter::Parenthesis {
            tail = rest;
        }
    } else if let [TokenTree::Ident(public), rest @ ..] = tail
        && public == "pub"
    {
        tail = rest;
    }
    while let [TokenTree::Ident(modifier), rest @ ..] = tail
        && matches!(
            modifier.to_string().as_str(),
            "broadcast" | "closed" | "open" | "uninterp" | "opaque"
        )
    {
        tail = rest;
    }
    [
        "proof", "spec", "fn", "struct", "enum", "type", "const", "static", "use", "trait", "impl",
    ]
    .iter()
    .any(|name| identifier(tail.first(), name))
}

fn has_excluded_attribute(tokens: &[TokenTree], proof: usize) -> bool {
    let Some(mut prefix) = tokens.get(..proof) else {
        return true;
    };
    if let Some((TokenTree::Ident(modifier), rest)) = prefix.split_last()
        && modifier == "broadcast"
    {
        prefix = rest;
    }
    if let Some((TokenTree::Group(visibility), rest)) = prefix.split_last()
        && visibility.delimiter() == Delimiter::Parenthesis
        && matches!(rest.split_last(), Some((TokenTree::Ident(public), _)) if public == "pub")
    {
        prefix = rest
            .split_last()
            .map_or(&[], |(_, before_public)| before_public);
    }
    if matches!(prefix.last(), Some(TokenTree::Ident(public)) if public == "pub") {
        prefix = prefix.split_last().map_or(&[], |(_, rest)| rest);
    }
    while let Some((TokenTree::Group(attribute), before_attribute)) = prefix.split_last() {
        if attribute.delimiter() != Delimiter::Bracket {
            break;
        }
        let Some((TokenTree::Punct(hash), before_hash)) = before_attribute.split_last() else {
            break;
        };
        if hash.as_char() != '#' {
            break;
        }
        if attribute.stream().into_iter().any(|token| {
            matches!(token, TokenTree::Ident(name)
                if name == "cfg" || name == "cfg_attr" || name == "test"
                    || name == "external" || name == "external_body")
        }) {
            return true;
        }
        prefix = before_hash;
    }
    false
}

pub(crate) fn theorem_statement(
    file: &syn::File,
    symbol: &str,
) -> Option<proc_macro2::TokenStream> {
    if !super::implementation(&file.attrs) {
        return None;
    }
    let mut matches = Vec::new();
    for item in &file.items {
        let syn::Item::Macro(item) = item else {
            continue;
        };
        if !item.mac.path.is_ident("verus") || !super::implementation(&item.attrs) {
            continue;
        }
        let tokens: Vec<_> = item.mac.tokens.clone().into_iter().collect();
        for (index, _token) in tokens.iter().enumerate() {
            if !proof_start(&tokens, index, symbol) {
                continue;
            }
            if has_excluded_attribute(&tokens, index) {
                return None;
            }
            let tail = tokens.get(index..)?;
            let prefix = tail.get(..3)?;
            let mut statement = proc_macro2::TokenStream::new();
            statement.extend(prefix.iter().cloned());
            let mut remaining = tail.get(3..)?;
            loop {
                let (next, rest) = remaining.split_first()?;
                if matches!(next, TokenTree::Punct(p) if p.as_char() == ';')
                    || identifier(Some(next), "fn")
                {
                    return None;
                }
                if matches!(next, TokenTree::Group(g) if g.delimiter() == Delimiter::Brace)
                    && (rest.is_empty() || item_starts_after(rest))
                {
                    break;
                }
                statement.extend([next.clone()]);
                remaining = rest;
            }
            if statement.is_empty() {
                return None;
            }
            matches.push(statement);
        }
    }
    (matches.len() == 1).then(|| matches.remove(0))
}

struct Registry<'a> {
    root: &'a Path,
    summaries: &'a Summaries,
    laws: &'a BTreeSet<&'a str>,
    modules: BTreeSet<String>,
    routes: crate::route_authz::Routes,
    theorems: BTreeMap<String, BTreeMap<String, String>>,
}

impl Registry<'_> {
    fn resolves(&self, reference: &str) -> Result<bool, String> {
        let Some((kind, target)) = reference.split_once(':') else {
            return Ok(false);
        };
        match kind {
            "law" => Ok(self.laws.contains(target)),
            "model" => {
                Ok(crate::proofs::enrolled_protocol(target) && self.root.join(target).is_file())
            }
            "checker" => {
                let path = Path::new(target);
                Ok(crate::production_ast::source_crate(path).is_some()
                    && self.summaries.get(path).is_some_and(|s| s.facts.production))
            }
            "theorem" => {
                let Some((path, symbol)) = target.split_once('#') else {
                    return Ok(false);
                };
                if !self.modules.contains(path) || !self.summaries.contains_key(Path::new(path)) {
                    return Ok(false);
                }
                let Some(expected) = self
                    .theorems
                    .get(path)
                    .and_then(|entries| entries.get(&format!("proof:{symbol}")))
                else {
                    return Ok(false);
                };
                let expected = expected.parse::<TokenStream>().ok();
                let source = read(&super::crate_file(self.root, Path::new(path))?)?;
                let file = syn::parse_file(&source).map_err(|error| format!("{path}: {error}"))?;
                Ok(theorem_statement(&file, symbol)
                    .zip(expected)
                    .is_some_and(|(actual, pinned)| actual.to_string() == pinned.to_string()))
            }
            _ => Ok(false),
        }
    }

    fn validate(&self, feature: &Feature, findings: &mut Vec<Violation>) -> Result<(), String> {
        let mut report = |reason: &str| {
            findings.push(violation(
                "law-feature",
                format!("{}: {reason}", feature.id),
            ));
        };
        for surface in &feature.surfaces {
            if let Some(gate) = surface.strip_prefix("gate:")
                && !crate::workspace::registered(gate)
            {
                report(&format!("unknown guard {gate}"));
            }
            if let Some(route) = surface.strip_prefix("http:")
                && !route.split_once(' ').is_some_and(|(method, path)| {
                    self.routes.keys().any(|(m, p)| m == method && p == path)
                })
            {
                report(&format!("route missing from the host table: {route}"));
            }
        }
        let mut proof = false;
        let mut model = false;
        for reference in &feature.invariants {
            if self.resolves(reference)? {
                proof |= reference.starts_with("theorem:");
                model |= reference.starts_with("model:");
            } else {
                report(&format!("unresolved evidence {reference}"));
            }
        }
        if (proof || model)
            && feature
                .evidence_scope
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
        {
            report("state the limits of the proof or model in evidenceScope");
        }
        match feature.evidence_tier {
            Tier::CheckedProof if !proof => report("checked-proof needs an enrolled theorem"),
            Tier::Bounded | Tier::ExhaustiveFinite if !model => {
                report("finite checks need an enrolled model");
            }
            Tier::CheckedProof
            | Tier::Bounded
            | Tier::ExhaustiveFinite
            | Tier::RuntimeEnforced
            | Tier::E2eDriven
            | Tier::Unverified => (),
        }
        Ok(())
    }
}

pub(super) fn check(root: &Path, summaries: &Summaries, laws: &BTreeSet<&str>) -> Findings {
    let mut findings = Vec::new();
    let raw = read(&root.join(crate::proofs::PINNED_CONTRACTS))?;
    let theorems = crate::proofs::parse_contracts(&raw)?;
    let registry = Registry {
        routes: crate::route_authz::declared_routes(root, &mut findings)?,
        root,
        summaries,
        laws,
        modules: names(root, VERUS_MANIFEST_PATH, "/modules")?,
        theorems,
    };
    for domain in names(root, "registry/features/schema.json", "/$defs/domain/enum")? {
        if domain.is_empty() || !domain.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') {
            return Err(format!("invalid feature domain {domain}"));
        }
        let path = format!("registry/features/{domain}.json");
        let doc: Domain = serde_json::from_str(&read(&super::crate_file(root, Path::new(&path))?)?)
            .map_err(|error| format!("{path}: {error}"))?;
        for feature in &doc.features {
            registry.validate(feature, &mut findings)?;
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn theorem_references_need_an_active_verus_declaration() -> Result<(), syn::Error> {
        let file = syn::parse_file(
            r#"
            #[cfg(test)] verus! { proof fn hidden() {} }
            other! { proof fn unrelated() {} }
            #[cfg(verus_keep_ghost)]
            verus! {
                #[cfg(any())] proof fn disabled() {}
                #[verifier::external_body] proof fn unchecked() {}
                #[verifier::external] proof fn trusted() {}
                proof fn bodyless();
                #[verifier::verify] proof fn enrolled<T>(value: T) {}
                #[cfg(test)] pub(crate) proof fn hidden_visibility() {}
                proof fn duplicate() {}
                proof fn duplicate() {}
                fn ordinary() { let s = "proof fn text()"; }
                pub(crate) closed spec fn predicate() {}
            }
        "#,
        )?;
        let statement = theorem_statement(&file, "enrolled")
            .ok_or_else(|| syn::Error::new(proc_macro2::Span::call_site(), "missing theorem"))?;
        let expected = "proof fn enrolled<T>(value: T)"
            .parse::<TokenStream>()
            .map_err(|error| syn::Error::new(proc_macro2::Span::call_site(), error))?;
        assert_eq!(statement.to_string(), expected.to_string());
        let changed_pin = "proof fn enrolled(value: u8)"
            .parse::<TokenStream>()
            .map_err(|error| syn::Error::new(proc_macro2::Span::call_site(), error))?;
        assert_ne!(statement.to_string(), changed_pin.to_string());
        for name in [
            "hidden",
            "unrelated",
            "disabled",
            "unchecked",
            "trusted",
            "bodyless",
            "ordinary",
            "text",
            "predicate",
            "missing",
            "hidden_visibility",
            "duplicate",
        ] {
            assert!(theorem_statement(&file, name).is_none(), "{name}");
        }
        Ok(())
    }

    #[test]
    fn stale_references_do_not_satisfy_proof_or_model_tiers() -> Result<(), String> {
        let registry = Registry {
            root: Path::new("."),
            summaries: &Summaries::default(),
            laws: &BTreeSet::from(["example"]),
            modules: BTreeSet::new(),
            routes: BTreeMap::from([(
                ("GET".into(), "/v1/definitions".into()),
                ("CellAuthz".into(), "Reads".into()),
            )]),
            theorems: BTreeMap::new(),
        };
        assert!(registry.resolves("law:example")?);
        for tier in [Tier::CheckedProof, Tier::Bounded, Tier::ExhaustiveFinite] {
            let feature = Feature {
                id: "feature".into(),
                surfaces: [
                    "gate:laws",
                    "gate:retired",
                    "http:GET /v1/definitions",
                    "http:POST /v1/definitions",
                ]
                .map(str::to_owned)
                .to_vec(),
                evidence_tier: tier,
                evidence_scope: None,
                invariants: [
                    "retired",
                    "law:absent",
                    "model:unknown.spock",
                    "theorem:removed.rs#claim",
                    "checker:missing.rs",
                ]
                .map(str::to_owned)
                .to_vec(),
            };
            let mut out = Vec::new();
            registry.validate(&feature, &mut out)?;
            assert_eq!(out.len(), 8);
        }
        Ok(())
    }
}
