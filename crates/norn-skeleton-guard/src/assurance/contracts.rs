use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use crate::baseline_shrink::{git, in_base, required_base_file};
use crate::production_ast::ModuleGraph;
use crate::retirements::{Retirements, Surface, present};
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
    #[serde(
        default,
        deserialize_with = "crate::retirements::recorded",
        skip_serializing_if = "Retirements::is_empty"
    )]
    pub(super) retired: Retirements,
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

pub(super) fn layout(text: &str) -> Result<Vec<Violation>, String> {
    #[derive(Deserialize)]
    struct Layers {
        layers: BTreeMap<String, Arrays>,
    }
    #[derive(Deserialize)]
    struct Arrays {
        sources: toml::Spanned<Names>,
        units: toml::Spanned<Names>,
    }
    let parsed: Layers = toml::from_str(text).map_err(|e| bad(&e.to_string()))?;
    let mut findings = Vec::new();
    for (id, arrays) in &parsed.layers {
        for (field, names) in [("sources", &arrays.sources), ("units", &arrays.units)] {
            let written = text.get(names.span()).unwrap_or_default();
            let rows: Vec<_> = names
                .get_ref()
                .iter()
                .map(|name| format!("    {name:?},\n"))
                .collect();
            if written.replace("\r\n", "\n") != format!("[\n{}]", rows.concat()) {
                findings.push(violation(
                    "assurance-layout",
                    bad(&format!(
                        "write {field} of layers.{id} as one sorted, unique entry per line"
                    )),
                ));
            }
        }
    }
    Ok(findings)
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
        result.retired.validate().map_err(|e| bad(&e))?;
        Ok(result)
    }

    pub(super) fn surface(&self) -> Surface {
        Surface::new(
            self.features.keys(),
            self.features.values().flat_map(|f| &f.entries),
            self.layers.values().flat_map(|layer| &layer.units),
        )
    }

    pub(super) fn remaining(
        &self,
        root: &Path,
        inventory: &surfaces::Inventory,
        findings: &mut Vec<Violation>,
    ) -> Result<(), String> {
        let now = Surface::new(
            self.features.keys(),
            self.features
                .values()
                .flat_map(|f| &f.entries)
                .chain(inventory.entries.keys())
                .chain(inventory.client.keys()),
            self.layers.values().flat_map(|layer| &layer.units),
        );
        self.retired
            .dispatched(&inventory.dispatches, &inventory.entries, findings);
        self.retired
            .remaining(&now, |path| present(root, path), findings)
    }

    fn keeps_units(&self, old: &Layer, new: &Layer) -> bool {
        old.units.iter().all(|unit| {
            new.units.contains(unit)
                || crate::soundness_guards::retired_duplicate_replacement(unit)
                    .is_some_and(|canonical| new.units.contains(canonical))
                || self.retired.unit(unit)
        })
    }

    fn keeps_callers(&self, old: &Layer, new: &Layer) -> bool {
        old.callers.iter().all(|(binding, sites)| {
            let Some(updated) = new.callers.get(binding) else {
                return binding
                    .split_once('#')
                    .is_some_and(|(unit, _)| self.retired.unit(unit));
            };
            let file = |site: &String| site.split_once("::").map(|(path, _)| path.to_owned());
            let deleted = sites
                .iter()
                .filter(|site| !updated.contains(*site))
                .filter(|site| file(site).is_some_and(|path| self.retired.path(&path)))
                .count();
            !updated.is_empty()
                && updated.len() >= sites.len().saturating_sub(deleted)
                && sites.iter().all(|site| {
                    updated.contains(site)
                        || file(site).is_some_and(|path| !new.sources.contains(&path))
                })
        })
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
            if !valid_strings(&[id, &l.gap]) || !valid_set(&l.laws) || !valid_set(&l.sources) {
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
            used.extend(l.units.iter());
        }
        if !used.iter().copied().eq(units.keys()) {
            let actual: BTreeSet<_> = units.keys().collect();
            let delta: Vec<_> = used.symmetric_difference(&actual).collect();
            return Err(bad(&format!("unbound or unknown proof units {delta:?}")));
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
                    && self.keeps_units(layer, new)
                    && self.keeps_callers(layer, new)
            }) {
                reject(id);
            }
        }
        for (id, feature) in &old.features {
            let Some(new) = self.features.get(id) else {
                if !self.retired.feature(id, &feature.entries) {
                    reject(id);
                }
                continue;
            };
            if !(feature
                .entries
                .iter()
                .all(|entry| new.entries.contains(entry) || self.retired.entry(entry))
                && feature.layers.is_subset(&new.layers)
                && feature.profiles.is_subset(&new.profiles)
                && feature.role == new.role
                && feature.when == new.when
                && feature.success == new.success
                && feature.forbid == new.forbid)
            {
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
    }

    pub(super) fn lost_operations(
        &self,
        old: &BTreeMap<String, String>,
        writes: &Names,
        inventory: &surfaces::Inventory,
    ) -> Vec<String> {
        old.iter()
            .filter(|(route, operation)| match inventory.client.get(*route) {
                Some(current) => {
                    current != *operation
                        || inventory.committing_operations.contains(*route)
                            != writes.contains(*route)
                }
                None => !self.retired.operation(route, operation),
            })
            .map(|(route, operation)| format!("{operation} {route}"))
            .collect()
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
        let old = Self::parse(&required_base_file(root, commit, CONTRACTS)?)?;
        self.regressions(&old, findings);
        self.retired.compare(
            &old.retired,
            &old.surface(),
            &self.surface(),
            |path| in_base(root, commit, path),
            |path| present(root, path),
            findings,
        )?;
        for key in lost_mediations(&old, self, |key| effects::active_site(graph, key)) {
            findings.push(violation(
                "assurance-regression",
                bad(&format!("removed or reassigned mediation binding {key}")),
            ));
        }
        let (old, writes) = surfaces::api(&required_base_file(root, commit, surfaces::OPENAPI)?)?;
        for lost in self.lost_operations(&old, &writes, inventory) {
            findings.push(violation(
                "lost-client-operation",
                format!("{}: {lost}", surfaces::OPENAPI),
            ));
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
        let raw = required_base_file(root, commit, surfaces::LEGACY_API)?;
        let (old, writes) =
            surfaces::api(&raw).map_err(|e| e.replace(surfaces::OPENAPI, surfaces::LEGACY_API))?;
        if inventory.legacy_client != old || inventory.legacy_committing_operations != writes {
            findings.push(violation(
                "legacy-client-drift",
                format!(
                    "{}: archived operations or commit semantics changed",
                    surfaces::LEGACY_API
                ),
            ));
        }
        effects::compare(root, commit, graph, self, findings)?;
        Ok(commit.to_owned())
    }
}
