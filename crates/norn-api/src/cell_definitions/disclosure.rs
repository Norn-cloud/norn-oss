//! Retained question and dashboard disclosure checks for definitions changes.

use norn_cell::{HostStore, engine::SqlEngine};
use norn_ir::ArtifactEnvelope;

use crate::refusal::Refusal;

pub(super) fn disclosure_catalog<E: SqlEngine>(
    store: &HostStore<E>,
    scope: &norn_ir::ScopeRef,
    tenant: &[ArtifactEnvelope],
    after_artifacts: &[ArtifactEnvelope],
    same: &[String],
    metrics: &[norn_ir::MetricDefinition],
) -> Result<Option<norn_checker::EffectiveCatalog>, Refusal> {
    let changes_disclosure = tenant.iter().any(|artifact| {
        matches!(
            artifact.kind(),
            norn_ir::ArtifactKind::Entity
                | norn_ir::ArtifactKind::Derived
                | norn_ir::ArtifactKind::Mapping
                | norn_ir::ArtifactKind::SourceSchema
        ) && !same.contains(&artifact.artifact_id)
    });
    Ok(
        (changes_disclosure && has_retained_disclosure(store, metrics)?).then(|| {
            norn_checker::entity_scopes::ScopedView::bound(
                scope,
                after_artifacts,
                &[],
                &std::collections::BTreeSet::new(),
            )
            .into_catalog()
        }),
    )
}

fn has_retained_disclosure<E: SqlEngine>(
    store: &HostStore<E>,
    metrics: &[norn_ir::MetricDefinition],
) -> Result<bool, Refusal> {
    if !metrics.is_empty() {
        return Ok(true);
    }
    let reader = store.read();
    for kind in ["question", "dashboard"] {
        if !reader
            .retained_definitions(kind, false, None, 1)
            .map_err(Refusal::host)?
            .is_empty()
        {
            return Ok(true);
        }
    }
    Ok(false)
}
