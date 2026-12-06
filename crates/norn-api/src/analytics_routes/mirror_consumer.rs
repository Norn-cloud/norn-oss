//! The authoritative cell side of the background analytical mirror.

use norn_cell::analytics::TenantId;
use norn_cell::engine::SqlEngine;
use norn_cell::{CellError, CellStore};

use crate::host::DevHost;
use crate::refusal::Refusal;

use super::SYNC_BATCH;

/// Read the hosted cell's own generation and verified head for its background
/// mirror consumer.
pub fn mirror_head<E: SqlEngine>(
    host: &DevHost<E>,
) -> Result<(norn_cell::analytics::FrontierRequest, u64), Refusal> {
    let guard = host.cell()?;
    let store = guard.store();
    let tenant = TenantId::of_scope(&host.scope().key());
    let world = mirror_world_name(store)?;
    let frontier = store
        .analytics_frontier(&tenant, &world)
        .map_err(engine_failure)?;
    let head = store.verified_head().map_err(engine_failure)?.commits;
    Ok((frontier, head))
}

/// Read one whole-commit batch for the hosted cell's background mirror.
pub fn mirror_batch<E: SqlEngine>(
    host: &DevHost<E>,
    after: u64,
) -> Result<norn_cell::analytics::SyncRequest, Refusal> {
    let guard = host.cell()?;
    let store = guard.store();
    let tenant = TenantId::of_scope(&host.scope().key());
    let world = mirror_world_name(store)?;
    store
        .analytics_delta(&tenant, &world, after, SYNC_BATCH)
        .map(|batch| batch.request)
        .map_err(engine_failure)
}

fn mirror_world_name<E: SqlEngine>(store: &CellStore<E>) -> Result<String, Refusal> {
    match store.world() {
        norn_kernel::World::Main => Ok(norn_cell::MAIN_WORLD.to_owned()),
        norn_kernel::World::Fork { id } => Ok(id.0),
        norn_kernel::World::Historical { .. } => {
            Err(Refusal::host("the mirror needs a live world"))
        }
    }
}

pub(super) fn engine_failure(error: CellError) -> Refusal {
    if matches!(&error, CellError::Engine(detail) if detail == "the analytics engine refused: analytics.frontier_behind")
    {
        let mut refusal = Refusal::new(
            http::StatusCode::SERVICE_UNAVAILABLE,
            "analytics.frontier_behind",
            "the analytics mirror is catching up",
            "retry this read when the mirror reaches the verified cell snapshot",
        )
        .with_category(crate::refusal::RefusalCategory::Precondition);
        refusal.retryable = true;
        return refusal;
    }
    if matches!(error, CellError::ComputeRefused(_)) {
        Refusal::from_compute(error)
    } else {
        Refusal::host(error)
    }
}
