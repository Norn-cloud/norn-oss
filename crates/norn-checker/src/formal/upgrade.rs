//! Compare two admitted snapshots before an install changes the active definitions.

use norn_ir::{ArtifactEnvelope, ArtifactKind, PropertyTypeName};
use std::collections::{BTreeMap, BTreeSet};

use super::{UpgradeVerdict, check_law_set_lock, check_lifecycle_upgrade};
use crate::{Diagnostic, DiagnosticSeverity, EffectiveCatalog};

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
    let prior = EffectiveCatalog::from_artifacts_with_registry(before, registry);
    let next = EffectiveCatalog::from_artifacts_with_registry(after, registry);
    for (id, object) in &prior.by_artifact {
        let Ok(object) = object else { continue };
        let candidate = next
            .object_type(id)
            .and_then(Result::ok)
            .filter(|o| o.name == object.name);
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
