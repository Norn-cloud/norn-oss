//! The authoritative cell side of the background analytical mirror.

use norn_cell::analytics::TenantId;
use norn_cell::engine::SqlEngine;
use norn_cell::{CellError, HostStore};

use crate::host::DevHost;
use crate::refusal::Refusal;

use super::SYNC_BATCH;

/// Read the hosted cell's own generation and verified head for its background
/// mirror consumer.
pub fn mirror_head<E: SqlEngine>(
    host: &DevHost<E>,
) -> Result<(norn_cell::analytics::FrontierRequest, u64), Refusal> {
    let guard = host.cell()?;
    let store = guard.owner();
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
    let store = guard.owner();
    let tenant = TenantId::of_scope(&host.scope().key());
    let world = mirror_world_name(store)?;
    store
        .analytics_delta(&tenant, &world, after, SYNC_BATCH)
        .map(|batch| batch.request)
        .map_err(engine_failure)
}

fn mirror_world_name<E: SqlEngine>(store: &HostStore<E>) -> Result<String, Refusal> {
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

pub(super) fn refused_code(code: &str) -> CellError {
    for known in [
        norn_checker::metric::compute::UNSUPPORTED_ENGINE,
        "core.compute.bound_exceeded",
        "core.compute.stale_input",
    ] {
        if code == known {
            return CellError::ComputeRefused(known);
        }
    }
    CellError::Engine(format!("the analytics engine refused: {code}"))
}

fn catch_up_direct<E: SqlEngine>(
    store: &HostStore<E>,
    transport: &dyn super::Transport,
    tenant: &TenantId,
    (world, head): (&str, u64),
) -> Option<Result<(), CellError>> {
    let frontier_req = match store.analytics_frontier(tenant, world) {
        Ok(req) => req,
        Err(err) => return Some(Err(err)),
    };
    let mut reached = match transport.frontier_direct(&frontier_req)? {
        Ok(answer) => answer.frontier,
        Err(err) => return Some(Err(refused_code(&err.code))),
    };
    for _ in 0..super::MAX_STEPS {
        if reached >= head {
            return Some(Ok(()));
        }
        let batch = match store.analytics_delta(tenant, world, reached, SYNC_BATCH) {
            Ok(batch) => batch,
            Err(err) => return Some(Err(err)),
        };
        match transport.sync_direct(&batch.request)? {
            Ok(answer) => reached = answer.frontier,
            Err(err) if err.code == "analytics.frontier_moved" => {
                match transport.frontier_direct(&frontier_req)? {
                    Ok(answer) => reached = answer.frontier,
                    Err(err) => return Some(Err(refused_code(&err.code))),
                }
            }
            Err(err) => return Some(Err(refused_code(&err.code))),
        }
    }
    Some(Err(CellError::Engine(
        "the analytics exchange did not settle".to_owned(),
    )))
}

pub(super) fn try_direct<E: SqlEngine, R>(
    store: &HostStore<E>,
    transport: &dyn super::Transport,
    tenant: &TenantId,
    world: Option<(&str, u64)>,
    call: impl FnOnce() -> Option<norn_cell::analytics::EngineOutcome<R>>,
) -> Option<Result<R, CellError>> {
    if let Some(target) = world.filter(|_| transport.catches_up_inline()) {
        match catch_up_direct(store, transport, tenant, target)? {
            Ok(()) => {}
            Err(err) => return Some(Err(err)),
        }
    }
    Some(call()?.map_err(|err| refused_code(&err.code)))
}

pub(super) fn stale_or_engine(error: CellError, stale_as_moved: bool) -> Refusal {
    if stale_as_moved
        && matches!(error, CellError::ComputeRefused(code) if code == "core.compute.stale_input")
    {
        crate::object_routes::snapshot_moved()
    } else {
        engine_failure(error)
    }
}

pub(super) fn engine_page<E: SqlEngine>(
    store: &HostStore<E>,
    transport: &dyn super::Transport,
    request: &norn_cell::analytics::PageRequest,
    continued: bool,
) -> Result<norn_cell::analytics::PageResponse, Refusal> {
    if let Some(direct) = try_direct(
        store,
        transport,
        &request.tenant,
        super::mirror_world(&request.source),
        || transport.page_direct(request),
    ) {
        return direct.map_err(|error| stale_or_engine(error, continued));
    }
    let call = super::EngineCall::new("page", request).map_err(engine_failure)?;
    let answer = super::exchange(
        store,
        transport,
        &request.tenant,
        super::mirror_world(&request.source),
        &call,
    )
    .map_err(engine_failure)?;
    if answer.status != 200 {
        return Err(stale_or_engine(super::refused(&answer.body), continued));
    }
    super::decode(&answer.body).map_err(engine_failure)
}

pub(super) fn engine_profile<E: SqlEngine>(
    store: &HostStore<E>,
    transport: &dyn super::Transport,
    request: &norn_cell::analytics::ProfileRequest,
    resumed: Option<super::EngineAnswer>,
) -> Result<norn_cell::analytics::ProfileResponse, Refusal> {
    if resumed.is_none()
        && let Some(direct) = try_direct(
            store,
            transport,
            &request.tenant,
            super::mirror_world(&request.source),
            || transport.profile_direct(request),
        )
    {
        return direct.map_err(|err| stale_or_engine(err, true));
    }
    let call = super::EngineCall::new("profile", request).map_err(engine_failure)?;
    if matches!(&resumed, Some(a) if a.op == call.op && a.digest != call.digest) {
        return Err(crate::object_routes::snapshot_moved());
    }
    let world = super::mirror_world(&request.source);
    let answer = super::exchange_from(store, transport, &request.tenant, world, &call, resumed)
        .map_err(engine_failure)?;
    if answer.status != 200 {
        return Err(stale_or_engine(super::refused(&answer.body), true));
    }
    super::decode(&answer.body).map_err(engine_failure)
}
