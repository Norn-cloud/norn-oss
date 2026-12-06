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
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let mut read_coverage: BTreeMap<String, ReadCoverage> = BTreeMap::new();
    let mut action_roles: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for artifact in base.iter().chain(artifacts.iter()) {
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
                if roles.is_empty() {
                    entry.unconditional = true;
                } else {
                    entry.roles.extend(roles.iter().cloned());
                }
            }
        }
    }

    if read_coverage.is_empty() {
        return Vec::new();
    }

    let mut diagnostics = Vec::new();
    for artifact in artifacts {
        let Some(action) = decode_action(artifact) else {
            continue;
        };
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
