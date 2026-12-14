use super::Route;
#[cfg(not(target_arch = "wasm32"))]
use super::{Request, Response};
#[cfg(not(target_arch = "wasm32"))]
use norn_api::host::DevHost;
#[cfg(not(target_arch = "wasm32"))]
use norn_cell::engine::SqlEngine;

pub(super) fn route_of(path: &str) -> Option<Route> {
    if path == norn_api::label_routes::LABELS_PATH {
        return Some(Route::Labels);
    }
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

/// The `ETag` of a `200` `GET /v1/labels` answer, and whether `if_none_match`
/// names it: the host then answers `304 Not Modified` with no body.
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub(crate) fn labels_validator(
    path: &str,
    if_none_match: Option<&str>,
    response: &Response,
) -> Option<(String, bool)> {
    if path != norn_api::label_routes::LABELS_PATH || response.status != 200 {
        return None;
    }
    let document = serde_json::from_str::<serde_json::Value>(&response.body).ok()?;
    let etag = document.get("etag")?.as_str()?.to_owned();
    let not_modified = norn_api::label_routes::etag_matches(if_none_match, &etag);
    Some((etag, not_modified))
}

/// Dispatch `GET /v1/views/{viewId}` and `GET /v1/labels?locale=<bcp47>`.
pub(super) fn read<E: norn_cell::engine::SqlEngine>(
    host: Option<&norn_api::host::DevHost<E>>,
    actor: Option<&str>,
    route: Option<Route>,
    request: &super::Request<'_>,
) -> Result<String, norn_api::refusal::Refusal> {
    if route == Some(Route::Labels) {
        return labels(host, actor, request);
    }
    view(host, actor, request)
}

/// `GET /v1/labels?locale=<bcp47>`: resolved layered label catalog with fail-closed
/// `Operation::ReadDefinitions` authorization and deterministic `ETag`.
fn labels<E: norn_cell::engine::SqlEngine>(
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
            "labels are read with GET",
        ));
    }
    let mut fields = super::parse(
        request.query,
        &["orgId", "environmentId", "locale", "version"],
    )?;
    let version = fields
        .remove("version")
        .map(|raw| {
            raw.parse::<u64>()
                .map_err(|_invalid| Refusal::invalid("version must be a non-negative integer"))
        })
        .transpose()?;
    let query = norn_api::label_routes::LabelsQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
        locale: fields.remove("locale").unwrap_or_default(),
        version,
    };
    let catalog = norn_api::label_routes::get_labels(super::cell(host)?, &query, actor)?;
    serde_json::to_string(&catalog).map_err(Refusal::host)
}

/// `GET /v1/views/{viewId}`: one `Norn.view` of the active definitions,
/// executed under the caller's read and reveal clearance, scoped by the
/// query string; the percent-decoded id must be UTF-8.
fn view<E: norn_cell::engine::SqlEngine>(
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
