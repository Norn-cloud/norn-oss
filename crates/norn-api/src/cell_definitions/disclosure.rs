use norn_cell::{HostStore, engine::SqlEngine};
use norn_ir::ArtifactEnvelope;

use crate::refusal::Refusal;

pub(super) fn disclosure_catalog<E: SqlEngine>(
    store: &HostStore<E>,
    scope: &norn_ir::ScopeRef,
    tenant: &[ArtifactEnvelope],
    canonical_set: &str,
    same: &[String],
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
    if !changes_disclosure || !has_retained_disclosure(store)? {
        return Ok(None);
    }
    let artifacts = crate::kernel_set::retained_artifacts(canonical_set).map_err(Refusal::host)?;
    Ok(Some(
        norn_checker::entity_scopes::ScopedView::bound(
            scope,
            &artifacts,
            &[],
            &std::collections::BTreeSet::new(),
        )
        .into_catalog(),
    ))
}

fn has_retained_disclosure<E: SqlEngine>(store: &HostStore<E>) -> Result<bool, Refusal> {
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
