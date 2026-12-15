//! Compare two admitted snapshots before an install changes the active definitions.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactKind, Lifecycle, PropertyTypeName};

use super::{UpgradeVerdict, check_law_set_lock, check_lifecycle_upgrade};
use crate::{Diagnostic, DiagnosticSeverity, EffectiveCatalog};

fn contains_guard(
    guards: &[norn_ir::v2::core::CoreProgram],
    target: &norn_ir::v2::core::CoreProgram,
) -> bool {
    guards.contains(target)
}

fn preserved_guards(old: &Lifecycle, next: &Lifecycle) -> bool {
    let cand: BTreeMap<_, _> = next
        .transitions
        .iter()
        .map(|t| (t.id.as_str(), t))
        .collect();
    old.transitions.iter().all(|p| {
        cand.get(p.id.as_str()).is_some_and(|r| {
            p.trigger == r.trigger
                && p.is_fact() == r.is_fact()
                && p.guards.iter().all(|g| contains_guard(&r.guards, g))
        })
    })
}

fn simulation_size(m: &Lifecycle) -> usize {
    m.initial
        .len()
        .saturating_add(m.terminal.len())
        .saturating_add(
            m.transitions
                .iter()
                .map(|t| t.from.len().saturating_add(1))
                .sum(),
        )
}

fn find_lifecycle<'a>(
    object: &'a crate::EffectiveObjectType,
    prop: &norn_ir::PropertyId,
) -> Option<&'a Lifecycle> {
    object
        .lifecycles
        .iter()
        .map(|l| &l.lifecycle)
        .find(|l| l.property == *prop)
}

/// Check law preservation and the effective lifecycle of each installed object.
#[must_use]
pub fn check_upgrade(
    before: &[ArtifactEnvelope],
    after: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> Vec<Diagnostic> {
    let after_by_id: BTreeMap<_, _> = after.iter().map(|a| (&a.artifact_id, a)).collect();
    let mut out = Vec::new();
    for a in before.iter().filter(|a| a.kind() == ArtifactKind::Law) {
        let rep = after_by_id.get(&a.artifact_id).copied();
        if rep == Some(a) {
            continue;
        }
        let old = crate::core_preservation::decode_law(a);
        let new = rep
            .filter(|r| r.scope == a.scope)
            .and_then(crate::core_preservation::decode_law);
        let report = check_law_set_lock(old.as_slice(), new.as_slice());
        if old.is_none() || !report.is_admitted() {
            out.push(super::finding(
                "verification.upgrade.law_lock",
                DiagnosticSeverity::Error,
                &a.artifact_id,
                "/payload",
                format!(
                    "installed law cannot be preserved: {:?}",
                    report.blocking_law_ids
                ),
            ));
        }
    }
    let before_entities: Vec<_> = before
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Entity)
        .collect();
    if before_entities.len()
        == after
            .iter()
            .filter(|a| a.kind() == ArtifactKind::Entity)
            .count()
        && before_entities
            .iter()
            .all(|a| after_by_id.get(&a.artifact_id).copied() == Some(*a))
    {
        return out;
    }
    let before_by_id: BTreeMap<_, _> = before.iter().map(|a| (&a.artifact_id, a)).collect();
    let prior = EffectiveCatalog::from_artifacts_with_registry(before, registry);
    let next = EffectiveCatalog::from_artifacts_with_registry(after, registry);
    for (id, object) in &prior.by_artifact {
        let Ok(object) = object else { continue };
        let cand = next.object_type(id).and_then(Result::ok).filter(|o| {
            o.name == object.name
                && before_by_id
                    .get(id)
                    .zip(after_by_id.get(id))
                    .is_some_and(|(o, n)| o.scope == n.scope)
        });
        for machine in &object.lifecycles {
            let old = &machine.lifecycle;
            let new = cand.and_then(|o| find_lifecycle(o, &old.property));
            if new == Some(old) {
                continue;
            }
            let reason = match new {
                None => "the installed lifecycle was removed".into(),
                Some(n) if simulation_size(old).saturating_mul(simulation_size(n)) > 65_536 => {
                    "lifecycle simulation exceeds its state-pair budget".into()
                }
                Some(n) if !preserved_guards(old, n) => {
                    "installed event triggers or enabled transition guards cannot be preserved"
                        .into()
                }
                Some(n) => match check_lifecycle_upgrade(old, n, &BTreeSet::new()) {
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
