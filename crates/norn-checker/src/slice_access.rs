//! Static admission diagnostic for action read slices and aggregates over
//! read-governed object types (`#147`).
//!
//! When an admitted action declares `slice` or `aggregates` reading an object
//! type governed by explicit read rules (`READ_ACTION` / `SLICE_READ_ACTION`),
//! every role granted permission to invoke that action must also hold either
//! direct read authority or purpose-scoped slice read authority on the sliced
//! type; otherwise runtime execution refuses the action at the slice gate.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::{AccessCondition, AccessIr, PolicyRoot, READ_ACTION, SLICE_READ_ACTION};
use norn_ir::{ActionRoot, ArtifactEnvelope, ArtifactKind, DiagnosticSeverity};

use crate::Diagnostic;

/// Diagnostic code emitted when a role permitted to invoke an action lacks
/// direct or slice read policy coverage for a read-governed slice target.
pub(crate) const MISSING_SLICE_READ_POLICY: &str = "artifact_set.action.missing_slice_read_policy";

#[derive(Default)]
struct ReadCoverage {
    unconditional: bool,
    roles: BTreeSet<String>,
}

impl ReadCoverage {
    fn include(&mut self, roles: &[String]) {
        self.unconditional |= roles.is_empty();
        self.roles.extend(roles.iter().cloned());
    }

    fn include_rule(&mut self, rule: &norn_ir::access::AccessRule) {
        let mut clauses = rule.all_of.iter().filter_map(|condition| match condition {
            AccessCondition::Role(required) => Some(&required.any_of),
            AccessCondition::Resource(_)
            | AccessCondition::Rel(_)
            | AccessCondition::Marking(_)
            | AccessCondition::Context(_)
            | AccessCondition::Entitlement(_) => None,
        });
        if let Some(first) = clauses.next() {
            let mut roles: BTreeSet<_> = first.iter().cloned().collect();
            for clause in clauses {
                let allowed = clause.iter().cloned().collect();
                roles = roles.intersection(&allowed).cloned().collect();
            }
            self.roles.extend(roles);
        } else {
            self.unconditional = true;
        }
    }

    fn omits(&self, role: &str) -> bool {
        !self.unconditional && !self.roles.contains(role)
    }
}

fn rule_roles(conditions: &[AccessCondition]) -> Vec<String> {
    let mut roles = Vec::new();
    for condition in conditions {
        if let AccessCondition::Role(role) = condition {
            roles.extend(role.any_of.iter().cloned());
        }
    }
    roles
}

fn decode_access_ir(artifact: &ArtifactEnvelope) -> Option<AccessIr> {
    if artifact.kind() != ArtifactKind::Policy {
        return None;
    }
    let root: PolicyRoot = artifact.payload.to_json_value().decode().ok()?;
    match root {
        PolicyRoot::Access(access) => Some(access),
        PolicyRoot::Obligations(_) | PolicyRoot::Approval(_) => None,
    }
}

fn decode_action(artifact: &ArtifactEnvelope) -> Option<ActionRoot> {
    if artifact.kind() != ArtifactKind::Action {
        return None;
    }
    artifact.payload.to_json_value().decode().ok()
}

/// Check candidate actions' `slice` and `aggregates` targets against all
/// visible `AccessIr` policies in `artifacts` and `base`.
#[must_use]
pub(crate) fn check_slice_read_admission(
    artifacts: &[ArtifactEnvelope],
    context: &crate::EntityArtifactSetContext<'_>,
    views: &crate::entity_scopes::ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let mut read_coverage: BTreeMap<String, ReadCoverage> = BTreeMap::new();
    let mut action_roles: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for artifact in context.base.iter().chain(artifacts.iter()) {
        let Some(access) = decode_access_ir(artifact) else {
            continue;
        };
        for rule in &access.rules {
            let roles = rule_roles(&rule.all_of);
            let mut is_read = false;
            for action in &rule.actions {
                if action == READ_ACTION || action == SLICE_READ_ACTION {
                    is_read = true;
                } else if !roles.is_empty() {
                    action_roles
                        .entry(action.clone())
                        .or_default()
                        .extend(roles.iter().cloned());
                }
            }
            if is_read {
                let entry = read_coverage
                    .entry(rule.resource_type.as_str().to_owned())
                    .or_default();
                entry.include(&roles);
            }
        }
    }

    if read_coverage.is_empty() {
        return Vec::new();
    }

    let mut diagnostics = if read_coverage.len() > 1 {
        subtype_warnings(artifacts, views)
    } else {
        Vec::new()
    };
    for artifact in artifacts {
        let Some(action) = decode_action(artifact) else {
            continue;
        };
        if action.slice_read_policy != norn_ir::SliceReadPolicy::ExplicitGrant {
            continue;
        }
        let Some(caller_roles) = action_roles.get(&action.action_id) else {
            continue;
        };
        let mut sliced_types = BTreeSet::new();
        for slice in &action.slice {
            sliced_types.insert(slice.object_type.as_str().to_owned());
        }
        for agg in &action.aggregates {
            sliced_types.insert(agg.object_type.as_str().to_owned());
        }
        for object_type in sliced_types {
            let Some(coverage) = read_coverage.get(&object_type) else {
                continue;
            };
            if coverage.unconditional {
                continue;
            }
            let missing_roles: Vec<&str> = caller_roles
                .difference(&coverage.roles)
                .map(String::as_str)
                .collect();
            if missing_roles.is_empty() {
                continue;
            }
            diagnostics.push(Diagnostic::from_legacy(norn_ir::Diagnostic {
                code: MISSING_SLICE_READ_POLICY.to_owned(),
                severity: DiagnosticSeverity::Warning,
                message: format!(
                    "action `{}` reads governed slice type `{object_type}` without `{SLICE_READ_ACTION}` or `{READ_ACTION}` coverage for role(s): {}",
                    action.action_id,
                    missing_roles.join(", "),
                ),
                path: None,
                artifact_id: Some(artifact.artifact_id.clone()),
                remediation: None,
            }));
        }
    }
    diagnostics
}

/// Each governing type must grant the same read purpose. Direct access on a
/// subtype can therefore be narrowed by a slice-only policy on an ancestor.
fn subtype_warnings(
    artifacts: &[ArtifactEnvelope],
    views: &crate::entity_scopes::ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let scopes: BTreeMap<_, _> = artifacts
        .iter()
        .filter(|a| matches!(a.kind(), ArtifactKind::Entity | ArtifactKind::Policy))
        .map(|a| (crate::entity_scopes::scope_key(&a.scope), a))
        .collect();
    scopes
        .into_values()
        .flat_map(|consumer| intersections_in(views.known(consumer)))
        .collect()
}

#[derive(Default)]
struct ReadPurposes {
    direct: ReadCoverage,
    slice: ReadCoverage,
}

fn intersections_in(view: &crate::entity_scopes::ScopedView<'_>) -> Vec<Diagnostic> {
    let mut coverage = BTreeMap::<String, ReadPurposes>::new();
    let mut owners = BTreeMap::new();
    let mut changed_types = BTreeSet::new();
    for (artifact, candidate) in view
        .installed()
        .iter()
        .map(|a| (*a, false))
        .chain(view.candidates().iter().map(|a| (*a, true)))
    {
        let Some(access) = decode_access_ir(artifact) else {
            continue;
        };
        for (index, rule) in access.rules.iter().enumerate() {
            for purpose in &rule.actions {
                if purpose != READ_ACTION && purpose != SLICE_READ_ACTION {
                    continue;
                }
                let resource = &rule.resource_type.0;
                if candidate {
                    changed_types.insert(resource.clone());
                }
                owners
                    .entry(resource.clone())
                    .or_insert((&artifact.artifact_id, index));
                let grants = coverage.entry(resource.clone()).or_default();
                if purpose == READ_ACTION {
                    grants.direct.include_rule(rule);
                }
                grants.slice.include_rule(rule);
            }
        }
    }
    if coverage.len() < 2 {
        return Vec::new();
    }
    let catalog = view.catalog();
    changed_types.extend(
        view.candidates()
            .iter()
            .filter_map(|a| catalog.object_type(&a.artifact_id)?.ok())
            .map(|obj| obj.name.0.clone()),
    );
    let mut diagnostics = Vec::new();
    let changed = |ty: &str| changed_types.contains(ty);
    for (subtype, grants) in &coverage {
        let Some(Ok(object)) = catalog.object_type_named(subtype) else {
            continue;
        };
        let mut conflicts = Vec::new();
        for parent in object
            .lineage
            .iter()
            .skip(1)
            .map(norn_ir::ObjectTypeName::as_str)
            .chain(object.interfaces.iter().map(norn_ir::InterfaceName::as_str))
        {
            if !changed(subtype) && !changed(parent) {
                continue;
            }
            let Some(parent_grants) = coverage.get(parent) else {
                continue;
            };
            let missing: BTreeSet<_> = grants
                .direct
                .roles
                .iter()
                .filter(|role| parent_grants.direct.omits(role))
                .chain(
                    grants
                        .slice
                        .roles
                        .iter()
                        .filter(|role| parent_grants.slice.omits(role)),
                )
                .map(String::as_str)
                .collect();
            if !missing.is_empty() {
                conflicts.push(format!(
                    "{parent} ({})",
                    missing.into_iter().collect::<Vec<_>>().join(", ")
                ));
            }
        }
        if let Some((id, rule)) = owners.get(subtype)
            && !conflicts.is_empty()
        {
            diagnostics.push(Diagnostic::from_legacy(norn_ir::Diagnostic {
                code: "artifact_set.access.subtype_read_intersection".to_owned(),
                severity: DiagnosticSeverity::Warning,
                message: format!("read access granted on `{subtype}` also requires the corresponding read grant on each governing type. Missing roles: {}", conflicts.join("; ")),
                path: Some(format!("/payload/rules/{rule}")), artifact_id: Some((*id).clone()), remediation: None,
            }));
        }
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_scopes::ScopedViews;
    use serde_json::json;

    #[test]
    fn slice_read_policy_controls_missing_slice_warning() {
        let env = |id: &str, kind: &str, payload: serde_json::Value| -> ArtifactEnvelope {
            serde_json::from_value(json!({
                "artifactId": id, "version": "1.0.0", "irVersion": "0.1",
                "scope": {"orgId": "o", "environmentId": "e"}, "lifecycle": "draft",
                "kind": kind, "namespace": "hr", "name": id, "dependencies": [],
                "provenance": {"source": "system"}, "payload": payload
            }))
            .expect("artifact")
        };
        let entity = env(
            "hr.Party.entity",
            "entity",
            json!({
                "entityVersion": "2.0",
                "objectType": {"name": "hr.Party", "properties": [{"id": "id", "type": {"kind": "text"}}]}
            }),
        );
        let policy = env(
            "hr.access.policy",
            "policy",
            json!({
                "accessVersion": "0.1", "policyId": "hr.access",
                "rules": [
                    {"ruleId": "read", "actions": ["norn.read"], "resourceType": "hr.Party",
                     "scope": {"dimensions": ["org", "environment"]}, "allOf": [{"role": {"anyOf": ["admin"]}}]},
                    {"ruleId": "call", "actions": ["hr.act"], "resourceType": "hr.Party",
                     "scope": {"dimensions": ["org", "environment"]}, "allOf": [{"role": {"anyOf": ["member"]}}]}
                ]
            }),
        );
        for (mode, expected_warning) in [("action_governed", false), ("explicit_grant", true)] {
            let action = env(
                "hr.act.action",
                "action",
                json!({
                    "actionId": "hr.act", "idempotent": true, "ledgered": true,
                    "sliceReadPolicy": mode, "scopeRequired": ["orgId", "environmentId"],
                    "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]},
                    "outputSchema": {"type": "object", "properties": {}},
                    "access": {"artifactId": "hr.access.policy", "version": "1.0.0"},
                    "slice": [{"name": "p", "objectType": "hr.Party", "key": {"property": {"from": "input", "property": "id"}}}],
                    "writes": [{"entityKind": "hr.Party", "change": "modified"}],
                    "effectProgram": {"kind": "upsert_input_object", "objectIdField": "id", "objectKind": "hr.Party", "entityArtifactId": "hr.Party.entity", "entityArtifactVersion": "1.0.0"}
                }),
            );
            let candidates = [entity.clone(), policy.clone(), action];
            let registry = BTreeSet::new();
            let ctx = crate::EntityArtifactSetContext {
                registry: &registry,
                base: &[],
                tenant: None,
            };
            let views = ScopedViews::new(&candidates, &[], &registry);
            let has_warn = check_slice_read_admission(&candidates, &ctx, &views)
                .iter()
                .any(|d| d.code.as_str() == MISSING_SLICE_READ_POLICY);
            assert_eq!(has_warn, expected_warning, "{mode}");
        }
    }
}
