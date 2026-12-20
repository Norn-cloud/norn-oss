use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use crate::baseline_shrink::{base_blob, git};
use crate::production_ast::ModuleGraph;
use crate::{Violation, violation};

use super::{CONTRACTS, effects, surfaces};

type Names = BTreeSet<String>;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    pub(super) host: String,
    pub(super) target: String,
    pub(super) assumptions: Names,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Feature {
    pub(super) role: String,
    pub(super) when: String,
    pub(super) success: String,
    pub(super) forbid: String,
    pub(super) profiles: Names,
    pub(super) layers: Names,
    pub(super) entries: Names,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Layer {
    pub(super) requires: Names,
    pub(super) laws: Names,
    pub(super) sources: Names,
    pub(super) units: Names,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) callers: BTreeMap<String, Names>,
    pub(super) gap: String,
}

#[derive(PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Mediation {
    pub(super) layer: String,
    pub(super) unit: String,
    pub(super) law: String,
    pub(super) guard: String,
}

#[derive(PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JourneyCertificate {
    pub(super) feature: String,
    pub(super) entry: String,
    pub(super) profile: String,
    pub(super) observers: Names,
    pub(super) active_layers: Names,
    pub(super) active_links: Names,
    pub(super) dispatch_chain: Names,
    pub(super) proof_units: Names,
    pub(super) required_laws: Names,
    pub(super) scope: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Contracts {
    version: u32,
    pub(super) profiles: BTreeMap<String, Profile>,
    pub(super) observers: BTreeMap<String, String>,
    pub(super) features: BTreeMap<String, Feature>,
    pub(super) layers: BTreeMap<String, Layer>,
    #[serde(default)]
    pub(super) mediation: BTreeMap<String, Mediation>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) journey_certificates: BTreeMap<String, JourneyCertificate>,
}

fn valid_strings(values: &[&str]) -> bool {
    values
        .iter()
        .all(|s| !s.trim().is_empty() && *s == s.trim())
}

fn valid_set(names: &Names) -> bool {
    !names.is_empty() && names.iter().all(|s| valid_strings(&[s]))
}

fn bad(msg: &str) -> String {
    format!("{CONTRACTS}: {msg}")
}

fn require(all: &[&str], present: impl Iterator<Item = impl AsRef<str>>) -> Result<(), String> {
    let mut missing = all.iter().copied().collect::<BTreeSet<_>>();
    for label in present {
        missing.remove(label.as_ref());
    }
    if !missing.is_empty() {
        return Err(bad(&format!("missing required dimensions {missing:?}")));
    }
    Ok(())
}

pub(super) fn lost_mediations(
    old: &Contracts,
    current: &Contracts,
    mut active: impl FnMut(&str) -> bool,
) -> Vec<String> {
    old.mediation
        .iter()
        .filter(|(key, previous)| current.mediation.get(*key) != Some(*previous) && active(key))
        .map(|(key, _)| key.clone())
        .collect()
}

fn supports(entry: &str, profile: &str) -> bool {
    if entry == "replica conformance" {
        return profile == "conformance";
    }
    match entry.split_once(' ').map(|(kind, _)| kind) {
        Some("cli" | "mcp") => profile == "native",
        Some("checker" | "replica" | "screen") => profile == "browser",
        Some("actor") => profile == "hosted",
        Some("sdk" | "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD" | "OPTIONS") => {
            matches!(profile, "cell" | "hosted")
        }
        Some(_) | None => false,
    }
}

pub(super) fn has_dispatch_caller(layer: &Layer, unit: &str, dispatch_chain: &Names) -> bool {
    let dispatch_files: BTreeSet<&str> = dispatch_chain
        .iter()
        .filter_map(|site| site.split_once("::").map(|(path, _)| path))
        .collect();
    layer.callers.iter().any(|(binding, sites)| {
        binding.split_once('#').map(|(path, _)| path) == Some(unit)
            && sites.iter().any(|site| {
                site.split_once("::")
                    .is_some_and(|(path, _)| dispatch_files.contains(path))
            })
    })
}

pub(super) fn layers_have_unique_units(layers: &BTreeMap<String, Layer>) -> bool {
    let mut seen = BTreeSet::new();
    layers
        .values()
        .flat_map(|layer| layer.units.iter())
        .all(|unit| seen.insert(unit.as_str()))
}

fn validate_dispatch_chain(id: &str, dispatch_chain: &Names, root: &Path) -> Result<(), String> {
    for site in dispatch_chain {
        let Some((path, symbol)) = site.split_once("::") else {
            return Err(bad(&format!(
                "journey certificate {id}: invalid dispatch site {site}"
            )));
        };
        if symbol.trim().is_empty()
            || !Path::new(path)
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
            || !root.join(path).is_file()
        {
            return Err(bad(&format!(
                "journey certificate {id}: missing dispatch source {site}"
            )));
        }
    }
    Ok(())
}

impl Contracts {
    pub(super) fn parse(text: &str) -> Result<Self, String> {
        let result: Self = toml::from_str(text).map_err(|e| bad(&e.to_string()))?;
        if result.version != 1 || result.features.is_empty() {
            return Err(bad("expected nonempty version 1 contracts"));
        }
        require(
            &["native", "cell", "hosted", "browser", "conformance"],
            result.profiles.keys(),
        )?;
        require(
            &["caller", "outsider", "revoked", "operator", "media", "peer"],
            result.observers.keys(),
        )?;
        require(
            &[
                "source",
                "checker",
                "execution",
                "authority",
                "commit",
                "durable",
                "external",
                "derived",
                "delivery",
                "ui",
                "simulation",
                "evolution",
            ],
            result.layers.keys(),
        )?;
        for (id, p) in &result.profiles {
            if !valid_strings(&[id, &p.host, &p.target]) || !valid_set(&p.assumptions) {
                return Err(bad(&format!("incomplete profile {id}")));
            }
        }
        for (id, label) in &result.observers {
            if !valid_strings(&[id, label]) {
                return Err(bad("unnamed observer"));
            }
        }
        Ok(result)
    }

    fn include(&self, id: &str, active: &mut Names, reached: &mut Names) -> Result<(), String> {
        if reached.contains(id) {
            return Ok(());
        }
        let layer = self
            .layers
            .get(id)
            .ok_or_else(|| bad(&format!("missing prerequisite {id}")))?;
        if !active.insert(id.to_owned()) {
            return Err(bad(&format!("cyclic proof dependencies at {id}")));
        }
        for name in &layer.requires {
            self.include(name, active, reached)?;
        }
        active.remove(id);
        reached.insert(id.to_owned());
        Ok(())
    }

    pub(super) fn closure(&self, f: &Feature) -> Result<Names, String> {
        let mut reached = Names::new();
        for entry in f.layers.iter().map(String::as_str).chain(["evolution"]) {
            self.include(entry, &mut Names::new(), &mut reached)?;
        }
        Ok(reached)
    }

    pub(super) fn validate_features(&self) -> Result<(), String> {
        let mut reached = Names::new();
        let mut hosts = BTreeSet::new();
        for (id, f) in &self.features {
            if !valid_strings(&[id, &f.role, &f.when, &f.success, &f.forbid])
                || !valid_set(&f.entries)
                || !valid_set(&f.profiles)
                || !valid_set(&f.layers)
            {
                return Err(bad(&format!("incomplete feature {id}")));
            }
            for entry in &f.entries {
                for profile in &f.profiles {
                    if !supports(entry, profile) {
                        return Err(bad(&format!("{id}: unsupported {entry} on {profile}")));
                    }
                }
            }
            hosts.extend(f.profiles.iter());
            reached.extend(self.closure(f)?);
        }
        if !hosts.into_iter().eq(self.profiles.keys()) || !reached.iter().eq(self.layers.keys()) {
            return Err(bad("unknown or unused profile or layer"));
        }
        Ok(())
    }

    pub(super) fn validate(
        &self,
        root: &Path,
        units: &BTreeMap<String, crate::proofs::Scope>,
    ) -> Result<(), String> {
        self.validate_features()?;
        let mut used = BTreeSet::new();
        for (id, l) in &self.layers {
            if !valid_strings(&[id])
                || l.gap != l.gap.trim()
                || (l.gap.is_empty() && l.units.is_empty())
                || !valid_set(&l.laws)
                || !valid_set(&l.sources)
            {
                return Err(bad(&format!("incomplete layer {id}")));
            }
            for path in &l.sources {
                if !Path::new(path)
                    .components()
                    .all(|component| matches!(component, Component::Normal(_)))
                    || !root.join(path).is_file()
                {
                    return Err(bad(&format!("{id}: missing or invalid source {path}")));
                }
            }
            for unit in &l.units {
                if !used.insert(unit) {
                    return Err(bad(&format!(
                        "proof unit {unit} is declared in multiple layers"
                    )));
                }
            }
        }
        if !used.iter().copied().eq(units.keys()) {
            let actual: BTreeSet<_> = units.keys().collect();
            let delta: Vec<_> = used.symmetric_difference(&actual).collect();
            return Err(bad(&format!("unbound or unknown proof units {delta:?}")));
        }
        self.validate_journey_certificates(root, units)
    }

    fn validate_certificate_links(
        &self,
        id: &str,
        cert: &JourneyCertificate,
    ) -> Result<(), String> {
        for edge in &cert.active_links {
            let Some((left, right)) = edge.split_once("->") else {
                return Err(bad(&format!(
                    "journey certificate {id}: invalid active link {edge}"
                )));
            };
            if left == right
                || !cert.active_layers.contains(left)
                || !cert.active_layers.contains(right)
            {
                return Err(bad(&format!(
                    "journey certificate {id}: active link {edge} outside active_layers"
                )));
            }
        }
        for layer in &cert.active_layers {
            if let Some(spec) = self.layers.get(layer) {
                for dep in &spec.requires {
                    if cert.active_layers.contains(dep) {
                        let edge = format!("{dep}->{layer}");
                        if !cert.active_links.contains(&edge) {
                            return Err(bad(&format!(
                                "journey certificate {id}: active_links omits handoff {edge}"
                            )));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn validate_certificate_units(
        &self,
        id: &str,
        cert: &JourneyCertificate,
        units: &BTreeMap<String, crate::proofs::Scope>,
    ) -> Result<(), String> {
        for unit in &cert.proof_units {
            let scope = units.get(unit).ok_or_else(|| {
                bad(&format!(
                    "journey certificate {id}: unknown proof unit {unit}"
                ))
            })?;
            if scope.kind != "implementation-contract" {
                return Err(bad(&format!(
                    "journey certificate {id}: non-implementation unit {unit} ({}) cannot certify a journey",
                    scope.kind
                )));
            }
            let in_active_layer = cert.active_layers.iter().any(|layer| {
                self.layers.get(layer).is_some_and(|spec| {
                    spec.units.contains(unit)
                        && has_dispatch_caller(spec, unit, &cert.dispatch_chain)
                })
            });
            if !in_active_layer {
                return Err(bad(&format!(
                    "journey certificate {id}: proof unit {unit} lacks an active-layer caller in dispatch_chain"
                )));
            }
        }
        Ok(())
    }

    fn validate_journey_certificate(
        &self,
        id: &str,
        cert: &JourneyCertificate,
        root: &Path,
        units: &BTreeMap<String, crate::proofs::Scope>,
    ) -> Result<(), String> {
        let feature = self
            .features
            .get(&cert.feature)
            .ok_or_else(|| bad(&format!("journey certificate {id}: unknown feature")))?;
        if !feature.entries.contains(&cert.entry) || !feature.profiles.contains(&cert.profile) {
            return Err(bad(&format!(
                "journey certificate {id}: entry or profile not declared by {}",
                cert.feature
            )));
        }
        let closure = self.closure(feature)?;
        if !cert.active_layers.is_subset(&closure) {
            return Err(bad(&format!(
                "journey certificate {id}: active_layers outside feature closure"
            )));
        }
        let healthz_short_circuit = cert.feature == "health"
            && cert.entry == "GET /healthz PublicHealth Reads"
            && cert.profile == "cell"
            && cert.active_layers.len() == 1
            && cert.active_layers.contains("delivery")
            && cert.active_links.is_empty();
        if cert.active_layers != closure && !healthz_short_circuit {
            return Err(bad(&format!(
                "journey certificate {id}: narrowed active_layers lack a verified short-circuit guard"
            )));
        }
        self.validate_certificate_links(id, cert)?;
        let core_laws: BTreeSet<&str> = super::CORE_LAWS.iter().copied().collect();
        let laws: BTreeSet<&str> = cert.required_laws.iter().map(String::as_str).collect();
        if laws != core_laws {
            return Err(bad(&format!(
                "journey certificate {id}: required_laws must cover all core laws"
            )));
        }
        self.validate_certificate_units(id, cert, units)?;
        validate_dispatch_chain(id, &cert.dispatch_chain, root)
    }

    fn validate_journey_certificates(
        &self,
        root: &Path,
        units: &BTreeMap<String, crate::proofs::Scope>,
    ) -> Result<(), String> {
        let mut covered = BTreeSet::new();
        for (id, cert) in &self.journey_certificates {
            if !valid_strings(&[id, &cert.feature, &cert.entry, &cert.profile, &cert.scope])
                || !valid_set(&cert.observers)
                || !valid_set(&cert.active_layers)
                || !valid_set(&cert.dispatch_chain)
            {
                return Err(bad(&format!("incomplete journey certificate {id}")));
            }
            for observer in &cert.observers {
                if !self.observers.contains_key(observer) {
                    return Err(bad(&format!(
                        "journey certificate {id}: unknown observer {observer}"
                    )));
                }
                let tuple = (
                    cert.feature.as_str(),
                    cert.entry.as_str(),
                    cert.profile.as_str(),
                    observer.as_str(),
                );
                if !covered.insert(tuple) {
                    return Err(bad(&format!("duplicate journey certificate for {tuple:?}")));
                }
            }
            self.validate_journey_certificate(id, cert, root, units)?;
        }
        Ok(())
    }

    pub(super) fn regressions(&self, old: &Self, out: &mut Vec<Violation>) {
        let mut reject = |id: &str| {
            out.push(violation(
                "assurance-regression",
                bad(&format!("removed or weakened {id}")),
            ));
        };
        for (id, layer) in &old.layers {
            if !self.layers.get(id).is_some_and(|new| {
                layer.requires.is_subset(&new.requires)
                    && layer.laws.is_subset(&new.laws)
                    && layer.units.is_subset(&new.units)
                    && layer.callers.iter().all(|(binding, sites)| {
                        new.callers.get(binding).is_some_and(|updated| {
                            updated.len() >= sites.len()
                                && sites.iter().all(|old| {
                                    updated.contains(old)
                                        || old
                                            .split_once("::")
                                            .is_some_and(|(path, _)| !new.sources.contains(path))
                                })
                        })
                    })
            }) {
                reject(id);
            }
        }
        for (id, feature) in &old.features {
            if !self.features.get(id).is_some_and(|new| {
                feature.entries.is_subset(&new.entries)
                    && feature.layers.is_subset(&new.layers)
                    && feature.profiles.is_subset(&new.profiles)
                    && feature.role == new.role
                    && feature.when == new.when
                    && feature.success == new.success
                    && feature.forbid == new.forbid
            }) {
                reject(id);
            }
        }
        for (id, desc) in &old.observers {
            if self.observers.get(id) != Some(desc) {
                reject(id);
            }
        }
        for (id, p) in &old.profiles {
            if !self.profiles.get(id).is_some_and(|new| {
                p.host == new.host && p.target == new.target && p.assumptions == new.assumptions
            }) {
                reject(id);
            }
        }
        for (id, cert) in &old.journey_certificates {
            if !self.journey_certificates.get(id).is_some_and(|new| {
                cert.feature == new.feature
                    && cert.entry == new.entry
                    && cert.profile == new.profile
                    && cert.observers.is_subset(&new.observers)
                    && cert.required_laws.is_subset(&new.required_laws)
                    && cert.proof_units.is_subset(&new.proof_units)
            }) {
                reject(id);
            }
        }
    }

    pub(super) fn compare(
        &self,
        root: &Path,
        base: &str,
        graph: &ModuleGraph<'_>,
        inventory: &surfaces::Inventory,
        findings: &mut Vec<Violation>,
    ) -> Result<String, String> {
        let rev = format!("{base}^{{commit}}");
        let commit = git(root, &["rev-parse", "--verify", "--end-of-options", &rev])?;
        let commit = commit.trim_end();
        if let Some(raw) = base_blob(root, commit, CONTRACTS)? {
            let old = Self::parse(&raw)?;
            self.regressions(&old, findings);
            for key in lost_mediations(&old, self, |key| effects::active_site(graph, key)) {
                findings.push(violation(
                    "assurance-regression",
                    bad(&format!("removed or reassigned mediation binding {key}")),
                ));
            }
        }
        if let Some(raw) = base_blob(root, commit, surfaces::OPENAPI)? {
            let (old, writes) = surfaces::api(&raw)?;
            for (route, operation) in &old {
                if inventory.client.get(route) != Some(operation)
                    || inventory.committing_operations.contains(route) != writes.contains(route)
                {
                    findings.push(violation(
                        "lost-client-operation",
                        format!("{}: {operation} {route}", surfaces::OPENAPI),
                    ));
                }
            }
            for key in inventory
                .client_only
                .iter()
                .filter(|key| !old.contains_key(*key))
            {
                findings.push(violation(
                    "unsupported-client-operation",
                    format!("{}: {key}", surfaces::OPENAPI),
                ));
            }
        }
        if let Some(raw) = base_blob(root, commit, surfaces::LEGACY_API)? {
            let (old, writes) = surfaces::api(&raw)
                .map_err(|e| e.replace(surfaces::OPENAPI, surfaces::LEGACY_API))?;
            if inventory.legacy_client != old || inventory.legacy_committing_operations != writes {
                findings.push(violation(
                    "legacy-client-drift",
                    format!(
                        "{}: archived operations or commit semantics changed",
                        surfaces::LEGACY_API
                    ),
                ));
            }
        }
        effects::compare(root, commit, graph, self, findings)?;
        Ok(commit.to_owned())
    }
}
