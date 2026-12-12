//! PACK-PIN-1: composition `business_pack` instance declarations, their pins
//! and the acyclic instance graph.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactKind, ArtifactPayload, PackInstance};

use super::{finding, scope_conflict};
use crate::Diagnostic;
use crate::graph::{cycle_groups, topological_order};

fn collect_pack_instance_declarations<'a>(
    pool: &[&'a ArtifactEnvelope],
) -> Vec<(&'a ArtifactEnvelope, String, PackInstance)> {
    let mut declarations = Vec::new();
    for owner in pool {
        if let ArtifactPayload::BusinessPack(payload) = &owner.payload {
            let instances: Vec<PackInstance> = payload
                .instances
                .as_value()
                .and_then(|value| serde_json::to_value(value).ok())
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or_default();
            for (index, instance) in instances.into_iter().enumerate() {
                declarations.push((*owner, format!("/payload/instances/{index}"), instance));
            }
        }
    }
    declarations
}

fn count_pack_pin_matches(
    pool: &[&ArtifactEnvelope],
    instance: &PackInstance,
    pack_hashes: &mut BTreeMap<usize, Option<String>>,
) -> usize {
    pool.iter()
        .enumerate()
        .filter(|(pack_index, pack)| {
            pack.kind() == ArtifactKind::BusinessPack
                && pack.artifact_id == instance.pack.artifact_id
                && pack.version == instance.pack.version
                && scope_conflict(&instance.scope, &pack.scope).is_none()
                && pack_hashes
                    .entry(*pack_index)
                    .or_insert_with(|| {
                        crate::receipt::ArtifactRef::of(pack)
                            .ok()
                            .map(|pin| pin.sha256)
                    })
                    .as_deref()
                    == Some(instance.pack.sha256.as_str())
        })
        .count()
}

/// PACK-PIN-1: unique scoped IDs, exact endpoints and an acyclic instance graph.
pub(super) fn check_pack_instances(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let pool: Vec<_> = base.iter().chain(artifacts).collect();
    let declarations = collect_pack_instance_declarations(&pool);
    let mut findings = super::bindings::check(&pool, &declarations);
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
    let mut pack_hashes = BTreeMap::<usize, Option<String>>::new();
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
        let matches = count_pack_pin_matches(&pool, instance, &mut pack_hashes);
        if matches != 1 || scope_conflict(&instance.scope, &owner.scope).is_some() {
            reject(
                "core.composition.unresolved_pin",
                "instance pack must resolve uniquely by scope, exact version and semantic digest",
            );
        }
        if instance.imports.keys().any(|alias| alias.trim().is_empty()) {
            reject(
                "core.composition.unresolved_pin",
                "instance import aliases must be non-empty",
            );
        }
        let targets = edges.entry(index).or_insert_with(BTreeSet::new);
        for reference in instance.imports.values().chain(&instance.instances) {
            let resolved: Vec<_> = by_identity
                .get(&(instance_scope.clone(), reference.instance_id.as_str()))
                .into_iter()
                .flatten()
                .copied()
                .filter(|&target| {
                    declarations
                        .get(target)
                        .is_some_and(|(_, _, decl)| decl.pack == reference.pack)
                })
                .collect();
            if let [target] = resolved.as_slice() {
                targets.insert(*target);
            } else {
                reject(
                    "core.composition.unresolved_pin",
                    "instance reference must resolve uniquely in the same scope with its exact pack pin",
                );
            }
        }
    }
    let (_, blocked) = topological_order(&edges, |index| index);
    for group in cycle_groups(&edges, &blocked) {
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
    findings
}
