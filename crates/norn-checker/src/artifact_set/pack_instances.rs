//! PACK-PIN-1: composition `business_pack` instance declarations, their pins
//! and the acyclic instance graph.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactPayload, PackInstance};

use super::{finding, scope_conflict};
use crate::Diagnostic;
use crate::graph::{cycle_groups, topological_order};
use norn_ir::business_pack::BindingObligation;

fn collect_pack_instance_declarations<'a>(
    pool: &[&'a ArtifactEnvelope],
    findings: &mut Vec<Diagnostic>,
) -> Vec<(&'a ArtifactEnvelope, String, PackInstance)> {
    let mut declarations = Vec::new();
    for owner in pool {
        let ArtifactPayload::BusinessPack(payload) = &owner.payload else {
            continue;
        };
        let Some(raw) = payload.instances.as_value() else {
            continue;
        };
        let invalid = |pointer: &str| {
            finding(
                "core.composition.unresolved_pin",
                "expected scoped pack instances with exact release pins".into(),
                owner,
                pointer,
            )
        };
        let Some(items) = raw.as_array() else {
            findings.push(invalid("/payload/instances"));
            continue;
        };
        for (index, value) in items.iter().enumerate() {
            let pointer = format!("/payload/instances/{index}");
            match serde_json::to_value(value).and_then(serde_json::from_value) {
                Ok(instance) => declarations.push((*owner, pointer, instance)),
                Err(_) => findings.push(invalid(&pointer)),
            }
        }
    }
    declarations
}

/// An installed instance pins a release even when absent from payload.artifacts.
/// A referenced instance's declaration also determines its downstream imports.
/// Instance edges need not follow dependency order, so visit each reachable ID once.
pub(super) fn sealed_ids(
    pool: &[&ArtifactEnvelope],
    roots: &BTreeSet<String>,
) -> Result<BTreeSet<String>, Vec<Diagnostic>> {
    let mut findings = Vec::new();
    let declarations = collect_pack_instance_declarations(pool, &mut findings);
    let graph = resolve_instances(pool, &declarations, &mut findings);
    if !findings.is_empty() {
        return Err(findings);
    }
    let mut edges = BTreeMap::new();
    for (index, (owner, _, instance)) in declarations.iter().enumerate() {
        let targets = edges
            .entry(owner.artifact_id.clone())
            .or_insert_with(BTreeSet::new);
        targets.insert(instance.pack.artifact_id.clone());
        for target in graph.edges.get(&index).into_iter().flatten() {
            if let Some((provider, _, _)) = declarations.get(*target) {
                targets.insert(provider.artifact_id.clone());
            }
        }
    }
    for artifact in pool {
        edges
            .entry(artifact.artifact_id.clone())
            .or_default()
            .extend(
                super::references(artifact)
                    .into_iter()
                    .map(|edge| edge.artifact_id),
            );
    }
    let mut pending = roots.clone();
    let mut protected = BTreeSet::new();
    while let Some(id) = pending.pop_first() {
        if let Some(targets) = edges.remove(&id) {
            pending.extend(targets);
            protected.insert(id);
        }
    }
    Ok(protected)
}

/// PACK-PIN-1: unique scoped IDs, exact endpoints and an acyclic instance graph.
pub(super) fn check_pack_instances(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    review_pack_bindings(artifacts, base).findings
}

/// Instance graph findings and outstanding decisions. A clean review still
/// requires ordinary artifact-set admission before installation.
#[derive(Debug)]
pub struct BindingReview {
    /// Includes invalid contracts, dangling pins and graph cycles.
    pub findings: Vec<Diagnostic>,
    /// Stable scope, consumer, alias and dependency order.
    pub obligations: Vec<BindingObligation>,
}

fn valid_import_aliases(instance: &PackInstance) -> bool {
    let mut aliases = BTreeSet::new();
    instance
        .imports
        .keys()
        .all(|alias| !alias.trim().is_empty() && aliases.insert(norn_canonical::nfc(alias)))
}

fn has_blank_scope(scope: &crate::entity_scopes::ScopeKey) -> bool {
    scope.iter().flatten().any(|value| value.trim().is_empty())
}

/// Discover bindings across candidates and the retained base without mutating either.
#[must_use]
pub fn review_pack_bindings(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> BindingReview {
    let pool: Vec<_> = base.iter().chain(artifacts).collect();
    let mut findings = Vec::new();
    let declarations = collect_pack_instance_declarations(&pool, &mut findings);
    let graph = resolve_instances(&pool, &declarations, &mut findings);
    let obligations = super::bindings::discover(
        &graph.releases,
        &declarations,
        &graph.valid,
        &graph.edges,
        &graph.blocked,
        &mut findings,
    );
    BindingReview {
        findings,
        obligations,
    }
}

/// Admission and sealing must resolve the same scoped release and instance
/// edges. Only admission needs the additional search for proposed repairs.
struct InstanceGraph<'a> {
    releases: super::bindings::Releases<'a>,
    edges: BTreeMap<usize, BTreeSet<usize>>,
    valid: BTreeSet<usize>,
    blocked: BTreeSet<usize>,
}

fn resolve_instances<'a>(
    pool: &[&'a ArtifactEnvelope],
    declarations: &[(&ArtifactEnvelope, String, PackInstance)],
    findings: &mut Vec<Diagnostic>,
) -> InstanceGraph<'a> {
    let mut valid = BTreeSet::new();
    let mut dangling = BTreeSet::new();
    let mut edges = BTreeMap::new();
    let mut by_identity = BTreeMap::<(crate::entity_scopes::ScopeKey, &str), Vec<usize>>::new();
    for (index, (_, _, instance)) in declarations.iter().enumerate() {
        by_identity
            .entry((
                crate::entity_scopes::scope_key(&instance.scope),
                instance.instance_id.as_str(),
            ))
            .or_default()
            .push(index);
    }
    let mut seen_instances = BTreeSet::new();
    let releases = super::bindings::index_releases(pool, !declarations.is_empty(), findings);
    for (index, (owner, pointer, instance)) in declarations.iter().enumerate() {
        let mut reject =
            |code, reason: &str| findings.push(finding(code, reason.into(), owner, pointer));
        let instance_scope = crate::entity_scopes::scope_key(&instance.scope);
        if instance.instance_id.trim().is_empty()
            || !seen_instances.insert((instance_scope.clone(), instance.instance_id.as_str()))
        {
            reject(
                "core.composition.duplicate_instance",
                "instance ID must be non-empty and unique in its scoped graph",
            );
        }
        let pinned = releases
            .by_digest
            .get(&instance.pack.sha256)
            .copied()
            .flatten()
            .is_some_and(|pack| {
                pack.artifact_id == instance.pack.artifact_id
                    && pack.version == instance.pack.version
                    && scope_conflict(&instance.scope, &pack.scope).is_none()
            });
        if !pinned
            || has_blank_scope(&instance_scope)
            || scope_conflict(&instance.scope, &owner.scope).is_some()
        {
            reject(
                "core.composition.unresolved_pin",
                "instance pack must resolve uniquely by scope, exact version and semantic digest",
            );
        } else if by_identity
            .get(&(instance_scope.clone(), instance.instance_id.as_str()))
            .is_some_and(|ids| ids.len() == 1)
            && !instance.instance_id.trim().is_empty()
        {
            valid.insert(index);
        }
        if !valid_import_aliases(instance) {
            reject(
                "core.composition.unresolved_pin",
                "instance import aliases must be non-empty and canonically unique",
            );
            valid.remove(&index);
        }
        let targets = edges.entry(index).or_insert_with(BTreeSet::new);
        for reference in instance.imports.values().chain(&instance.instances) {
            let resolved = by_identity
                .get(&(instance_scope.clone(), reference.instance_id.as_str()))
                .filter(|ids| ids.len() == 1)
                .and_then(|ids| ids.first().copied())
                .filter(|&target| {
                    declarations
                        .get(target)
                        .is_some_and(|(_, _, decl)| decl.pack == reference.pack)
                });
            if let Some(target) = resolved {
                targets.insert(target);
            } else {
                dangling.insert(index);
                reject(
                    "core.composition.unresolved_pin",
                    "instance reference must resolve uniquely in the same scope with its exact pack pin",
                );
            }
        }
    }
    let blocked = unavailable_providers(&edges, declarations, &valid, dangling, findings);
    InstanceGraph {
        releases,
        edges,
        valid,
        blocked,
    }
}

/// Keep the consumer visible for repair, but never offer an instance whose
/// own import or containment chain cannot be resolved. Kahn order visits each
/// acyclic prerequisite before its dependents.
fn unavailable_providers(
    edges: &BTreeMap<usize, BTreeSet<usize>>,
    declarations: &[(&ArtifactEnvelope, String, PackInstance)],
    valid: &BTreeSet<usize>,
    mut dangling: BTreeSet<usize>,
    findings: &mut Vec<Diagnostic>,
) -> BTreeSet<usize> {
    let (ordered, mut blocked) = topological_order(edges, |index| index);
    for group in cycle_groups(edges, &blocked) {
        if let Some((owner, pointer, _)) = group.first().and_then(|index| declarations.get(*index))
        {
            findings.push(finding(
                "core.composition.instance_cycle",
                "instance imports and containment must be acyclic".into(),
                owner,
                pointer,
            ));
        }
    }
    for index in ordered {
        if !BTreeSet::contains(valid, &index)
            || edges
                .get(&index)
                .is_some_and(|targets| !targets.is_disjoint(&dangling))
        {
            dangling.insert(index);
        }
    }
    blocked.extend(dangling);
    blocked
}
