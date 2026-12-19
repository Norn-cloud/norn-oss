use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

use crate::baseline_shrink::base_blob;
use crate::{Violation, proofs, violation};

use super::super::{CONTRACTS, Contracts, effects};
use super::{INTERFACES, Manifest, Names, endpoints, fingerprint, surface};

const OBLIGATIONS: &str = crate::proofs::PINNED_CONTRACTS;

fn obligation_domains(
    modules: &BTreeMap<String, BTreeMap<String, String>>,
    contracts: &Contracts,
) -> Result<BTreeMap<String, String>, String> {
    let mut result = BTreeMap::new();
    for module in modules.keys() {
        let owners: Vec<_> = contracts
            .layers
            .iter()
            .filter(|(_, layer)| layer.units.contains(module))
            .map(|(name, _)| name.clone())
            .collect();
        let [owner] = owners.as_slice() else {
            return Err(format!(
                "{OBLIGATIONS}: missing or ambiguous proof domain for {module}"
            ));
        };
        result.insert(module.clone(), owner.clone());
    }
    Ok(result)
}

fn changed_obligations(before: &str, after: &str, contracts: &Contracts) -> Result<Names, String> {
    let old_values = crate::proofs::parse_contracts(before)?;
    let current_values = crate::proofs::parse_contracts(after)?;
    for (module, pins) in &old_values {
        let prior = current_values.get(module);
        for name in pins.keys() {
            if prior.is_none_or(|entries| !entries.contains_key(name)) {
                return Err(format!("{OBLIGATIONS}: removed obligation {module}#{name}"));
            }
        }
    }
    let owners = obligation_domains(&current_values, contracts)?;
    Ok(owners
        .into_iter()
        .filter_map(|(module, owner)| {
            (old_values.get(&module) != current_values.get(&module)).then_some(owner)
        })
        .collect())
}

fn private_change(path: &str, before: Option<&str>, after: Option<&str>) -> bool {
    if Path::new(path).extension().is_none_or(|ext| ext != "rs") {
        return false;
    }
    let (Some(before), Some(after)) = (before, after) else {
        return false;
    };
    matches!((surface::boundary(before), surface::boundary(after)), (Ok(old), Ok(new)) if old == new)
}

fn lean_contract(source: &str) -> Option<String> {
    if source.contains('\r')
        || source.lines().any(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with("--")
                || trimmed.contains("/-")
                || trimmed.contains("-/")
                || trimmed.starts_with("macro ")
                || trimmed.starts_with("macro_rules ")
                || trimmed.starts_with("syntax ")
                || trimmed.starts_with("elab ")
        })
    {
        return None;
    }
    let mut lines = source.split_terminator('\n').peekable();
    let mut result = Vec::new();
    let mut stripped = false;
    while let Some(mut line) = lines.next() {
        result.push(line);
        if !line.starts_with("theorem ") {
            continue;
        }
        while !line.trim_end().ends_with(":= by") {
            let Some(continuation) = lines.next_if(|next| next.starts_with(' ')) else {
                break;
            };
            result.push(continuation);
            line = continuation;
        }
        if !line.trim_end().ends_with(":= by") {
            continue;
        }
        let mut body = false;
        while let Some(tactic) = lines.next_if(|next| next.is_empty() || next.starts_with("  ")) {
            body |= !tactic.is_empty();
        }
        if !body
            || lines
                .peek()
                .is_some_and(|next| next.starts_with([' ', '\t']))
        {
            return None;
        }
        result.push("  <proof-body>");
        stripped = true;
    }
    stripped.then(|| {
        let mut normalized = result.join("\n");
        if source.ends_with('\n') {
            normalized.push('\n');
        }
        normalized
    })
}

fn private_lean_change(before: Option<&str>, after: Option<&str>) -> bool {
    let (Some(before), Some(after)) = (before, after) else {
        return false;
    };
    before != after
        && matches!((lean_contract(before), lean_contract(after)), (Some(old), Some(new)) if old == new)
}

#[derive(Serialize, Default)]
pub(in crate::assurance) struct Impact {
    pub(in crate::assurance) base: String,
    pub(in crate::assurance) boundary_changes: Names,
    pub(in crate::assurance) reprove_domains: Names,
    pub(in crate::assurance) recheck_links: Names,
    pub(in crate::assurance) refresh_feature_evidence: Names,
    pub(in crate::assurance) recompose_features: Names,
    pub(in crate::assurance) outside_ownership: Names,
    pub(in crate::assurance) full_review: bool,
}

impl Impact {
    fn all(&mut self, current: &Contracts, manifest: &Manifest) {
        self.full_review = true;
        self.reprove_domains.extend(current.layers.keys().cloned());
        self.recheck_links.extend(manifest.links.keys().cloned());
        self.refresh_feature_evidence
            .extend(current.features.keys().cloned());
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
            if path == OBLIGATIONS {
                continue;
            }
            if path == "verification/engine/PROMISES.md" {
                self.all(current, manifest);
                continue;
            }
            if matches!(path.as_str(), CONTRACTS | INTERFACES) {
                continue;
            }
            let owner = manifest.owner(path);
            let mut found = owner.is_some();
            self.reprove_domains.extend(owner.cloned());
            for (id, files) in &manifest.proof_inputs {
                if !files.contains(path) {
                    continue;
                }
                found = true;
                if manifest.links.contains_key(id) {
                    if let Ok((provider, consumer)) = super::endpoints(id) {
                        self.reprove_domains
                            .extend([provider.to_owned(), consumer.to_owned()]);
                        self.recheck_links.insert(id.clone());
                    }
                } else {
                    self.reprove_domains.insert(id.clone());
                }
            }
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

    fn boundary(&mut self, path: &str, owner: &str, manifest: &Manifest) -> Result<(), String> {
        self.boundary_changes.insert(path.to_owned());
        self.reprove_domains.insert(owner.to_owned());
        for edge in manifest.links.keys() {
            let (left, right) = endpoints(edge)?;
            if owner == left || owner == right {
                self.recheck_links.insert(edge.clone());
                self.reprove_domains
                    .extend([left.to_owned(), right.to_owned()]);
            }
        }
        Ok(())
    }

    fn changed_boundaries(
        &mut self,
        root: &Path,
        changes: &Names,
        old: &Manifest,
        current: &Manifest,
    ) -> Result<(), String> {
        for path in changes {
            let Some(owner) = current.owner(path).or_else(|| old.owner(path)) else {
                continue;
            };
            let file = root.join(path);
            let private = file.extension().is_some_and(|ext| ext == "rs")
                && file.is_file()
                && !file.is_symlink()
                && old.owner(path) == current.owner(path)
                && private_change(
                    path,
                    base_blob(root, &self.base, path)?.as_deref(),
                    std::fs::read_to_string(file).ok().as_deref(),
                );
            if !private {
                self.boundary(path, owner, current)?;
            }
        }
        for path in changes {
            if Path::new(path).extension().is_none_or(|ext| ext != "lean") {
                continue;
            }
            let owners: Names = old
                .proof_inputs
                .iter()
                .chain(&current.proof_inputs)
                .filter(|(_, paths)| paths.contains(path))
                .map(|(owner, _)| owner.clone())
                .collect();
            if owners.is_empty() {
                continue;
            }
            let binding_changed = owners
                .iter()
                .any(|owner| old.proof_inputs.get(owner) != current.proof_inputs.get(owner));
            let private = !binding_changed
                && private_lean_change(
                    base_blob(root, &self.base, path)?.as_deref(),
                    std::fs::read_to_string(root.join(path)).ok().as_deref(),
                );
            if private {
                continue;
            }
            for owner in owners {
                if current.links.contains_key(&owner) || old.links.contains_key(&owner) {
                    if let Ok((provider, consumer)) = super::endpoints(&owner) {
                        self.boundary(path, provider, current)?;
                        self.boundary(path, consumer, current)?;
                    }
                } else {
                    self.boundary(path, &owner, current)?;
                }
            }
        }
        Ok(())
    }

    fn ownership(&mut self, old: &Manifest, current: &Manifest) -> Result<(), String> {
        let prefixes: Names = old
            .owners
            .keys()
            .chain(current.owners.keys())
            .cloned()
            .collect();
        for prefix in &prefixes {
            if old.owners.get(prefix) != current.owners.get(prefix) {
                for owner in [old.owner(prefix), current.owner(prefix)]
                    .into_iter()
                    .flatten()
                {
                    self.boundary(prefix, owner, current)?;
                }
            }
        }
        Ok(())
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
        for (id, old_files) in &old.proof_inputs {
            let current_files = current.proof_inputs.get(id);
            if current_files.is_none_or(|files| !old_files.is_subset(files)) {
                findings.push(violation(
                    "assurance-regression",
                    format!("{INTERFACES}: removed proof input binding for {id}"),
                ));
                if current.links.contains_key(id) || old.links.contains_key(id) {
                    let (provider, consumer) = endpoints(id)?;
                    self.reprove_domains
                        .extend([provider.to_owned(), consumer.to_owned()]);
                    self.recheck_links.insert(id.clone());
                } else {
                    self.reprove_domains.insert(id.clone());
                }
            }
        }
        for (id, files) in &current.proof_inputs {
            if old
                .proof_inputs
                .get(id)
                .is_none_or(|old_files| !files.is_subset(old_files))
            {
                if current.links.contains_key(id) {
                    let (provider, consumer) = endpoints(id)?;
                    self.reprove_domains
                        .extend([provider.to_owned(), consumer.to_owned()]);
                    self.recheck_links.insert(id.clone());
                } else {
                    self.reprove_domains.insert(id.clone());
                }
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
            if self.recompose_features.contains(id) || !self.reprove_domains.is_disjoint(&closure) {
                self.refresh_feature_evidence.insert(id.clone());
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
    let after_obligations = crate::workspace_policy::read(&root.join(OBLIGATIONS))?;
    match base_blob(root, base, OBLIGATIONS)? {
        Some(before) => {
            for domain in changed_obligations(&before, &after_obligations, contracts)? {
                impact.boundary(OBLIGATIONS, &domain, manifest)?;
            }
        }
        None => impact.all(contracts, manifest),
    }
    if let (Some(text), Some(interfaces)) = (
        base_blob(root, base, CONTRACTS)?,
        base_blob(root, base, INTERFACES)?,
    ) {
        let old = Manifest::parse(&interfaces)?;
        impact.ownership(&old, manifest)?;
        if !impact.full_review {
            impact.changed_boundaries(root, &changes, &old, manifest)?;
        }
        impact.interfaces(&old, manifest, findings)?;
        impact.contracts(&Contracts::parse(&text)?, contracts, manifest)?;
    } else {
        impact.all(contracts, manifest);
    }
    Ok(impact)
}

#[cfg(test)]
mod tests {
    use super::{Contracts, Impact, Manifest, Names, changed_obligations};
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
        assert!(plan.refresh_feature_evidence.contains("action"));
        assert!(!plan.refresh_feature_evidence.contains("health"));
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
    fn assigned_proof_inputs_recheck_only_their_domain_or_handoff() -> Result<(), String> {
        let contracts = Contracts::parse(SPEC)?;
        let mut assigned = Manifest::parse(INTERFACES)?;
        let path = "verification/assurance/locality-test-fixture.lean";
        assigned
            .proof_inputs
            .insert("durable->authority".into(), Names::from([path.into()]));
        let mut plan = Impact::default();
        plan.sources(
            &Names::from([path.into()]),
            &contracts,
            &assigned,
            &BTreeMap::new(),
        );
        assert_eq!(
            plan.reprove_domains,
            Names::from(["authority".into(), "durable".into()])
        );
        assert_eq!(
            plan.recheck_links,
            Names::from(["durable->authority".into()])
        );
        assert!(plan.outside_ownership.is_empty());
        assert!(!plan.full_review);

        let mut domain = Manifest::parse(INTERFACES)?;
        domain
            .proof_inputs
            .insert("commit".into(), Names::from([path.into()]));
        let mut plan = Impact::default();
        plan.sources(
            &Names::from([path.into()]),
            &contracts,
            &domain,
            &BTreeMap::new(),
        );
        plan.contracts(&contracts, &contracts, &domain)?;
        assert_eq!(plan.reprove_domains, Names::from(["commit".into()]));
        assert!(plan.recheck_links.is_empty() && plan.recompose_features.is_empty());
        assert!(plan.refresh_feature_evidence.contains("action"));
        assert!(!plan.refresh_feature_evidence.contains("health"));
        assert!(!plan.full_review);

        let mut unknown = Manifest::parse(INTERFACES)?;
        unknown
            .proof_inputs
            .insert("unassigned-proof".into(), Names::from([path.into()]));
        assert!(unknown.validate(&contracts).is_err());
        Ok(())
    }

    #[test]
    fn removing_an_assigned_proof_input_fails_closed() -> Result<(), String> {
        let mut old = Manifest::parse(INTERFACES)?;
        old.proof_inputs.insert(
            "durable->authority".into(),
            Names::from(["verification/assurance/locality-test-fixture.lean".into()]),
        );
        let current = Manifest::parse(INTERFACES)?;
        let mut findings = Vec::new();
        let mut plan = Impact::default();
        plan.interfaces(&old, &current, &mut findings)?;
        assert_eq!(findings.len(), 1);
        assert!(plan.recheck_links.contains("durable->authority"));
        assert!(plan.reprove_domains.contains("durable"));
        assert!(plan.reprove_domains.contains("authority"));
        Ok(())
    }

    #[test]
    fn adding_and_removing_a_file_override_rechecks_both_effective_domains() -> Result<(), String> {
        let inherited = Manifest::parse(INTERFACES)?;
        let mut assigned = Manifest::parse(INTERFACES)?;
        let path = "crates/norn-cell/src/history.rs";
        assigned.owners.insert(path.into(), "authority".into());
        for (before, after) in [(&inherited, &assigned), (&assigned, &inherited)] {
            let mut plan = Impact::default();
            plan.ownership(before, after)?;
            assert_eq!(plan.boundary_changes, Names::from([path.into()]));
            assert!(plan.recheck_links.contains("commit->durable"));
            assert!(plan.recheck_links.contains("authority->delivery"));
            assert!(!plan.recheck_links.contains("source->checker"));
        }
        Ok(())
    }

    #[test]
    fn changing_the_promised_scope_requires_review_of_every_journey() -> Result<(), String> {
        let manifest = Manifest::parse(INTERFACES)?;
        let contracts = Contracts::parse(SPEC)?;
        let mut plan = Impact::default();
        plan.sources(
            &Names::from(["verification/engine/PROMISES.md".into()]),
            &contracts,
            &manifest,
            &BTreeMap::new(),
        );
        assert!(plan.full_review);
        assert_eq!(plan.reprove_domains.len(), contracts.layers.len());
        assert_eq!(plan.recheck_links.len(), manifest.links.len());
        assert_eq!(plan.recompose_features.len(), contracts.features.len());
        Ok(())
    }

    #[test]
    fn actual_boundary_changes_recheck_the_two_ends_even_when_law_names_are_unchanged()
    -> Result<(), String> {
        let path = "crates/norn-cell/src/history.rs";
        let before = Some("pub fn read(row: u64) -> u64 { row }");
        assert!(super::private_change(
            path,
            Some("fn helper(row: u64) -> u64 { row }"),
            Some("fn helper(row: u64) -> u64 { row + 1 }")
        ));
        for changed in [
            None,
            Some("pub fn read(row: u64) -> u64 { row + 1 }"),
            Some("pub fn read(row: u64) -> Option<u64> { Some(row) }"),
            Some("pub fn"),
        ] {
            assert!(!super::private_change(path, before, changed));
        }
        assert!(!super::private_change("src/client.ts", before, before));
        let manifest = Manifest::parse(INTERFACES)?;
        let contracts = Contracts::parse(SPEC)?;
        let mut plan = Impact::default();
        plan.boundary(path, "durable", &manifest)?;
        plan.contracts(&contracts, &contracts, &manifest)?;
        assert!(plan.boundary_changes.contains(path));
        assert!(plan.reprove_domains.contains("authority"));
        assert!(plan.recheck_links.contains("durable->authority"));
        assert!(!plan.recheck_links.contains("source->checker"));
        assert!(plan.recompose_features.contains("action"));
        assert!(!plan.full_review);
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

    #[test]
    fn changed_verus_contracts_map_to_their_domains() -> Result<(), String> {
        let contracts = Contracts::parse(SPEC)?;
        let original = crate::proofs::parse_contracts(include_str!(
            "../../../../../crates/norn-skeleton-guard/verus-obligations.json"
        ))?;
        let mut modules = Vec::new();
        for module in original.keys() {
            let domain = contracts
                .layers
                .iter()
                .find_map(|(name, layer)| layer.units.contains(module).then(|| name.clone()))
                .ok_or("module has no owner")?;
            if modules.first().is_none_or(|(_, prior)| prior != &domain) {
                modules.push((module.clone(), domain));
            }
            if modules.len() == 2 {
                break;
            }
        }
        let [first, next] = modules.as_slice() else {
            return Err("two distinct proof domains required".to_owned());
        };
        let mut one = original.clone();
        let (module, domain) = first.clone();
        *one.get_mut(&module)
            .and_then(|values| values.values_mut().next())
            .ok_or("first module has no contract")? += " changed";
        assert_eq!(
            changed_obligations(
                &serde_json::to_string(&original).map_err(|error| error.to_string())?,
                &serde_json::to_string(&one).map_err(|error| error.to_string())?,
                &contracts,
            )?,
            Names::from([domain.clone()])
        );

        let mut two = one;
        let (second, second_domain) = next.clone();
        *two.get_mut(&second)
            .and_then(|values| values.values_mut().next())
            .ok_or("second module has no contract")? += " changed";
        assert_eq!(
            changed_obligations(
                &serde_json::to_string(&original).map_err(|error| error.to_string())?,
                &serde_json::to_string(&two).map_err(|error| error.to_string())?,
                &contracts,
            )?,
            Names::from([domain, second_domain])
        );
        let unchanged = serde_json::to_string(&original).map_err(|error| error.to_string())?;
        assert!(changed_obligations(&unchanged, &unchanged, &contracts)?.is_empty());
        for malformed in [
            r#"{"missing.rs":{"x":"ok"}}"#,
            r#"{"a.rs":{"x":"ok","x":"different"}}"#,
            r#"{"a.rs":{"x":"ok"},"a.rs":{"x":"different"}}"#,
        ] {
            assert!(changed_obligations(malformed, malformed, &contracts).is_err());
        }
        let mut prior_pins = original;
        prior_pins
            .get_mut(&module)
            .ok_or("lost first module")?
            .insert(
                "proof:retained".to_owned(),
                "proof fn retained() ensures true,".to_owned(),
            );
        let prior = serde_json::to_string(&prior_pins).map_err(|error| error.to_string())?;
        assert!(changed_obligations(&prior, &unchanged, &contracts).is_err());
        Ok(())
    }

    #[test]
    fn lean_proof_body_changes_stay_local_but_statement_and_definition_changes_do_not() {
        let before = "theorem local : 1 = 1 := by\n  rfl\n\ndef helper : Nat := 1\n";
        let proof = "theorem local : 1 = 1 := by\n  decide\n\ndef helper : Nat := 1\n";
        let statement = "theorem local : 0 = 1 := by\n  rfl\n\ndef helper : Nat := 1\n";
        let definition = "theorem local : 1 = 1 := by\n  rfl\n\ndef helper : Nat := 2\n";
        assert!(super::private_lean_change(Some(before), Some(proof)));
        assert!(!super::private_lean_change(Some(before), Some(statement)));
        assert!(!super::private_lean_change(Some(before), Some(definition)));
        assert!(!super::private_lean_change(Some(before), None));
        assert!(!super::private_lean_change(
            Some(before),
            Some("-- review\ntheorem local : 1 = 1 := by\n  rfl\n\ndef helper : Nat := 1\n")
        ));
        assert!(!super::private_lean_change(
            Some(before),
            Some(
                r#"theorem local : 1 = 1 := by
  rfl

macro "doit" : command => `(theorem ok : True := by trivial)

def helper : Nat := 1
"#
            )
        ));
        let preserved = "theorem fact : True := trivial\n\ntheorem other\n    : True :=\n  trivial\n\ntheorem local : 1 = 1 := by\n  rfl\n\ndef helper : Nat := 1\n";
        let preserved_proof = "theorem fact : True := trivial\n\ntheorem other\n    : True :=\n  trivial\n\ntheorem local : 1 = 1 := by\n  decide\n\ndef helper : Nat := 1\n";
        assert!(super::private_lean_change(
            Some(preserved),
            Some(preserved_proof)
        ));
    }

    #[test]
    fn changed_lean_contract_rechecks_only_its_assigned_adjacent_links() -> Result<(), String> {
        let manifest = Manifest::parse(INTERFACES)?;
        let contracts = Contracts::parse(SPEC)?;
        let mut plan = Impact::default();
        let path = "verification/assurance/StorageLink.lean";
        for (id, inputs) in &manifest.proof_inputs {
            if inputs.contains(path) {
                for owner in id.split("->") {
                    plan.boundary(path, owner, &manifest)?;
                }
            }
        }
        plan.contracts(&contracts, &contracts, &manifest)?;
        assert!(
            plan.boundary_changes
                .contains("verification/assurance/StorageLink.lean")
        );
        assert!(plan.recheck_links.contains("durable->authority"));
        assert!(plan.recheck_links.contains("authority->delivery"));
        assert!(!plan.recheck_links.contains("source->checker"));
        assert!(!plan.full_review);
        Ok(())
    }
}
