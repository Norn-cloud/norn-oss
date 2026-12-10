use super::Route;
#[cfg(not(target_arch = "wasm32"))]
use super::{Request, Response};
#[cfg(not(target_arch = "wasm32"))]
use norn_api::host::DevHost;
#[cfg(not(target_arch = "wasm32"))]
use norn_cell::engine::SqlEngine;

pub(super) fn route_of(path: &str) -> Option<Route> {
    if let Some(view) = path.strip_prefix(norn_api::view_routes::VIEW_PREFIX) {
        return (!view.is_empty() && !view.contains('/')).then_some(Route::View);
    }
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

/// `GET /v1/views/{viewId}`: one `Norn.view` of the active definitions,
/// executed under the caller's read and reveal clearance, scoped by the
/// query string; the percent-decoded id must be UTF-8.
pub(super) fn view<E: norn_cell::engine::SqlEngine>(
    host: Option<&norn_api::host::DevHost<E>>,
    actor: Option<&str>,
    request: &super::Request<'_>,
) -> Result<String, norn_api::refusal::Refusal> {
    use norn_api::refusal::Refusal;
    if request.method != "GET" {
        return Err(Refusal::new(
            http::StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "a view is read with GET",
        ));
    }
    let raw = request
        .path
        .strip_prefix(norn_api::view_routes::VIEW_PREFIX)
        .unwrap_or_default();
    let view_id = percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .map_err(|_invalid| Refusal::invalid("the view path segment is not UTF-8"))?;
    let mut fields = super::parse(request.query, &["orgId", "environmentId", "limit"])?;
    let scope = norn_api::scope::ScopeQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
    };
    let rows = norn_api::view_routes::query_view(
        super::cell(host)?,
        (&scope, actor),
        &view_id,
        fields.get("limit").map(String::as_str),
        &crate::policy::CellObjectAccess,
    )?;
    serde_json::to_string(&rows).map_err(Refusal::host)
}
