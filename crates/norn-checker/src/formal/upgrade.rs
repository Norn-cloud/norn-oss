//! Compare two admitted snapshots before an install changes the active definitions.

use norn_ir::{ArtifactEnvelope, ArtifactKind, PropertyTypeName};
use std::collections::{BTreeMap, BTreeSet};

use super::{UpgradeVerdict, check_law_set_lock, check_lifecycle_upgrade};
use crate::{Diagnostic, DiagnosticSeverity, EffectiveCatalog};

fn preserved_guards(old: &norn_ir::Lifecycle, next: &norn_ir::Lifecycle) -> bool {
    let candidate: BTreeMap<_, _> = next
        .transitions
        .iter()
        .map(|t| (t.id.as_str(), t))
        .collect();
    old.transitions.iter().all(|previous| {
        let Some(replacement) = candidate.get(previous.id.as_str()) else {
            return false;
        };
        if previous.trigger != replacement.trigger || previous.is_fact() != replacement.is_fact() {
            return false;
        }
        if replacement
            .guards
            .iter()
            .all(|g| previous.guards.contains(g))
        {
            return true;
        }
        let conjunction = |guards: &[norn_ir::ZenExpression]| {
            if guards.is_empty() {
                "true".into()
            } else {
                guards
                    .iter()
                    .map(|s| format!("({})", s.as_str()))
                    .collect::<Vec<_>>()
                    .join(" and ")
            }
        };
        let before = conjunction(&previous.guards);
        let after = conjunction(&replacement.guards);
        !before.contains('/')
            && !after.contains('/')
            && super::octagon::scaled::check_guard_entailment(&before, &after) == Ok(true)
    })
}

fn simulation_size(machine: &norn_ir::Lifecycle) -> usize {
    machine
        .initial
        .len()
        .saturating_add(machine.terminal.len())
        .saturating_add(
            machine
                .transitions
                .iter()
                .map(|t| t.from.len().saturating_add(1))
                .sum::<usize>(),
        )
}

/// Check law preservation and the effective lifecycle of each installed object.
/// The proposed set must already have passed ordinary artifact admission.
#[must_use]
pub fn check_upgrade(
    before: &[ArtifactEnvelope],
    after: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> Vec<Diagnostic> {
    let after_by_id: BTreeMap<_, _> = after.iter().map(|a| (&a.artifact_id, a)).collect();
    let mut out = Vec::new();
    for artifact in before.iter().filter(|a| a.kind() == ArtifactKind::Law) {
        let replacement = after_by_id.get(&artifact.artifact_id).copied();
        if replacement == Some(artifact) {
            continue;
        }
        let old = crate::core_preservation::decode_law(artifact);
        let new = replacement
            .filter(|a| a.scope == artifact.scope)
            .and_then(crate::core_preservation::decode_law);
        let report = check_law_set_lock(old.as_slice(), new.as_slice());
        if old.is_none() || !report.is_admitted() {
            out.push(super::finding(
                "verification.upgrade.law_lock",
                DiagnosticSeverity::Error,
                &artifact.artifact_id,
                "/payload",
                format!(
                    "installed law cannot be preserved: {:?}",
                    report.blocking_law_ids
                ),
            ));
        }
    }
    if before
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Entity)
        .all(|a| after_by_id.get(&a.artifact_id).copied() == Some(a))
        && before
            .iter()
            .filter(|a| a.kind() == ArtifactKind::Entity)
            .count()
            == after
                .iter()
                .filter(|a| a.kind() == ArtifactKind::Entity)
                .count()
    {
        return out;
    }
    let before_by_id: BTreeMap<_, _> = before.iter().map(|a| (&a.artifact_id, a)).collect();
    let prior = EffectiveCatalog::from_artifacts_with_registry(before, registry);
    let next = EffectiveCatalog::from_artifacts_with_registry(after, registry);
    for (id, object) in &prior.by_artifact {
        let Ok(object) = object else { continue };
        let candidate = next.object_type(id).and_then(Result::ok).filter(|o| {
            o.name == object.name
                && before_by_id
                    .get(id)
                    .zip(after_by_id.get(id))
                    .is_some_and(|(old, new)| old.scope == new.scope)
        });
        for machine in &object.lifecycles {
            let old = &machine.lifecycle;
            let new = candidate.and_then(|o| {
                o.lifecycles
                    .iter()
                    .map(|l| &l.lifecycle)
                    .find(|l| l.property == old.property)
            });
            if new == Some(old) {
                continue;
            }
            let reason = match new {
                None => "the installed lifecycle was removed".into(),
                Some(new) if simulation_size(old).saturating_mul(simulation_size(new)) > 65_536 => {
                    "lifecycle simulation exceeds its state-pair budget".into()
                }
                Some(new) if !preserved_guards(old, new) => {
                    "installed event triggers or enabled transition guards cannot be preserved"
                        .into()
                }
                Some(new) => match check_lifecycle_upgrade(old, new, &BTreeSet::new()) {
                    UpgradeVerdict::HotUpgradeable { .. } => continue,
                    UpgradeVerdict::MigrationRequired {
                        stranded_states,
                        broken_transitions,
                    } => format!(
                        "{} stranded states and {} incompatible transitions",
                        stranded_states.len(),
                        broken_transitions.len()
                    ),
                },
            };
            out.push(super::finding(
                "verification.upgrade.lifecycle",
                DiagnosticSeverity::Error,
                id,
                "/payload/objectType/lifecycles",
                format!(
                    "{}.{}: {reason}",
                    object.name.as_str(),
                    old.property.as_str()
                ),
            ));
        }
    }
    out
}
