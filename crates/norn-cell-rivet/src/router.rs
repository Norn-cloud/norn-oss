//! Thin Axum HTTP router forwarding requests to the scoped [`CellActor`](crate::actor::CellActor).

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::{IntoResponse as _, Response};
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use norn_api::scope::CellScope;
use rivetkit::client::{Client, GetOrCreateOptions};
use serde_json::json;

use crate::actor::{CELL_ACTOR, CELL_HEADER, cell_key};

const DEMO: (&str, &str) = ("org_demo", "dev");

/// Thin router forwarding requests to Rivet [`CellActor`](crate::actor::CellActor)s.
pub struct Router {
    client: Client,
    allowed_origins: Vec<String>,
}

impl std::fmt::Debug for Router {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Router").finish_non_exhaustive()
    }
}

impl Router {
    /// Construct a router backed by `client`.
    #[must_use]
    pub const fn new(client: Client, allowed_origins: Vec<String>) -> Self {
        Self {
            client,
            allowed_origins,
        }
    }

    /// Handle one incoming HTTP request.
    pub async fn serve(self: Arc<Self>, request: Request) -> Response {
        let cors = self.cors(request.headers());
        let mut response = self.dispatch(request).await;
        for (name, value) in cors {
            if let Ok(value) = HeaderValue::from_str(&value) {
                response.headers_mut().insert(name, value);
            }
        }
        response
    }

    fn cors(&self, headers: &HeaderMap) -> Vec<(&'static str, String)> {
        let origin = headers.get("origin").and_then(|value| value.to_str().ok());
        match origin {
            Some(origin) if self.allowed_origins.iter().any(|allowed| allowed == origin) => {
                vec![
                    ("access-control-allow-origin", origin.to_owned()),
                    (
                        "access-control-allow-headers",
                        "authorization, content-type, if-none-match".to_owned(),
                    ),
                    ("access-control-expose-headers", "etag".to_owned()),
                    (
                        "access-control-allow-methods",
                        "GET, POST, PUT, PATCH, DELETE".to_owned(),
                    ),
                    ("vary", "origin".to_owned()),
                ]
            }
            Some(_) | None => Vec::new(),
        }
    }

    async fn dispatch(&self, request: Request) -> Response {
        if request.method() == Method::OPTIONS {
            return StatusCode::NO_CONTENT.into_response();
        }
        let path = request.uri().path().to_owned();
        if norn_api::route_table::is_public_health(request.method().as_str(), &path) {
            return (StatusCode::OK, "ok").into_response();
        }
        let query = request.uri().query().unwrap_or_default().to_owned();
        let scope = resolve_scope(&query);
        let limit = norn_api::route_table::max_body_bytes(request.method().as_str(), &path);
        let (parts, body) = request.into_parts();
        let body = if matches!(parts.method, Method::POST | Method::PUT | Method::PATCH) {
            match axum::body::to_bytes(body, limit).await {
                Ok(bytes) => Some(bytes),
                Err(_too_large) => {
                    return json_refusal(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "request.too_large",
                        "the request body is too large",
                    );
                }
            }
        } else {
            None
        };
        let headers = forward_headers(&parts.headers, &scope);
        let forwarded = if query.is_empty() {
            path
        } else {
            format!("{path}?{query}")
        };
        let Ok(handle) = self.client.get_or_create(
            CELL_ACTOR,
            vec![cell_key(&scope)],
            GetOrCreateOptions::default(),
        ) else {
            return json_refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                "host.unavailable",
                "the cell is unavailable",
            );
        };
        let Ok(answered) = handle.fetch(&forwarded, parts.method, headers, body).await else {
            return json_refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                "host.unavailable",
                "the cell did not answer",
            );
        };
        let status = answered.status();
        let out = response_headers(answered.headers());
        let body = if status == StatusCode::NOT_MODIFIED {
            Body::empty()
        } else {
            let Ok(bytes) = answered.bytes().await else {
                return json_refusal(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "host.unavailable",
                    "the cell response body was interrupted",
                );
            };
            Body::from(bytes)
        };
        let mut response = Response::new(body);
        *response.status_mut() = status;
        *response.headers_mut() = out;
        response
    }
}

fn forward_headers(incoming: &HeaderMap, scope: &CellScope) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in incoming {
        if matches!(
            name.as_str(),
            "authorization"
                | "content-type"
                | "if-none-match"
                | "x-norn-dev-token"
                | "x-norn-actor"
                | "x-norn-roles"
                | "x-norn-represents-type"
                | "x-norn-represents-key"
        ) {
            headers.append(name.clone(), value.clone());
        }
    }
    if let Ok(value) =
        HeaderValue::from_str(&json!([scope.org_id, scope.environment_id]).to_string())
    {
        headers.insert(CELL_HEADER, value);
    }
    headers
}

fn response_headers(incoming: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in incoming {
        let text = name.as_str();
        if matches!(text, "content-type" | "cache-control" | "etag") || text.starts_with("x-norn-")
        {
            out.insert(name.clone(), value.clone());
        }
    }
    out
}

fn resolve_scope(query: &str) -> CellScope {
    let params = norn_api::runtime::parse_query(query);
    match (params.get("orgId"), params.get("environmentId")) {
        (Some(org), Some(env)) if scope_part(org, 128) && scope_part(env, 64) => CellScope {
            org_id: org.clone(),
            environment_id: env.clone(),
        },
        _ => CellScope {
            org_id: DEMO.0.to_owned(),
            environment_id: DEMO.1.to_owned(),
        },
    }
}

fn scope_part(part: &str, max_len: usize) -> bool {
    let bytes = part.as_bytes();
    (1..=max_len).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
}

fn json_refusal(status: StatusCode, code: &str, message: &str) -> Response {
    let body = json!({
        "format": "norn/refusal@2",
        "code": code,
        "message": message,
        "explanation": message,
        "retryable": status.is_server_error(),
    })
    .to_string();
    (status, [("content-type", "application/json")], body).into_response()
}

/// Build the Axum router serving `router`.
pub fn app(router: Arc<Router>) -> axum::Router {
    axum::Router::new()
        .fallback(axum::routing::any(
            |State(router): State<Arc<Router>>, req: Request| async move { router.serve(req).await },
        ))
        .with_state(router)
}
