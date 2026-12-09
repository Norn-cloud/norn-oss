use super::Route;
#[cfg(not(target_arch = "wasm32"))]
use super::{Request, Response};
#[cfg(not(target_arch = "wasm32"))]
use norn_api::host::DevHost;
#[cfg(not(target_arch = "wasm32"))]
use norn_cell::engine::SqlEngine;

pub(super) fn route_of(path: &str) -> Option<Route> {
    let rest = path.strip_prefix("/v2/actions/")?;
    match rest.split_once('/') {
        None if !rest.is_empty() => Some(Route::V2Commit),
        Some((id, "capability")) if !id.is_empty() => Some(Route::V2Capability),
        Some((id, "preflight")) if !id.is_empty() => Some(Route::V2Preflight),
        Some((id, "definitions")) if !id.is_empty() => Some(Route::V2Definitions),
        Some((id, "snapshot")) if !id.is_empty() => Some(Route::V2Snapshot),
        None | Some(_) => None,
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn serve<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    request: &Request<'_>,
) -> Option<Response> {
    let (method, path, body) = (request.method, request.path, request.body);
    let now_ms = request.now.saturating_mul(1000);
    let access = &crate::policy::CellObjectAccess;
    let (status, body) =
        norn_api::actions::v2::serve(host, actor, access, (method, path, body), now_ms)?;
    Some(Response {
        status: status.as_u16(),
        body: body.to_string(),
    })
}
