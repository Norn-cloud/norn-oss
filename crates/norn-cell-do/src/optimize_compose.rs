//! Hosted HTTP dispatch for `POST /v1/optimize` and `POST /v1/questions:compose`.

use http::StatusCode;
use norn_api::authz::read_denied;
use norn_api::compose_routes::{ComposeHttpRequest, authorize_compose, compose_questions};
use norn_api::host::DevHost;
use norn_api::optimize_routes::{OptimizeRequest, authorize_optimize, run_optimization};
use norn_api::refusal::{Refusal, RefusalCategory};
use norn_api::route_table;
use norn_api::scope::ScopeQuery;
use norn_cell::engine::SqlEngine;

use crate::server::{Route, parse};

/// Dispatch `POST /v1/optimize` or `POST /v1/questions:compose` under the
/// cell's scope and read-authorization gate before parsing the request body.
pub(crate) fn dispatch<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    actor: Option<&str>,
    route: Route,
    method: &str,
    query: &str,
    body: &str,
) -> Result<String, Refusal> {
    if method != "POST" {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "this route accepts POST",
        ));
    }
    let mut fields = parse(query, &["orgId", "environmentId"])?;
    let scope = ScopeQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
    };
    let host = host.ok_or_else(read_denied)?;
    let (route_method, route_path) = route.signature();
    let max_bytes = route_table::max_body_bytes(route_method, route_path);
    if route == Route::Optimize {
        drop(authorize_optimize(host, &scope, actor)?);
        check_body_size(body, max_bytes)?;
        let request: OptimizeRequest = serde_json::from_str(body).map_err(|err| {
            Refusal::invalid(format!("the body is not a valid optimize request: {err}"))
        })?;
        run_optimization(host, &scope, actor, &request)?.to_canonical_json()
    } else if route == Route::QuestionsCompose {
        drop(authorize_compose(host, &scope, actor)?);
        check_body_size(body, max_bytes)?;
        let request: ComposeHttpRequest = serde_json::from_str(body).map_err(|err| {
            Refusal::invalid(format!("the body is not a valid compose request: {err}"))
        })?;
        let receipt = compose_questions(host, &scope, actor, &request)?;
        let bytes = norn_ir::canonical::canonical_json_of(&receipt).map_err(Refusal::host)?;
        String::from_utf8(bytes).map_err(Refusal::host)
    } else {
        Err(Refusal::new(
            StatusCode::NOT_FOUND,
            "route.not_found",
            "no such route",
            "unexpected route dispatched to optimize_compose",
        ))
    }
}

fn check_body_size(body: &str, max_bytes: usize) -> Result<(), Refusal> {
    if body.len() > max_bytes {
        return Err(Refusal::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request.body_too_large",
            "the request body exceeds the host size limit",
            format!("request body must be at most {max_bytes} bytes"),
        )
        .with_category(RefusalCategory::Limit));
    }
    Ok(())
}
