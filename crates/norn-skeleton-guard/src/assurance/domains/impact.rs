use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::baseline_shrink::{base_blob, required_base_file};
use crate::{Violation, proofs, violation};

use super::super::{CONTRACTS, Contracts, effects};
use super::{INTERFACES, Manifest, Names, endpoints, fingerprint, surface};

const OBLIGATIONS: &str = crate::proofs::PINNED_CONTRACTS;
const SPOCK_OBLIGATIONS: &str = crate::proofs::PINNED_SPOCK_OBLIGATIONS;

fn obligation_domains<T>(
    modules: &BTreeMap<String, T>,
    contracts: &Contracts,
    registry_path: &str,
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
                "{registry_path}: missing or ambiguous proof domain for {module}"
            ));
        };
        result.insert(module.clone(), owner.clone());
    }
    Ok(result)
}

fn changed_obligations(before: &str, after: &str, contracts: &Contracts) -> Result<Names, String> {
    let old_values = crate::proofs::parse_contracts(before)?;
    let current_values = crate::proofs::parse_contracts(after)?;
    let mut retired_targets = Names::new();
    for (module, pins) in &old_values {
        let (prior, retired_to) = current_values.get(module).map_or_else(
            || {
                let canonical = crate::soundness_guards::retired_duplicate_replacement(module);
                (canonical.and_then(|c| current_values.get(c)), canonical)
            },
            |entries| (Some(entries), None),
        );
        if prior.is_none() && contracts.retired.unit(module) {
            continue;
        }
        for name in pins.keys() {
            if prior.is_none_or(|entries| !entries.contains_key(name)) {
                return Err(format!("{OBLIGATIONS}: removed obligation {module}#{name}"));
            }
        }
        if let Some(canonical) = retired_to {
            retired_targets.insert(canonical.to_owned());
        }
    }
    let owners = obligation_domains(&current_values, contracts, OBLIGATIONS)?;
    Ok(owners
        .into_iter()
        .filter_map(|(module, owner)| {
            (old_values.get(&module) != current_values.get(&module)
                || retired_targets.contains(&module))
            .then_some(owner)
        })
        .collect())
}

fn changed_spock_obligations(
    before: &str,
    after: &str,
    contracts: &Contracts,
) -> Result<Names, String> {
    let old_values = crate::proofs::parse_spock_obligations(before)?;
    let current_values = crate::proofs::parse_spock_obligations(after)?;
    for (unit, old_model) in &old_values {
        let Some(current_model) = current_values.get(unit) else {
            return Err(format!("{SPOCK_OBLIGATIONS}: removed Spock model {unit}"));
        };
        if current_model.model != old_model.model {
            return Err(format!(
                "{SPOCK_OBLIGATIONS}: changed Spock model name for {unit}"
            ));
        }
        for name in old_model.obligation_statements.keys() {
            if !current_model.obligation_statements.contains_key(name) {
                return Err(format!(
                    "{SPOCK_OBLIGATIONS}: removed Spock obligation {unit}#{name}"
                ));
            }
        }
    }
    let owners = obligation_domains(&current_values, contracts, SPOCK_OBLIGATIONS)?;
    Ok(owners
        .into_iter()
        .filter_map(|(unit, owner)| {
            (old_values.get(&unit) != current_values.get(&unit)).then_some(owner)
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

const LEAN_META: &[&str] = &[
    "macro",
    "macro_rules",
    "syntax",
    "declare_syntax_cat",
    "elab",
    "elab_rules",
    "notation",
    "prefix",
    "infix",
    "infixl",
    "infixr",
    "postfix",
    "initialize",
    "builtin_initialize",
    "run_cmd",
    "run_meta",
    "builtin_syntax",
    "builtin_elab",
    "builtin_macro",
    "builtin_macro_rules",
];

const LEAN_COMMANDS: &[&str] = &[
    "theorem",
    "lemma",
    "def",
    "abbrev",
    "axiom",
    "opaque",
    "structure",
    "inductive",
    "coinductive",
    "class",
    "instance",
    "example",
    "constant",
    "mutual",
    "deriving",
    "where",
    "private",
    "protected",
    "noncomputable",
    "partial",
    "unsafe",
    "scoped",
    "local",
    "nonrec",
    "public",
    "meta",
    "module",
    "import",
    "prelude",
    "namespace",
    "section",
    "end",
    "open",
    "export",
    "variable",
    "variables",
    "universe",
    "universes",
    "attribute",
    "set_option",
    "include",
    "omit",
    "simproc",
    "dsimproc",
    "builtin_simproc",
    "builtin_dsimproc",
    "register_simp_attr",
    "seal",
    "unseal",
    "add_decl_doc",
    "gen_injective_theorems",
    "recommended_spelling",
    "deprecated",
    "irreducible_def",
    "binder_predicate",
    "command_rules",
    "tactic_rules",
    "termination_by",
    "decreasing_by",
];

fn lean_first_word(text: &str) -> &str {
    let end = text
        .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .unwrap_or(text.len());
    text.get(..end).unwrap_or_default()
}

fn is_lean_command(trimmed: &str) -> bool {
    let word = lean_first_word(trimmed);
    trimmed.starts_with('#')
        || trimmed.starts_with("@[")
        || trimmed.starts_with('}')
        || LEAN_META.contains(&word)
        || LEAN_COMMANDS.contains(&word)
}

fn lean_contract(source: &str) -> Option<String> {
    if source.contains('\r')
        || source.lines().any(|line| {
            line.contains("--")
                || line.contains("/-")
                || line.contains("-/")
                || LEAN_META.contains(&lean_first_word(line.trim_start()))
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
            if line.trim_end().ends_with(":=") || line.trim_end().ends_with(":= {") {
                break;
            }
            let Some(next) = lines.next_if(|next| {
                next.starts_with(' ') && !is_lean_command(next.trim_start_matches(' '))
            }) else {
                break;
            };
            result.push(next);
            line = next;
        }
        if !line.trim_end().ends_with(":= by") {
            continue;
        }
        let mut body_indent = None;
        while let Some(current) =
            lines.next_if(|next| next.trim().is_empty() || next.starts_with([' ', '\t']))
        {
            if current.trim().is_empty() {
                if current.contains('\t') {
                    return None;
                }
                continue;
            }
            let trimmed = current.trim_start_matches(' ');
            let indent = current.len().checked_sub(trimmed.len())?;
            if indent < 2
                || indent < *body_indent.get_or_insert(indent)
                || trimmed.starts_with('\t')
                || is_lean_command(trimmed)
            {
                return None;
            }
        }
        body_indent?;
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

#[derive(Clone, Copy)]
struct Snapshot<'a> {
    contracts: &'a Contracts,
    manifest: &'a Manifest,
}

fn proof_input_domains(path: &str, manifest: &Manifest) -> Names {
    let mut domains = Names::new();
    for (id, files) in &manifest.proof_inputs {
        if !files.contains(path) {
            continue;
        }
        if manifest.links.contains_key(id) {
            if let Ok((provider, consumer)) = endpoints(id) {
                domains.insert(provider.to_owned());
                domains.insert(consumer.to_owned());
            }
        } else {
            domains.insert(id.clone());
        }
    }
    domains
}

fn static_path_domains(path: &str, contracts: &Contracts, manifest: &Manifest) -> Names {
    let mut domains = proof_input_domains(path, manifest);
    domains.extend(manifest.owner(path).cloned());
    for (id, layer) in &contracts.layers {
        if layer.sources.contains(path) || layer.units.contains(path) {
            domains.insert(id.clone());
        }
    }
    domains
}

fn path_domains(
    path: &str,
    contracts: &Contracts,
    manifest: &Manifest,
    unit_inputs: &BTreeMap<String, Vec<PathBuf>>,
) -> Names {
    let mut domains = static_path_domains(path, contracts, manifest);
    for (id, layer) in &contracts.layers {
        if layer.units.iter().any(|name| {
            unit_inputs
                .get(name)
                .is_some_and(|inputs| inputs.iter().any(|file| file == Path::new(path)))
        }) {
            domains.insert(id.clone());
        }
    }
    domains
}

fn scope_inputs(scopes: &BTreeMap<String, proofs::Scope>) -> BTreeMap<String, Vec<PathBuf>> {
    scopes
        .iter()
        .map(|(name, scope)| (name.clone(), scope.inputs.clone()))
        .collect()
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
        unit_inputs: &BTreeMap<String, Vec<PathBuf>>,
    ) {
        for path in changes {
            if matches!(path.as_str(), OBLIGATIONS | SPOCK_OBLIGATIONS) {
                continue;
            }
            if path == "verification/engine/PROMISES.md" {
                self.all(current, manifest);
                continue;
            }
            if matches!(path.as_str(), CONTRACTS | INTERFACES) {
                continue;
            }
            let domains = path_domains(path, current, manifest, unit_inputs);
            self.reprove_domains.extend(domains.iter().cloned());
            for (id, files) in &manifest.proof_inputs {
                if files.contains(path) && manifest.links.contains_key(id) {
                    self.recheck_links.insert(id.clone());
                }
            }
            if domains.is_empty() || path == "crates/norn-checker/src/proof_policy.json" {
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

    fn boundary_for_domains(
        &mut self,
        path: &str,
        domains: &Names,
        manifest: &Manifest,
    ) -> Result<(), String> {
        for domain in domains {
            self.boundary(path, domain, manifest)?;
        }
        Ok(())
    }

    fn changed_boundaries(
        &mut self,
        root: &Path,
        changes: &Names,
        old: Snapshot<'_>,
        current: Snapshot<'_>,
        unit_inputs: &BTreeMap<String, Vec<PathBuf>>,
    ) -> Result<(), String> {
        let base = self.base.clone();
        self.changed_boundaries_with(changes, old, current, unit_inputs, |path| {
            let file = root.join(path);
            let after = if file.is_file() && !file.is_symlink() {
                std::fs::read_to_string(&file).ok()
            } else {
                None
            };
            Ok((base_blob(root, &base, path)?, after))
        })
    }

    fn changed_boundaries_with(
        &mut self,
        changes: &Names,
        old: Snapshot<'_>,
        current: Snapshot<'_>,
        unit_inputs: &BTreeMap<String, Vec<PathBuf>>,
        mut read_pair: impl FnMut(&str) -> Result<(Option<String>, Option<String>), String>,
    ) -> Result<(), String> {
        for path in changes {
            if matches!(
                path.as_str(),
                OBLIGATIONS
                    | SPOCK_OBLIGATIONS
                    | CONTRACTS
                    | INTERFACES
                    | "verification/engine/PROMISES.md"
            ) {
                continue;
            }
            let old_static = static_path_domains(path, old.contracts, old.manifest);
            let current_static = static_path_domains(path, current.contracts, current.manifest);
            let mut domains = path_domains(path, current.contracts, current.manifest, unit_inputs);
            domains.extend(old_static.iter().cloned());
            if domains.is_empty() {
                continue;
            }
            let proof_bindings: Names = old
                .manifest
                .proof_inputs
                .iter()
                .chain(&current.manifest.proof_inputs)
                .filter(|(_, paths)| paths.contains(path))
                .map(|(owner, _)| owner.clone())
                .collect();
            let binding_changed = proof_bindings.iter().any(|owner| {
                old.manifest.proof_inputs.get(owner) != current.manifest.proof_inputs.get(owner)
            });
            let same_domains = old_static == current_static && !binding_changed;
            let extension = Path::new(path).extension();
            if extension.is_some_and(|ext| ext == "lean") {
                let private = if !proof_bindings.is_empty()
                    && old.manifest.owner(path).is_none()
                    && current.manifest.owner(path).is_none()
                    && same_domains
                {
                    let (before, after) = read_pair(path)?;
                    private_lean_change(before.as_deref(), after.as_deref())
                } else {
                    false
                };
                if !private {
                    self.boundary_for_domains(path, &domains, current.manifest)?;
                }
                continue;
            }
            let private = if extension.is_some_and(|ext| ext == "rs")
                && current.manifest.owner(path).is_some()
                && old.manifest.owner(path) == current.manifest.owner(path)
                && same_domains
            {
                let (before, after) = read_pair(path)?;
                private_change(path, before.as_deref(), after.as_deref())
            } else {
                false
            };
            if !private {
                self.boundary_for_domains(path, &domains, current.manifest)?;
            }
        }
        Ok(())
    }

    fn ownership(
        &mut self,
        old: Snapshot<'_>,
        current: Snapshot<'_>,
        unit_inputs: &BTreeMap<String, Vec<PathBuf>>,
    ) -> Result<(), String> {
        let prefixes: Names = old
            .manifest
            .owners
            .keys()
            .chain(current.manifest.owners.keys())
            .cloned()
            .collect();
        for prefix in &prefixes {
            if old.manifest.owners.get(prefix) != current.manifest.owners.get(prefix) {
                let mut domains =
                    path_domains(prefix, current.contracts, current.manifest, unit_inputs);
                domains.extend(static_path_domains(prefix, old.contracts, old.manifest));
                self.boundary_for_domains(prefix, &domains, current.manifest)?;
            }
        }
        Ok(())
    }

    fn interfaces(
        &mut self,
        old: &Manifest,
        current: &Manifest,
        allow_retired_assurance: bool,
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
                let removed_protected = old_files.iter().any(|file| {
                    current_files.is_none_or(|files| !files.contains(file))
                        && (!allow_retired_assurance
                            || !file.starts_with("verification/assurance/"))
                });
                if removed_protected {
                    findings.push(violation(
                        "assurance-regression",
                        format!("{INTERFACES}: removed proof input binding for {id}"),
                    ));
                }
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
                || previous.is_none_or(|p| {
                    p.sources != layer.sources
                        || p.units != layer.units
                        || p.callers != layer.callers
                })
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
    let unit_inputs = scope_inputs(scopes);
    let mut impact = Impact {
        base: base.to_owned(),
        ..Impact::default()
    };
    impact.sources(&changes, contracts, manifest, &unit_inputs);
    let after_obligations = crate::workspace_policy::read(&root.join(OBLIGATIONS))?;
    let before = required_base_file(root, base, OBLIGATIONS)?;
    for domain in changed_obligations(&before, &after_obligations, contracts)? {
        impact.boundary(OBLIGATIONS, &domain, manifest)?;
    }
    let after_spock = crate::workspace_policy::read(&root.join(SPOCK_OBLIGATIONS))?;
    let before = required_base_file(root, base, SPOCK_OBLIGATIONS)?;
    for domain in changed_spock_obligations(&before, &after_spock, contracts)? {
        impact.boundary(SPOCK_OBLIGATIONS, &domain, manifest)?;
    }
    let old_contracts = Contracts::parse(&required_base_file(root, base, CONTRACTS)?)?;
    let old_manifest = Manifest::parse(&required_base_file(root, base, INTERFACES)?)?;
    let old = Snapshot {
        contracts: &old_contracts,
        manifest: &old_manifest,
    };
    let current = Snapshot {
        contracts,
        manifest,
    };
    impact.ownership(old, current, &unit_inputs)?;
    if !impact.full_review {
        impact.changed_boundaries(root, &changes, old, current, &unit_inputs)?;
    }
    let allow_retired_assurance = changes.contains("verification/engine/PROMISES.md");
    impact.interfaces(&old_manifest, manifest, allow_retired_assurance, findings)?;
    impact.contracts(&old_contracts, contracts, manifest)?;
    Ok(impact)
}

#[cfg(test)]
mod tests {
    use super::{
        Contracts, Impact, Manifest, Names, Snapshot, changed_obligations,
        changed_spock_obligations,
    };
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    const INTERFACES: &str = include_str!("../../../../../verification/engine/interfaces.toml");
    const SPEC: &str = include_str!("../../../../../verification/engine/contracts.toml");

    #[test]
    fn a_comparison_without_its_base_files_is_an_error() -> Result<(), String> {
        let manifest = Manifest::parse(INTERFACES)?;
        let contracts = Contracts::parse(SPEC)?;
        let required = [
            super::OBLIGATIONS,
            super::SPOCK_OBLIGATIONS,
            super::CONTRACTS,
            super::INTERFACES,
        ];
        crate::assurance::base_tests::requires_each_base_file(&required, &[], |root, base| {
            let scopes = BTreeMap::new();
            let mut findings = Vec::new();
            super::compare(root, base, &contracts, &manifest, &scopes, &mut findings).map(drop)
        })
    }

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
    fn page_projection_rechecks_clearance_aggregation_and_delivery() -> Result<(), String> {
        let manifest = Manifest::parse(INTERFACES)?;
        let contracts = Contracts::parse(SPEC)?;
        let mut plan = Impact::default();
        plan.sources(
            &Names::from(["crates/norn-api/src/view_routes/pages.rs".into()]),
            &contracts,
            &manifest,
            &BTreeMap::new(),
        );
        plan.contracts(&contracts, &contracts, &manifest)?;
        assert_eq!(
            plan.reprove_domains,
            Names::from(["authority".into(), "derived".into(), "delivery".into()])
        );
        for feature in ["view", "view-lookup", "client-analytics"] {
            assert!(plan.refresh_feature_evidence.contains(feature));
        }
        assert!(!plan.full_review);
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
        plan.interfaces(&old, &current, false, &mut findings)?;
        assert_eq!(findings.len(), 1);
        assert!(plan.recheck_links.contains("durable->authority"));
        assert!(plan.reprove_domains.contains("durable"));
        assert!(plan.reprove_domains.contains("authority"));

        let mut rust_removed = Manifest::parse(INTERFACES)?;
        rust_removed.proof_inputs.remove("commit");
        let mut rust_findings = Vec::new();
        let mut rust_plan = Impact::default();
        rust_plan.interfaces(&current, &rust_removed, true, &mut rust_findings)?;
        assert_eq!(rust_findings.len(), 1);
        assert!(rust_plan.reprove_domains.contains("commit"));
        Ok(())
    }

    #[test]
    fn adding_and_removing_a_file_override_rechecks_both_effective_domains() -> Result<(), String> {
        let contracts = Contracts::parse(SPEC)?;
        let inherited = Manifest::parse(INTERFACES)?;
        let mut assigned = Manifest::parse(INTERFACES)?;
        let path = "crates/norn-cell/src/history.rs";
        assigned.owners.insert(path.into(), "authority".into());
        for (before, after) in [(&inherited, &assigned), (&assigned, &inherited)] {
            let mut plan = Impact::default();
            plan.ownership(
                Snapshot {
                    contracts: &contracts,
                    manifest: before,
                },
                Snapshot {
                    contracts: &contracts,
                    manifest: after,
                },
                &BTreeMap::new(),
            )?;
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
        plan.interfaces(&original, &edited, false, &mut out)?;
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
        plan.interfaces(&original, &edited, false, &mut out)?;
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
    fn pinned_postconditions_leave_only_with_their_retired_module() -> Result<(), String> {
        let text = include_str!("../../../../../crates/norn-skeleton-guard/verus-obligations.json");
        let original = crate::proofs::parse_contracts(text)?;
        for (module, pins) in &original {
            let mut without = original.clone();
            without.remove(module);
            let after = serde_json::to_string(&without).map_err(|error| error.to_string())?;
            let mut contracts = Contracts::parse(SPEC)?;
            assert!(changed_obligations(text, &after, &contracts).is_err());
            let record = crate::retirements::Retirement {
                units: Names::from([module.clone()]),
                ..Default::default()
            };
            contracts.retired =
                crate::retirements::Retirements(BTreeMap::from([("test".to_owned(), record)]));
            assert_eq!(
                changed_obligations(text, &after, &contracts)?,
                Names::new(),
                "{module}"
            );
            let mut fewer = original.clone();
            let kept = fewer.get_mut(module).ok_or("module")?;
            kept.remove(pins.keys().next().ok_or("pin")?);
            let after = serde_json::to_string(&fewer).map_err(|error| error.to_string())?;
            assert!(
                changed_obligations(text, &after, &contracts).is_err(),
                "{module}"
            );
        }
        Ok(())
    }

    #[test]
    fn changed_spock_obligations_map_to_their_domains_and_reject_removal() -> Result<(), String> {
        let contracts = Contracts::parse(SPEC)?;
        let original = crate::proofs::parse_spock_obligations(include_str!(
            "../../../../../crates/norn-skeleton-guard/spock-obligations.json"
        ))?;
        let unchanged = serde_json::to_string(&original).map_err(|error| error.to_string())?;
        assert!(changed_spock_obligations(&unchanged, &unchanged, &contracts)?.is_empty());
        let mut modified = original.clone();
        let entry = modified
            .get_mut("spock:prove:visibility")
            .ok_or("missing visibility pin")?;
        entry.specification_sha256 = "0".repeat(64);
        let modified_json = serde_json::to_string(&modified).map_err(|error| error.to_string())?;
        assert_eq!(
            changed_spock_obligations(&unchanged, &modified_json, &contracts)?,
            Names::from(["authority".into()])
        );
        let mut removed_obl = original.clone();
        removed_obl
            .get_mut("spock:prove:visibility")
            .ok_or("missing visibility pin")?
            .obligation_statements
            .remove("State::preserved");
        let removed_obl_json =
            serde_json::to_string(&removed_obl).map_err(|error| error.to_string())?;
        assert!(changed_spock_obligations(&unchanged, &removed_obl_json, &contracts).is_err());
        let mut removed_model = original;
        removed_model.remove("spock:prove:visibility");
        let removed_model_json =
            serde_json::to_string(&removed_model).map_err(|error| error.to_string())?;
        assert!(changed_spock_obligations(&unchanged, &removed_model_json, &contracts).is_err());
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
        let mut manifest = Manifest::parse(INTERFACES)?;
        let contracts = Contracts::parse(SPEC)?;
        let mut plan = Impact::default();
        let path = "verification/assurance/locality-test-fixture.lean";
        manifest
            .proof_inputs
            .entry("durable->authority".into())
            .or_default()
            .insert(path.into());
        manifest
            .proof_inputs
            .entry("authority->delivery".into())
            .or_default()
            .insert(path.into());
        for (id, inputs) in &manifest.proof_inputs {
            if inputs.contains(path) {
                for owner in id.split("->") {
                    plan.boundary(path, owner, &manifest)?;
                }
            }
        }
        plan.contracts(&contracts, &contracts, &manifest)?;
        assert!(plan.boundary_changes.contains(path));
        assert!(plan.recheck_links.contains("durable->authority"));
        assert!(plan.recheck_links.contains("authority->delivery"));
        assert!(!plan.recheck_links.contains("source->checker"));
        assert!(!plan.full_review);
        Ok(())
    }

    #[test]
    fn multi_domain_exported_changes_propagate_all_referencing_domains() -> Result<(), String> {
        let manifest = Manifest::parse(INTERFACES)?;
        let contracts = Contracts::parse(SPEC)?;
        let snapshot = Snapshot {
            contracts: &contracts,
            manifest: &manifest,
        };
        let host = "crates/norn-api/src/host.rs";
        let changes = Names::from([host.into()]);

        let mut private_plan = Impact::default();
        private_plan.sources(&changes, &contracts, &manifest, &BTreeMap::new());
        private_plan.changed_boundaries_with(
            &changes,
            snapshot,
            snapshot,
            &BTreeMap::new(),
            |_| {
                Ok((
                    Some("fn helper() -> u8 { 1 } pub fn serve() -> u8 { helper() }".into()),
                    Some("fn helper() -> u8 { 2 } pub fn serve() -> u8 { helper() }".into()),
                ))
            },
        )?;
        private_plan.contracts(&contracts, &contracts, &manifest)?;
        assert_eq!(
            private_plan.reprove_domains,
            Names::from(["authority".into(), "delivery".into()])
        );
        assert!(private_plan.boundary_changes.is_empty());
        assert!(private_plan.recheck_links.is_empty());
        assert!(private_plan.recompose_features.is_empty());
        assert!(!private_plan.full_review);

        let mut exported_plan = Impact::default();
        exported_plan.sources(&changes, &contracts, &manifest, &BTreeMap::new());
        exported_plan.changed_boundaries_with(
            &changes,
            snapshot,
            snapshot,
            &BTreeMap::new(),
            |_| {
                Ok((
                    Some("pub fn serve() -> u8 { 1 }".into()),
                    Some("pub fn serve() -> u8 { 2 }".into()),
                ))
            },
        )?;
        exported_plan.contracts(&contracts, &contracts, &manifest)?;
        assert_eq!(exported_plan.boundary_changes, changes);
        assert!(exported_plan.recheck_links.contains("authority->commit"));
        assert!(exported_plan.recheck_links.contains("durable->authority"));
        assert!(exported_plan.recheck_links.contains("authority->delivery"));
        assert!(exported_plan.recheck_links.contains("delivery->ui"));
        assert!(!exported_plan.recheck_links.contains("source->checker"));
        assert!(!exported_plan.full_review);

        let exact_sum = "crates/norn-ir/src/exact_sum.rs";
        let unit_changes = Names::from([exact_sum.into()]);
        let mut unit_plan = Impact::default();
        unit_plan.sources(&unit_changes, &contracts, &manifest, &BTreeMap::new());
        unit_plan.changed_boundaries_with(
            &unit_changes,
            snapshot,
            snapshot,
            &BTreeMap::new(),
            |_| {
                Ok((
                    Some("pub fn sum(x: u64) -> u64 { x }".into()),
                    Some("pub fn sum(x: u64) -> u64 { x + 1 }".into()),
                ))
            },
        )?;
        unit_plan.contracts(&contracts, &contracts, &manifest)?;
        assert_eq!(unit_plan.boundary_changes, unit_changes);
        assert!(unit_plan.recheck_links.contains("source->checker"));
        assert!(unit_plan.recheck_links.contains("checker->execution"));
        assert!(unit_plan.recheck_links.contains("execution->authority"));
        assert!(!unit_plan.recheck_links.contains("delivery->ui"));
        assert!(!unit_plan.full_review);
        Ok(())
    }

    #[test]
    fn shared_spock_and_non_lean_inputs_without_primary_owner_propagate_as_boundaries()
    -> Result<(), String> {
        let manifest = Manifest::parse(INTERFACES)?;
        let contracts = Contracts::parse(SPEC)?;
        let snapshot = Snapshot {
            contracts: &contracts,
            manifest: &manifest,
        };
        let unit_inputs = BTreeMap::from([
            (
                "spock:traces".into(),
                vec![PathBuf::from("formal/spock/commitment.spock")],
            ),
            (
                "spock:prove:commitment".into(),
                vec![PathBuf::from("formal/spock/commitment.spock")],
            ),
            (
                "spock:admission".into(),
                vec![
                    PathBuf::from("verification/kernel-v2/drivers/approval.rs"),
                    PathBuf::from("verification/kernel-v2/admission.mjs"),
                ],
            ),
            (
                "spock:projection".into(),
                vec![
                    PathBuf::from("verification/kernel-v2/drivers/approval.rs"),
                    PathBuf::from("verification/kernel-v2/admission.mjs"),
                ],
            ),
        ]);

        for (path, required_links, unrelated_link) in [
            (
                "formal/spock/commitment.spock",
                &["authority->commit", "commit->durable", "durable->authority"][..],
                "source->checker",
            ),
            (
                "verification/kernel-v2/drivers/approval.rs",
                &["authority->commit", "commit->durable", "derived->delivery"][..],
                "source->checker",
            ),
            (
                "verification/kernel-v2/admission.mjs",
                &["authority->commit", "commit->durable", "derived->delivery"][..],
                "source->checker",
            ),
            (
                "verification/engine/version_handoff.rs",
                &["authority->commit", "commit->durable", "durable->authority"][..],
                "source->checker",
            ),
            (
                "verification/engine/marking_to_grid.rs",
                &["commit->durable", "authority->commit", "derived->delivery"][..],
                "source->checker",
            ),
        ] {
            let changes = Names::from([path.into()]);
            let mut plan = Impact::default();
            plan.sources(&changes, &contracts, &manifest, &unit_inputs);
            plan.changed_boundaries_with(&changes, snapshot, snapshot, &unit_inputs, |_| {
                Ok((
                    Some("fn helper() { 1 }".into()),
                    Some("fn helper() { 2 }".into()),
                ))
            })?;
            plan.contracts(&contracts, &contracts, &manifest)?;
            assert!(plan.outside_ownership.is_empty());
            assert!(!plan.full_review);
            assert_eq!(plan.boundary_changes, changes);
            for link in required_links {
                assert!(plan.recheck_links.contains(*link), "{path} missed {link}");
            }
            assert!(!plan.recheck_links.contains(unrelated_link));
        }
        Ok(())
    }

    #[test]
    fn lean_added_declarations_and_tactic_dedents_are_not_private() {
        let before = "theorem local : 1 = 1 := by\n  rfl\n\ndef helper : Nat := 1\n";
        for rejected in [
            "theorem local : 1 = 1 := by\n  rfl\n\ntheorem added : True := by\n  trivial\n\ndef helper : Nat := 1\n",
            "theorem local : 1 = 1 := by\n  rfl\n  axiom cheat : False\n\ndef helper : Nat := 1\n",
            "theorem local : 1 = 1 := by\n  rfl\n\n  def added : Nat := 2\n\ndef helper : Nat := 1\n",
            "theorem local : 1 = 1 := by\n  rfl\n\n  theorem added : True := by\n    trivial\n\ndef helper : Nat := 1\n",
            "theorem local : 1 = 1 := by\n  rfl\n  private lemma hidden : True := trivial\n\ndef helper : Nat := 1\n",
            "theorem local : 1 = 1 := by\n  rfl\n  @[simp] theorem attr : True := trivial\n\ndef helper : Nat := 1\n",
            "theorem local : 1 = 1 := by\n  rfl\n  where\n    aux : 1 = 1 := rfl\n\ndef helper : Nat := 1\n",
            "theorem local : 1 = 1 := by\n  rfl\n  #check Nat\n\ndef helper : Nat := 1\n",
            "theorem local : 1 = 1 := by\n  rfl\n rfl\n\ndef helper : Nat := 1\n",
            "theorem local : 1 = 1 := by\n  rfl\n\trfl\n\ndef helper : Nat := 1\n",
        ] {
            assert!(!super::private_lean_change(Some(before), Some(rejected)));
        }

        let four_before = "theorem local : 1 = 1 := by\n    rfl\n\ndef helper : Nat := 1\n";
        let four_proof = "theorem local : 1 = 1 := by\n    decide\n\ndef helper : Nat := 1\n";
        let four_dedent_two =
            "theorem local : 1 = 1 := by\n    rfl\n  decide\n\ndef helper : Nat := 1\n";
        let four_dedent_three =
            "theorem local : 1 = 1 := by\n    rfl\n   decide\n\ndef helper : Nat := 1\n";
        assert!(super::private_lean_change(
            Some(four_before),
            Some(four_proof)
        ));
        assert!(!super::private_lean_change(
            Some(four_before),
            Some(four_dedent_two)
        ));
        assert!(!super::private_lean_change(
            Some(four_before),
            Some(four_dedent_three)
        ));

        let struct_before = "theorem rules : Rules := {\n  first := by\n    rfl\n  second := by\n    rfl\n}\n\ntheorem local : 1 = 1 := by\n  rfl\n";
        let struct_edited = "theorem rules : Rules := {\n  first := by\n    rfl\n  second := by\n    decide\n}\n\ntheorem local : 1 = 1 := by\n  rfl\n";
        let struct_local = "theorem rules : Rules := {\n  first := by\n    rfl\n  second := by\n    rfl\n}\n\ntheorem local : 1 = 1 := by\n  decide\n";
        assert!(!super::private_lean_change(
            Some(struct_before),
            Some(struct_edited)
        ));
        assert!(super::private_lean_change(
            Some(struct_before),
            Some(struct_local)
        ));

        let let_before = "theorem let_sig :\n    let x := 1\n    x = 1 := by\n  rfl\n";
        let let_proof = "theorem let_sig :\n    let x := 1\n    x = 1 := by\n  decide\n";
        assert!(super::private_lean_change(
            Some(let_before),
            Some(let_proof)
        ));
    }
}
