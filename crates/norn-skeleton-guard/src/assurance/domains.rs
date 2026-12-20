use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use crate::production_ast::source_crate;
use crate::workspace_policy::{list_files, read};
use crate::{Violation, proofs};

use super::{Contracts, hash};

mod endpoints;
mod impact;
mod surface;

#[cfg(test)]
mod tests;

pub(super) const INTERFACES: &str = "verification/engine/interfaces.toml";
const SEMANTICS: [&str; 2] = [
    "verification/assurance/Interfaces.lean",
    "verification/assurance/Semantics.lean",
];

type Names = BTreeSet<String>;
type Digests = BTreeMap<String, String>;

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Terms {
    provides: Names,
    consumed_by: Names,
    handoff: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    owners: BTreeMap<String, String>,
    links: BTreeMap<String, Terms>,
    #[serde(default)]
    proof_inputs: BTreeMap<String, Names>,
}

#[derive(Serialize)]
pub(super) struct Domain {
    pub(super) inputs: Digests,
    implementation_sha256: String,
    contract_sha256: String,
}

#[derive(Serialize)]
pub(super) struct Link {
    pub(super) provider: String,
    pub(super) consumer: String,
    pub(super) contract_sha256: String,
    terms: Terms,
    pub(super) status: &'static str,
}

#[derive(Serialize)]
pub(super) struct Network {
    pub(super) domains: BTreeMap<String, Domain>,
    pub(super) links: BTreeMap<String, Link>,
    pub(super) feature_links: BTreeMap<String, Names>,
    feature_evidence_sha256: Digests,
    pub(super) production_functions: BTreeMap<String, Vec<String>>,
    pub(super) impact: Option<impact::Impact>,
}

fn fingerprint(value: &impl Serialize) -> Result<String, String> {
    Ok(hash(proofs::canonical_json(value)?))
}

fn endpoints(id: &str) -> Result<(&str, &str), String> {
    id.split_once("->")
        .filter(|(left, right)| left != right)
        .ok_or_else(|| format!("{INTERFACES}: invalid link {id}"))
}

impl Manifest {
    fn parse(text: &str) -> Result<Self, String> {
        let manifest: Self = toml::from_str(text).map_err(|e| format!("{INTERFACES}: {e}"))?;
        if manifest.version != 1 || manifest.owners.is_empty() || manifest.links.is_empty() {
            return Err(format!(
                "{INTERFACES}: expected version 1 with owners and links"
            ));
        }
        Ok(manifest)
    }

    fn validate(&self, contracts: &Contracts) -> Result<BTreeMap<String, Names>, String> {
        for (prefix, owner) in &self.owners {
            if prefix.is_empty()
                || !Path::new(prefix)
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
                || prefix.split('/').any(|p| p.is_empty() || p == ".")
                || !contracts.layers.contains_key(owner)
            {
                return Err(format!("{INTERFACES}: invalid owner {owner} for {prefix}"));
            }
        }
        for (id, layer) in &contracts.layers {
            for dependency in &layer.requires {
                let edge = format!("{dependency}->{id}");
                if !self.links.contains_key(&edge) {
                    return Err(format!("{INTERFACES}: missing prerequisite handoff {edge}"));
                }
            }
        }
        for (id, files) in &self.proof_inputs {
            if files.is_empty() {
                return Err(format!("{INTERFACES}: empty proof inputs for {id}"));
            }
            if !contracts.layers.contains_key(id) && !self.links.contains_key(id) {
                return Err(format!("{INTERFACES}: unknown proof input owner {id}"));
            }
            for file in files {
                let path = Path::new(file);
                if !(file.starts_with("verification/assurance/")
                    || file.starts_with("verification/engine/"))
                    || file.contains('\\')
                    || file.contains(':')
                    || file.split('/').any(|part| part.is_empty() || part == ".")
                    || !path
                        .components()
                        .all(|component| matches!(component, Component::Normal(_)))
                {
                    return Err(format!("{INTERFACES}: invalid proof input {file}"));
                }
            }
        }
        for (id, terms) in &self.links {
            let (left, right) = endpoints(id)?;
            let valid = |domain: &str, laws: &Names| {
                !laws.is_empty()
                    && contracts
                        .layers
                        .get(domain)
                        .is_some_and(|l| laws.is_subset(&l.laws))
            };
            if !valid(left, &terms.provides)
                || !valid(right, &terms.consumed_by)
                || terms.handoff.trim().is_empty()
            {
                return Err(format!("{INTERFACES}: unbound handoff or law at {id}"));
            }
        }
        let mut used = BTreeSet::new();
        let mut features = BTreeMap::new();
        for (feature, spec) in &contracts.features {
            let closure = contracts.closure(spec)?;
            let mut active = Names::new();
            for id in self.links.keys() {
                let (left, right) = endpoints(id)?;
                if closure.contains(left) && closure.contains(right) {
                    used.insert(id);
                    active.insert(id.clone());
                }
            }
            if active.is_empty() {
                return Err(format!("{INTERFACES}: no handoffs for {feature}"));
            }
            features.insert(feature.clone(), active);
        }
        if !used.into_iter().eq(self.links.keys()) {
            return Err(format!("{INTERFACES}: handoff outside all feature paths"));
        }
        Ok(features)
    }

    fn owner(&self, file: &str) -> Option<&String> {
        self.owner_prefix(file)
            .and_then(|prefix| self.owners.get(prefix))
    }

    fn owner_prefix(&self, file: &str) -> Option<&String> {
        Path::new(file)
            .ancestors()
            .filter_map(Path::to_str)
            .find(|prefix| self.owners.contains_key(*prefix))
            .and_then(|prefix| self.owners.get_key_value(prefix).map(|(key, _)| key))
    }

    fn inputs(&self, root: &Path) -> Result<BTreeMap<String, Names>, String> {
        let mut by_domain = BTreeMap::<String, Names>::new();
        let mut seen = Names::new();
        for file in list_files(root)? {
            let path = file.path.as_str();
            let prefix = self.owner_prefix(path);
            let owner = prefix.and_then(|prefix| self.owners.get(prefix));
            if owner.is_none()
                && source_crate(Path::new(path))
                    .and_then(crate::boundaries::get)
                    .is_some_and(|krate| matches!(krate.ring, crate::Ring::Zero | crate::Ring::One))
            {
                return Err(format!(
                    "{INTERFACES}: production input lacks a domain {path}"
                ));
            }
            if let (Some(prefix), Some(owner)) = (prefix, owner)
                && root.join(path).is_file()
            {
                by_domain
                    .entry(owner.clone())
                    .or_default()
                    .insert(path.to_owned());
                seen.insert(prefix.clone());
            }
        }
        if let Some(missing) = self.owners.keys().find(|p| !seen.contains(*p)) {
            return Err(format!("{INTERFACES}: no inputs at {missing}"));
        }
        for (id, files) in &self.proof_inputs {
            for path in files {
                let source = root.join(path);
                if source.is_symlink() || !source.is_file() {
                    return Err(format!(
                        "{INTERFACES}: expected ordinary proof input {path}"
                    ));
                }
                let targets = if self.links.contains_key(id) {
                    let (provider, consumer) = endpoints(id)?;
                    [Some(provider), Some(consumer)]
                } else {
                    [Some(id.as_str()), None]
                };
                for target in targets.into_iter().flatten() {
                    by_domain
                        .entry(target.to_owned())
                        .or_default()
                        .insert(path.clone());
                }
            }
        }
        Ok(by_domain)
    }
}

fn digest(root: &Path, path: &str) -> Result<String, String> {
    let source = root.join(path);
    if source.is_symlink() || !source.is_file() {
        return Err(format!(
            "{INTERFACES}: expected ordinary source file {path}"
        ));
    }
    Ok(hash(
        std::fs::read(source).map_err(|e| format!("{path}: {e}"))?,
    ))
}

fn links(manifest: Manifest, semantics: &[String]) -> Result<BTreeMap<String, Link>, String> {
    manifest
        .links
        .into_iter()
        .map(|(id, terms)| {
            let (left, right) = endpoints(&id)?;
            let link = Link {
                provider: left.to_owned(),
                consumer: right.to_owned(),
                contract_sha256: fingerprint(&(&id, &terms, semantics))?,
                terms,
                status: "unknown",
            };
            Ok((id, link))
        })
        .collect()
}

fn keys(
    root: &Path,
    contracts: &Contracts,
    scopes: &BTreeMap<String, proofs::Scope>,
    mut paths: BTreeMap<String, Names>,
    links: &BTreeMap<String, Link>,
) -> Result<BTreeMap<String, Domain>, String> {
    let mut domains = BTreeMap::new();
    for (id, layer) in &contracts.layers {
        let mut files = paths.remove(id).unwrap_or_default();
        files.extend(layer.sources.iter().cloned());
        let mut units = BTreeMap::new();
        for name in &layer.units {
            let unit = scopes
                .get(name)
                .ok_or_else(|| format!("unknown proof {name}"))?;
            units.insert(name, unit);
            for input in &unit.inputs {
                files.insert(input.to_str().ok_or("non-UTF8 proof input")?.to_owned());
            }
        }
        let inputs = files
            .into_iter()
            .map(|name| Ok((name.clone(), digest(root, &name)?)))
            .collect::<Result<Digests, String>>()?;
        let incident: BTreeMap<_, _> = links
            .iter()
            .filter(|(_, l)| &l.provider == id || &l.consumer == id)
            .map(|(name, l)| (name, &l.contract_sha256))
            .collect();
        if incident.is_empty() {
            return Err(format!("{INTERFACES}: isolated domain {id}"));
        }
        domains.insert(
            id.clone(),
            Domain {
                implementation_sha256: fingerprint(&(id, &inputs, &units, &layer.callers))?,
                contract_sha256: fingerprint(&(id, &layer.laws, &layer.requires, &incident))?,
                inputs,
            },
        );
    }
    Ok(domains)
}

impl Network {
    pub(super) fn render(&self, out: &mut impl std::io::Write) -> std::io::Result<()> {
        writeln!(
            out,
            "{} domains and {} unproved handoffs",
            self.domains.len(),
            self.links.len()
        )?;
        if let Some(plan) = &self.impact {
            let display = |names: &Names| {
                names
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            writeln!(out, "Change impact since {} (structural)", plan.base)?;
            if plan.full_review {
                writeln!(
                    out,
                    "Full review required, {} changes outside ownership or shared policy",
                    plan.outside_ownership.len()
                )?;
            }
            for (action, names) in [
                ("Changed public boundaries", &plan.boundary_changes),
                ("Reprove domains", &plan.reprove_domains),
                ("Check handoffs", &plan.recheck_links),
                ("Refresh feature evidence", &plan.refresh_feature_evidence),
                ("Recompose features", &plan.recompose_features),
            ] {
                writeln!(out, "{action} ({}) {}", names.len(), display(names))?;
            }
        }
        Ok(())
    }

    pub(super) fn load(
        root: &Path,
        contracts: &Contracts,
        scopes: &BTreeMap<String, proofs::Scope>,
        base: Option<&str>,
        findings: &mut Vec<Violation>,
    ) -> Result<Self, String> {
        let manifest = Manifest::parse(&read(&root.join(INTERFACES))?)?;
        let feature_links = manifest.validate(contracts)?;
        let paths = manifest.inputs(root)?;
        let impact = base
            .map(|commit| impact::compare(root, commit, contracts, &manifest, scopes, findings))
            .transpose()?;
        let semantics = SEMANTICS
            .map(|file| digest(root, file))
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        let candidates = endpoints::candidate_paths(&manifest, contracts, scopes)?;
        let links = links(manifest, &semantics)?;
        let domains = keys(root, contracts, scopes, paths, &links)?;
        let production_functions = endpoints::index(root, &candidates, &domains)?;
        let mut feature_evidence_sha256 = Digests::new();
        for (id, feature) in &contracts.features {
            let closure = contracts.closure(feature)?;
            let inputs: BTreeMap<_, _> = domains
                .iter()
                .filter(|(name, _)| closure.contains(*name))
                .map(|(name, domain)| {
                    (
                        name,
                        (&domain.implementation_sha256, &domain.contract_sha256),
                    )
                })
                .collect();
            let profiles: BTreeMap<_, _> = contracts
                .profiles
                .iter()
                .filter(|(name, _)| feature.profiles.contains(*name))
                .collect();
            feature_evidence_sha256.insert(
                id.clone(),
                fingerprint(&(id, feature, profiles, &contracts.observers, inputs))?,
            );
        }
        Ok(Self {
            domains,
            links,
            feature_links,
            feature_evidence_sha256,
            production_functions,
            impact,
        })
    }
}
