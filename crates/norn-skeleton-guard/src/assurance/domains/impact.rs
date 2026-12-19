use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

use crate::baseline_shrink::base_blob;
use crate::{Violation, proofs, violation};

use super::super::{CONTRACTS, Contracts, effects};
use super::{INTERFACES, Manifest, Names, endpoints, fingerprint};

#[derive(Serialize, Default)]
pub(in crate::assurance) struct Impact {
    pub(in crate::assurance) base: String,
    pub(in crate::assurance) reprove_domains: Names,
    pub(in crate::assurance) recheck_links: Names,
    pub(in crate::assurance) recompose_features: Names,
    pub(in crate::assurance) outside_ownership: Names,
    pub(in crate::assurance) full_review: bool,
}

impl Impact {
    fn all(&mut self, current: &Contracts, manifest: &Manifest) {
        self.full_review = true;
        self.reprove_domains.extend(current.layers.keys().cloned());
        self.recheck_links.extend(manifest.links.keys().cloned());
        self.recompose_features
            .extend(current.features.keys().cloned());
    }

    fn sources(
        &mut self,
        changes: &Names,
        current: &Contracts,
        manifest: &Manifest,
        scopes: &BTreeMap<String, proofs::Scope>,
    ) {
        for path in changes {
            if matches!(
                path.as_str(),
                CONTRACTS | INTERFACES | "verification/engine/PROMISES.md"
            ) {
                continue;
            }
            let owner = manifest.owner(path);
            let mut found = owner.is_some();
            self.reprove_domains.extend(owner.cloned());
            for (id, layer) in &current.layers {
                if layer.sources.contains(path)
                    || layer.units.iter().any(|name| {
                        scopes.get(name).is_some_and(|scope| {
                            scope.inputs.iter().any(|file| file == Path::new(path))
                        })
                    })
                {
                    self.reprove_domains.insert(id.clone());
                    found = true;
                }
            }
            if !found || path == "crates/norn-checker/src/proof_policy.json" {
                self.outside_ownership.insert(path.clone());
            }
        }
        if !self.outside_ownership.is_empty() {
            self.all(current, manifest);
        }
    }

    fn ownership(&mut self, old: &Manifest, current: &Manifest) {
        for (prefix, owner) in old.owners.iter().chain(&current.owners) {
            if old.owners.get(prefix) != current.owners.get(prefix) {
                self.reprove_domains.insert(owner.clone());
            }
        }
    }

    fn interfaces(
        &mut self,
        old: &Manifest,
        current: &Manifest,
        findings: &mut Vec<Violation>,
    ) -> Result<(), String> {
        for (id, terms) in &old.links {
            if !current.links.get(id).is_some_and(|new| {
                terms.provides.is_subset(&new.provides)
                    && terms.consumed_by.is_subset(&new.consumed_by)
            }) {
                findings.push(violation(
                    "assurance-regression",
                    format!("{INTERFACES}: removed or weakened handoff {id}"),
                ));
            }
        }
        for (id, terms) in &current.links {
            if old.links.get(id) != Some(terms) {
                let (from, to) = endpoints(id)?;
                self.recheck_links.insert(id.clone());
                self.reprove_domains
                    .extend([from.to_owned(), to.to_owned()]);
            }
        }
        Ok(())
    }

    fn contracts(
        &mut self,
        old: &Contracts,
        current: &Contracts,
        manifest: &Manifest,
    ) -> Result<(), String> {
        let mut public = Names::new();
        for (id, layer) in &current.layers {
            let previous = old.layers.get(id);
            if previous.is_none_or(|p| p.requires != layer.requires || p.laws != layer.laws) {
                public.insert(id.clone());
            }
            if public.contains(id)
                || previous.is_none_or(|p| p.sources != layer.sources || p.units != layer.units)
            {
                self.reprove_domains.insert(id.clone());
            }
        }
        for edge in manifest.links.keys() {
            let (provider, consumer) = endpoints(edge)?;
            if public.contains(provider) || public.contains(consumer) {
                self.recheck_links.insert(edge.clone());
            }
        }
        let links = manifest.validate(current)?;
        for (id, feature) in &current.features {
            let closure = current.closure(feature)?;
            let changed = fingerprint(&old.features.get(id))? != fingerprint(feature)?;
            let touches_link = links
                .get(id)
                .is_some_and(|l| !l.is_disjoint(&self.recheck_links));
            if changed || touches_link || !public.is_disjoint(&closure) {
                self.recompose_features.insert(id.clone());
            }
        }
        if fingerprint(&(&old.profiles, &old.observers, &old.mediation))?
            != fingerprint(&(&current.profiles, &current.observers, &current.mediation))?
        {
            self.all(current, manifest);
        }
        Ok(())
    }
}

pub(super) fn compare(
    root: &Path,
    base: &str,
    contracts: &Contracts,
    manifest: &Manifest,
    scopes: &BTreeMap<String, proofs::Scope>,
    findings: &mut Vec<Violation>,
) -> Result<Impact, String> {
    let changes = effects::changed(root, base)?;
    let mut impact = Impact {
        base: base.to_owned(),
        ..Impact::default()
    };
    impact.sources(&changes, contracts, manifest, scopes);
    if let (Some(text), Some(interfaces)) = (
        base_blob(root, base, CONTRACTS)?,
        base_blob(root, base, INTERFACES)?,
    ) {
        let old = Manifest::parse(&interfaces)?;
        impact.ownership(&old, manifest);
        impact.interfaces(&old, manifest, findings)?;
        impact.contracts(&Contracts::parse(&text)?, contracts, manifest)?;
    } else {
        impact.all(contracts, manifest);
    }
    Ok(impact)
}

#[cfg(test)]
mod tests {
    use super::{Contracts, Impact, Manifest, Names};
    use std::collections::BTreeMap;

    const INTERFACES: &str = include_str!("../../../../../verification/engine/interfaces.toml");
    const SPEC: &str = include_str!("../../../../../verification/engine/contracts.toml");

    #[test]
    fn private_edits_are_local_and_unowned_inputs_fail_closed() -> Result<(), String> {
        let manifest = Manifest::parse(INTERFACES)?;
        let contracts = Contracts::parse(SPEC)?;
        let mut plan = Impact::default();
        plan.sources(
            &Names::from(["crates/norn-cell/src/history.rs".into()]),
            &contracts,
            &manifest,
            &BTreeMap::new(),
        );
        plan.contracts(&contracts, &contracts, &manifest)?;
        assert_eq!(plan.reprove_domains, Names::from(["durable".into()]));
        assert!(plan.recheck_links.is_empty() && plan.recompose_features.is_empty());
        assert!(!plan.full_review);
        plan.sources(
            &Names::from(["crates/norn-cell/src2/backend.rs".into()]),
            &contracts,
            &manifest,
            &BTreeMap::new(),
        );
        assert!(plan.full_review && plan.recheck_links.len() == manifest.links.len());
        assert_eq!(plan.recompose_features.len(), contracts.features.len());
        Ok(())
    }

    #[test]
    fn public_edits_recheck_both_parties_and_only_their_affected_features() -> Result<(), String> {
        let contracts = Contracts::parse(SPEC)?;
        let original = Manifest::parse(INTERFACES)?;
        let mut edited = Manifest::parse(INTERFACES)?;
        let id = "durable->authority";
        let edge = edited.links.get_mut(id).ok_or("edge")?;
        edge.provides.insert("strict-serializability".into());
        let mut out = Vec::new();
        let mut plan = Impact::default();
        plan.interfaces(&original, &edited, &mut out)?;
        plan.contracts(&contracts, &contracts, &edited)?;
        assert_eq!(out, Vec::<crate::Violation>::new());
        assert_eq!(plan.recheck_links, Names::from([id.into()]));
        assert_eq!(
            plan.reprove_domains,
            Names::from(["authority".into(), "durable".into()])
        );
        assert!(plan.recompose_features.contains("action"));
        assert!(!plan.recompose_features.contains("health"));
        edited.links.remove(id);
        plan.interfaces(&original, &edited, &mut out)?;
        assert_eq!(out.len(), 1);
        Ok(())
    }

    #[test]
    fn public_domain_edits_recheck_only_direct_handoffs_and_dependent_features()
    -> Result<(), String> {
        let old = Contracts::parse(SPEC)?;
        let mut current = Contracts::parse(SPEC)?;
        let manifest = Manifest::parse(INTERFACES)?;
        let derived = current.layers.get_mut("derived").ok_or("derived layer")?;
        derived.laws.insert("new-derived-law".into());
        derived.requires.insert("authority".into());

        let mut expected_links = Names::new();
        for edge in manifest.links.keys() {
            let (provider, consumer) = super::endpoints(edge)?;
            if provider == "derived" || consumer == "derived" {
                expected_links.insert(edge.clone());
            }
        }
        let mut expected_features = Names::new();
        for (name, feature) in &current.features {
            if current.closure(feature)?.contains("derived") {
                expected_features.insert(name.clone());
            }
        }
        let mut plan = Impact::default();
        plan.contracts(&old, &current, &manifest)?;

        assert_eq!(plan.reprove_domains, Names::from(["derived".into()]));
        assert_eq!(plan.recheck_links, expected_links);
        assert!(plan.recheck_links.contains("authority->derived"));
        assert!(!plan.recheck_links.contains("source->checker"));
        assert_eq!(plan.recompose_features, expected_features);
        assert!(plan.recompose_features.contains("action"));
        assert!(!plan.recompose_features.contains("health"));
        assert!(!plan.full_review);
        assert_eq!(plan.outside_ownership, Names::new());
        assert!(manifest.links.contains_key("source->checker"));
        Ok(())
    }
}
