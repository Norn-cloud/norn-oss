use std::collections::BTreeSet;
use std::path::Path;

use proc_macro2::{Delimiter, TokenTree};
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

fn has_theorem(file: &syn::File, symbol: &str) -> bool {
    super::implementation(&file.attrs) && file.items.iter().any(|item| {
        let syn::Item::Macro(item) = item else { return false };
        if !item.mac.path.is_ident("verus") || !super::implementation(&item.attrs) {
            return false;
        }
        let tokens: Vec<_> = item.mac.tokens.clone().into_iter().collect();
        tokens.split_inclusive(|token| matches!(token, TokenTree::Group(g) if g.delimiter() == Delimiter::Brace)
            || matches!(token, TokenTree::Punct(p) if p.as_char() == ';'))
            .any(|decl| {
                matches!(decl.last(), Some(TokenTree::Group(body)) if body.delimiter() == Delimiter::Brace)
                && !decl.iter().any(|token| matches!(token, TokenTree::Group(g)
                    if g.delimiter() == Delimiter::Bracket && g.stream().into_iter().any(|attr|
                        matches!(attr, TokenTree::Ident(name) if name == "cfg" || name == "cfg_attr"
                            || name == "test" || name == "external" || name == "external_body"))))
                && decl.windows(3).any(|window| matches!(window,
                    [TokenTree::Ident(proof), TokenTree::Ident(keyword), TokenTree::Ident(name)]
                    if proof == "proof" && keyword == "fn" && name == symbol))
            })
    })
}

struct Registry<'a> {
    root: &'a Path,
    summaries: &'a Summaries,
    laws: &'a BTreeSet<&'a str>,
    modules: BTreeSet<String>,
    routes: crate::route_authz::Routes,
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
                let source = read(&super::crate_file(self.root, Path::new(path))?)?;
                let file = syn::parse_file(&source).map_err(|error| format!("{path}: {error}"))?;
                Ok(has_theorem(&file, symbol))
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
    let registry = Registry {
        routes: crate::route_authz::declared_routes(root, &mut findings)?,
        root,
        summaries,
        laws,
        modules: names(root, VERUS_MANIFEST_PATH, "/modules")?,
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
                fn ordinary() { let s = "proof fn text()"; }
                spec fn predicate() {}
            }
        "#,
        )?;
        assert!(has_theorem(&file, "enrolled"));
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
        ] {
            assert!(!has_theorem(&file, name), "{name}");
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
