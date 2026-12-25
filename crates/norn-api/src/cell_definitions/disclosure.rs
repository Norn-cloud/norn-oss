use norn_cell::{HostStore, engine::SqlEngine};

use crate::kernel_set::Accepted;
use crate::refusal::Refusal;

pub(super) fn disclosure_catalog<E: SqlEngine>(
    store: &HostStore<E>,
    scope: &norn_ir::ScopeRef,
    accepted: &Accepted<'_>,
    same: &[String],
) -> Result<Option<norn_checker::EffectiveCatalog>, Refusal> {
    let changes_disclosure = accepted.added().iter().any(|artifact| {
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
    let after = accepted.after().map_err(Refusal::host)?;
    Ok(Some(
        norn_checker::entity_scopes::ScopedView::bound(
            scope,
            after,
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
