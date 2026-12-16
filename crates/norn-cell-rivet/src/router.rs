//! Thin `Axum` `HTTP` router forwarding requests to scoped `RivetKit` actors:
//! [`CellActor`](crate::actor::CellActor), [`AnalyticsActor`](crate::analytics_actor::AnalyticsActor),
//! [`SearchActor`](crate::search_actor::SearchActor), and [`GitRepoActor`](crate::git_actor::GitRepoActor).

use std::fmt;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::{IntoResponse as _, Response};
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use norn_api::scope::CellScope;
use rivetkit::client::{Client, GetOrCreateOptions};
use serde_json::json;

use crate::actor::{CELL_ACTOR, CELL_HEADER, cell_key};
use crate::analytics_actor::ANALYTICS_ACTOR;
use crate::git_actor::{GIT_REPO_ACTOR, git_repo_key};
use crate::search_actor::SEARCH_ACTOR;

const DEMO: (&str, &str) = ("org_demo", "dev");

/// Target `RivetKit` actor resolved from an incoming `HTTP` path and query string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteTarget {
    /// Ring-0 transactional tenant [`CellActor`](crate::actor::CellActor).
    Cell(CellScope),
    /// Disaggregated tenant [`AnalyticsActor`](crate::analytics_actor::AnalyticsActor).
    Analytics(CellScope),
    /// Disaggregated tenant [`SearchActor`](crate::search_actor::SearchActor).
    Search(CellScope),
    /// Disaggregated per-repository [`GitRepoActor`](crate::git_actor::GitRepoActor).
    GitRepo {
        /// Owning tenant organization and environment scope.
        scope: CellScope,
        /// Validated repository identifier.
        repo_id: String,
    },
}

/// Validation failure returned by [`parse_route_target`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteError {
    /// Structured refusal code.
    pub code: &'static str,
    /// Human-readable validation explanation.
    pub message: String,
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RouteError {}

/// Parse and strictly validate the target specialized actor for `path` and `query`.
///
/// Rejects path traversal (`..`, `.`, empty segments, backslashes, or percent-encoded
/// traversal sequences) and invalid tenant/repository segments with [`RouteError`].
///
/// # Errors
/// Returns [`RouteError`] when a disaggregated route carries invalid scope or path segments.
pub fn parse_route_target(path: &str, query: &str) -> Result<RouteTarget, RouteError> {
    let mut segments = path.split('/').skip(1);
    let first = segments.next();
    let second = segments.next();
    if first == Some("git") {
        return parse_git_route_target(path);
    }
    if first == Some("v2") && second == Some("search") {
        validate_route_path(path)?;
        let scope = resolve_checked_scope(query)?;
        return Ok(RouteTarget::Search(scope));
    }
    if first == Some("v2") && second == Some("analytics") {
        validate_route_path(path)?;
        let scope = resolve_checked_scope(query)?;
        return Ok(RouteTarget::Analytics(scope));
    }
    Ok(RouteTarget::Cell(resolve_scope(query)))
}

/// Thin router forwarding requests to scoped `RivetKit` actors.
pub struct Router {
    client: Client,
    allowed_origins: Vec<String>,
}

impl fmt::Debug for Router {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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

    /// Handle one incoming `HTTP` request.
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
        let target = match parse_route_target(&path, &query) {
            Ok(target) => target,
            Err(err) => return json_refusal(StatusCode::BAD_REQUEST, err.code, &err.message),
        };
        let (actor_name, actor_key, scope, limit) =
            resolve_actor_dispatch(&target, request.method().as_str(), &path);
        if !has_cell_dispatch(actor_name) {
            return json_refusal(
                StatusCode::FORBIDDEN,
                "authz.denied",
                "cell policy authorization is unavailable for this actor",
            );
        }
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
        let Ok(handle) =
            self.client
                .get_or_create(actor_name, vec![actor_key], GetOrCreateOptions::default())
        else {
            return json_refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                "host.unavailable",
                "the actor is unavailable",
            );
        };
        let Ok(answered) = handle.fetch(&forwarded, parts.method, headers, body).await else {
            return json_refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                "host.unavailable",
                "the actor did not answer",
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
                    "the actor response body was interrupted",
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

// Only CellActor currently resolves a principal and dispatches through CellRuntime.
pub(crate) fn has_cell_dispatch(actor_name: &str) -> bool {
    actor_name == CELL_ACTOR
}

fn resolve_actor_dispatch(
    target: &RouteTarget,
    method: &str,
    path: &str,
) -> (&'static str, String, CellScope, usize) {
    let limit = norn_api::route_table::max_body_bytes(method, path);
    match target {
        RouteTarget::Cell(scope) => (CELL_ACTOR, cell_key(scope), scope.clone(), limit),
        RouteTarget::Analytics(scope) => (ANALYTICS_ACTOR, cell_key(scope), scope.clone(), limit),
        RouteTarget::Search(scope) => (SEARCH_ACTOR, cell_key(scope), scope.clone(), limit),
        RouteTarget::GitRepo { scope, repo_id } => (
            GIT_REPO_ACTOR,
            git_repo_key(scope, repo_id),
            scope.clone(),
            limit,
        ),
    }
}

fn parse_git_route_target(path: &str) -> Result<RouteTarget, RouteError> {
    validate_route_path(path)?;
    let Some(tail) = path.strip_prefix("/git/") else {
        return Err(RouteError {
            code: "route.invalid_git_path",
            message: "git routes must use /git/{org}/{env}/{repo}/...".to_owned(),
        });
    };
    let mut segments = tail.split('/');
    let (Some(org), Some(env), Some(repo)) = (segments.next(), segments.next(), segments.next())
    else {
        return Err(RouteError {
            code: "route.invalid_git_path",
            message: "git routes require /{org}/{env}/{repo} path segments".to_owned(),
        });
    };
    if !safe_route_segment(org, 128) {
        return Err(RouteError {
            code: "route.invalid_scope",
            message: format!("invalid git org segment `{org}`"),
        });
    }
    if !safe_route_segment(env, 64) {
        return Err(RouteError {
            code: "route.invalid_scope",
            message: format!("invalid git environment segment `{env}`"),
        });
    }
    if !safe_route_segment(repo, 128) || repo == "manifest.json" {
        return Err(RouteError {
            code: "route.invalid_repo",
            message: format!("invalid git repo segment `{repo}`"),
        });
    }
    for extra in segments {
        if extra.is_empty() || extra == "." || extra == ".." {
            return Err(RouteError {
                code: "route.invalid_path",
                message: format!("disallowed path segment in `{path}`"),
            });
        }
    }
    Ok(RouteTarget::GitRepo {
        scope: CellScope {
            org_id: org.to_owned(),
            environment_id: env.to_owned(),
        },
        repo_id: repo.to_owned(),
    })
}

fn validate_route_path(path: &str) -> Result<(), RouteError> {
    let lower = path.to_ascii_lowercase();
    if path.contains('\\')
        || path.bytes().any(|b| !b.is_ascii() || b.is_ascii_control())
        || lower.contains("%2e")
        || lower.contains("%2f")
        || lower.contains("%5c")
    {
        return Err(RouteError {
            code: "route.invalid_path",
            message: format!("path `{path}` contains disallowed or traversal characters"),
        });
    }
    let trimmed = path.strip_prefix('/').unwrap_or(path);
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(RouteError {
                code: "route.invalid_path",
                message: format!("path `{path}` contains empty or traversal segment"),
            });
        }
    }
    Ok(())
}

fn forward_headers(incoming: &HeaderMap, scope: &CellScope) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in incoming {
        let text = name.as_str();
        if matches!(
            text,
            "authorization"
                | "content-type"
                | "if-none-match"
                | "x-norn-dev-token"
                | "x-norn-actor"
                | "x-norn-roles"
                | "x-norn-represents-type"
                | "x-norn-represents-key"
        ) || (text.starts_with("x-norn-") && text != CELL_HEADER)
        {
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

fn resolve_checked_scope(query: &str) -> Result<CellScope, RouteError> {
    let params = norn_api::runtime::parse_query(query);
    match (params.get("orgId"), params.get("environmentId")) {
        (Some(org), Some(env)) => {
            if !safe_route_segment(org, 128) || !safe_route_segment(env, 64) {
                return Err(RouteError {
                    code: "route.invalid_scope",
                    message: "invalid orgId or environmentId query parameter".to_owned(),
                });
            }
            Ok(CellScope {
                org_id: org.clone(),
                environment_id: env.clone(),
            })
        }
        (Some(_), None) | (None, Some(_)) => Err(RouteError {
            code: "route.invalid_scope",
            message: "both orgId and environmentId must be provided together".to_owned(),
        }),
        (None, None) => Ok(CellScope {
            org_id: DEMO.0.to_owned(),
            environment_id: DEMO.1.to_owned(),
        }),
    }
}

fn safe_route_segment(part: &str, max_len: usize) -> bool {
    !part.contains("..") && scope_part(part, max_len)
}

pub(crate) fn scope_part(part: &str, max_len: usize) -> bool {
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

/// Build the `Axum` router serving `router`.
pub fn app(router: Arc<Router>) -> axum::Router {
    axum::Router::new()
        .fallback(axum::routing::any(
            |State(router): State<Arc<Router>>, req: Request| async move { router.serve(req).await },
        ))
        .with_state(router)
}
