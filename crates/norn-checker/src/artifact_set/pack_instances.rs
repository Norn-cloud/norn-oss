use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactPayload};

use super::{finding, scope_conflict};
use crate::Diagnostic;
use crate::graph::{cycle_groups, topological_order};
use norn_ir::pack_binding::{BindingObligation, PackInstance};

fn collect_pack_instance_declarations<'a>(
    pool: &[&'a ArtifactEnvelope],
    findings: &mut Vec<Diagnostic>,
) -> Vec<(&'a ArtifactEnvelope, String, PackInstance)> {
    let mut declarations = Vec::new();
    for owner in pool {
        let ArtifactPayload::BusinessPack(payload) = &owner.payload else {
            continue;
        };
        let Some(raw) = payload.0.get("instances") else {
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
            match value.decode::<PackInstance>() {
                Ok(instance) => declarations.push((*owner, pointer, instance)),
                Err(_) => findings.push(invalid(&pointer)),
            }
        }
    }
    declarations
}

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
        let targets = edges.entry(artifact.artifact_id.clone()).or_default();
        targets.extend(
            artifact
                .dependencies
                .iter()
                .map(|edge| edge.artifact_id.clone()),
        );
        let ArtifactPayload::BusinessPack(payload) = &artifact.payload else {
            continue;
        };
        let Some(members) = payload.0.get("artifacts") else {
            continue;
        };
        let invalid = |pointer: &str| {
            vec![finding(
                "business_pack.validation.invalid_payload",
                "expected pack members with non-empty artifact IDs".into(),
                artifact,
                pointer,
            )]
        };
        let items = members
            .as_array()
            .ok_or_else(|| invalid("/payload/artifacts"))?;
        for (index, member) in items.iter().enumerate() {
            let id = member
                .as_object()
                .and_then(|object| object.get("artifactId"))
                .and_then(norn_ir::JsonValue::as_str)
                .filter(|id| !id.trim().is_empty())
                .ok_or_else(|| invalid(&format!("/payload/artifacts/{index}/artifactId")))?;
            targets.insert(id.to_owned());
        }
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

pub(super) fn check_pack_instances(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    review_pack_bindings(artifacts, base).findings
}

#[derive(Debug)]
pub struct BindingReview {
    pub findings: Vec<Diagnostic>,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifact_set::protected_closure;
    use crate::receipt::ArtifactRef;
    use serde_json::{Value, json};

    fn pack(id: &str, members: &[&str], instances: &[Value]) -> ArtifactEnvelope {
        let artifacts: Vec<_> = members
            .iter()
            .map(
                |member| json!({"artifactId": member, "kind": "business_pack", "version": "1.0.0"}),
            )
            .collect();
        serde_json::from_value(json!({
            "irVersion": "0.1", "artifactId": id, "kind": "business_pack",
            "namespace": "sample", "name": id, "version": "1.0.0", "lifecycle": "draft",
            "scope": {"orgId": "org_demo"}, "dependencies": [],
            "provenance": {"source": "authoring_sdk"},
            "payload": {"packId": id, "packKind": "composition", "packVersion": "1.0.0",
                        "artifacts": artifacts, "instances": instances}
        }))
        .expect("pack envelope")
    }

    fn pin(release: &ArtifactEnvelope) -> Value {
        let pin = ArtifactRef::of(release).expect("release digest");
        json!({"artifactId": pin.artifact_id, "version": pin.version, "sha256": pin.sha256})
    }

    fn closure(pool: &[ArtifactEnvelope]) -> Result<BTreeSet<&str>, Vec<Diagnostic>> {
        protected_closure(pool, &BTreeSet::from(["root".to_owned()])).map(|artifacts| {
            artifacts
                .into_iter()
                .map(|a| a.artifact_id.as_str())
                .collect()
        })
    }

    #[test]
    fn pack_members_and_dependencies_are_followed_transitively() {
        let mut member = pack("member", &["nested"], &[]);
        member.dependencies.push(norn_ir::ArtifactDependency {
            artifact_id: "dependency".into(),
            kind: norn_ir::ArtifactKind::BusinessPack,
            version: None,
            required: true,
        });
        let mut pool = [
            pack("root", &["member"], &[]),
            member,
            pack("nested", &[], &[]),
            pack("dependency", &[], &[]),
            pack("unrelated", &[], &[]),
        ];
        let expected = BTreeSet::from(["root", "member", "nested", "dependency"]);
        assert_eq!(closure(&pool).expect("closure"), expected);
        pool.reverse();
        assert_eq!(closure(&pool).expect("reversed closure"), expected);
    }

    #[test]
    fn a_blank_member_id_cannot_yield_a_partial_closure() {
        let root = pack("root", &["member", " "], &[]);
        let errors = closure(&[root, pack("member", &[], &[])]).expect_err("blank member");
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].code.as_str(),
            "business_pack.validation.invalid_payload"
        );
        assert_eq!(
            errors[0].span.as_ref().map(|span| span.pointer.as_str()),
            Some("/payload/artifacts/1/artifactId")
        );
    }

    #[test]
    fn pinned_instances_include_release_members_and_refuse_stale_digests() {
        let release = pack("release", &["member"], &[]);
        let instance = json!({"instanceId": "a", "scope": {"orgId": "org_demo"},
                              "pack": pin(&release), "imports": {}, "instances": []});
        let root = pack("root", &[], &[instance]);
        let member = pack("member", &[], &[]);
        let mut pool = [root, release, member];
        assert_eq!(
            closure(&pool).expect("current release"),
            BTreeSet::from(["root", "release", "member"])
        );
        pool[1] = pack("release", &[], &[]);
        let errors = closure(&pool).expect_err("changed release");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code.as_str(), "core.composition.unresolved_pin");
    }

    #[test]
    fn an_import_back_to_the_containing_instance_refuses_the_closure() {
        let release = pack("release", &[], &[]);
        let pin = pin(&release);
        let parent = json!({"instanceId": "a", "pack": pin, "scope": {"orgId": "org_demo"},
                            "imports": {}, "instances": [{"instanceId": "b", "pack": pin}]});
        let child = json!({"instanceId": "b", "pack": pin, "scope": {"orgId": "org_demo"},
                           "imports": {"back": {"instanceId": "a", "pack": pin}}, "instances": []});
        let root = pack("root", &[], &[parent, child]);
        let errors = closure(&[root, release]).expect_err("instance cycle");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code.as_str(), "core.composition.instance_cycle");
    }
}
