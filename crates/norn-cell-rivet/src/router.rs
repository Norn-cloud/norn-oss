use std::fmt;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::response::{IntoResponse as _, Response};
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use norn_api::runtime::{percent_decode_path, percent_decode_query};
use norn_api::scope::CellScope;
use rivetkit::client::{Client, GetOrCreateOptions};
use serde_json::json;

use crate::actor::{CELL_ACTOR, CELL_HEADER, cell_key, live_updates};
use crate::agent_actor::AGENT_ACTOR;
use crate::analytics_actor::ANALYTICS_ACTOR;
use crate::git_actor::{GIT_REPO_ACTOR, git_repo_key};
use crate::live_route::{Asked, Opening, asked, relay};
use crate::search_actor::SEARCH_ACTOR;
use crate::services::{ActorKind, StorageServices};
use crate::thread::global_ingress_budget;

#[derive(Debug, Clone, PartialEq, Eq)]
#[doc = "`pub enum RouteTarget`"]
pub enum RouteTarget {
    #[doc = "`Cell(CellScope)`"]
    Cell(CellScope),
    #[doc = "`Analytics(CellScope)`"]
    Analytics(CellScope),
    #[doc = "`Search(CellScope)`"]
    Search(CellScope),
    #[doc = "`Agent(CellScope)`"]
    Agent(CellScope),
    #[doc = "`GitRepo`"]
    GitRepo {
        #[doc = "`scope: CellScope`"]
        scope: CellScope,
        #[doc = "`repo_id: String`"]
        repo_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[doc = "`pub struct RouteError`"]
pub struct RouteError {
    #[doc = "`pub code: &'static str`"]
    pub code: &'static str,
    #[doc = "`pub message: String`"]
    pub message: String,
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RouteError {}

#[doc = "`pub fn parse_route_target(path: &str, query: &str) -> Result<RouteTarget, RouteError>`\n\n# Errors\n\n`Result<RouteTarget, RouteError>`"]
pub fn parse_route_target(path: &str, query: &str) -> Result<RouteTarget, RouteError> {
    let kind = ActorKind::for_path(path);
    let target: fn(CellScope) -> RouteTarget = match kind {
        ActorKind::Cell => RouteTarget::Cell,
        ActorKind::Search => RouteTarget::Search,
        ActorKind::Analytics => RouteTarget::Analytics,
        ActorKind::Agent => RouteTarget::Agent,
        ActorKind::Git => return parse_git_route_target(path),
    };
    let scope = resolve_scope(query).map_err(|message| RouteError {
        code: "request.invalid",
        message: message.to_owned(),
    })?;
    if kind != ActorKind::Cell {
        validate_route_path(path)?;
        if !safe_route_segment(&scope.org_id, 128) || !safe_route_segment(&scope.environment_id, 64)
        {
            return Err(RouteError {
                code: "route.invalid_scope",
                message: "invalid storage scope".to_owned(),
            });
        }
    }
    Ok(target(scope))
}

#[doc = "`pub struct Router`"]
pub struct Router {
    client: Client,
    readiness: Option<(watch::Receiver<Option<Instant>>, CancellationToken)>,
    tenant_environments: Option<Vec<String>>,
    allowed_origins: Vec<String>,
    services: StorageServices,
}

impl fmt::Debug for Router {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Router").finish_non_exhaustive()
    }
}

impl Router {
    #[must_use]
    #[doc = "`pub fn new(client: Client, allowed_origins: Vec<String>) -> Self`"]
    pub fn new(client: Client, allowed_origins: Vec<String>) -> Self {
        Self::new_with_storage(client, allowed_origins, StorageServices::default())
    }

    #[must_use]
    #[doc = "`pub const fn new_with_storage(client: Client, allowed_origins: Vec<String>, services: StorageServices) -> Self`"]
    pub const fn new_with_storage(
        client: Client,
        allowed_origins: Vec<String>,
        services: StorageServices,
    ) -> Self {
        Self {
            client,
            tenant_environments: None,
            readiness: None,
            allowed_origins,
            services,
        }
    }

    #[must_use]
    #[doc = "`pub fn with_readiness(mut self, probe: watch::Receiver<Option<Instant>>, shutdown: CancellationToken) -> Self`"]
    pub fn with_readiness(
        mut self,
        probe: watch::Receiver<Option<Instant>>,
        shutdown: CancellationToken,
    ) -> Self {
        self.readiness = Some((probe, shutdown));
        self
    }

    fn ready(&self) -> bool {
        self.readiness.as_ref().is_some_and(|(probe, shutdown)| {
            !shutdown.is_cancelled()
                && probe.has_changed().is_ok()
                && probe.borrow().is_some_and(|until| until > Instant::now())
        })
    }

    #[doc = "`pub fn with_tenant_environments(mut self, names: &str) -> Result<Self, &'static str>`\n\n# Errors\n\n`Result<Self, &'static str>`"]
    pub fn with_tenant_environments(mut self, names: &str) -> Result<Self, &'static str> {
        let mut allowed = Vec::new();
        for name in names.split(',').map(str::trim) {
            if !scope_part(name, 64) {
                return Err("NORN_TENANT_ENVIRONMENTS requires comma-separated environment IDs");
            }
            allowed.push(name.to_owned());
        }
        self.tenant_environments = Some(allowed);
        Ok(self)
    }

    #[doc = "`pub async fn serve(self: Arc<Self>, request: Request) -> Response`"]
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
                        "authorization, content-type, if-match, if-none-match".to_owned(),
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

    fn answered_here(&self, method: &Method, path: &str, query: &str) -> Option<Response> {
        let refused = |status, code, message| Some(json_refusal(status, code, message));
        let unavailable = || {
            refused(
                StatusCode::NOT_FOUND,
                "route.not_found",
                "the requested route is unavailable",
            )
        };
        if !arrives_unchanged(path) {
            return refused(
                StatusCode::BAD_REQUEST,
                "route.invalid_path",
                "the path is not in its plain form",
            );
        }
        if uses_reserved_name(query) {
            return refused(
                StatusCode::BAD_REQUEST,
                "request.invalid",
                "query names that start with `rvt-` are reserved",
            );
        }
        if !self.services.enabled(ActorKind::for_path(path)) {
            return unavailable();
        }
        if method == Method::OPTIONS {
            return Some(StatusCode::NO_CONTENT.into_response());
        }
        if norn_api::route_table::is_public_health(method.as_str(), path) {
            let answer = if path == "/readyz" && !self.ready() {
                (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
            } else {
                (StatusCode::OK, "ok")
            };
            return Some(answer.into_response());
        }
        if path == crate::access::ADMISSION {
            return unavailable();
        }
        None
    }

    async fn dispatch(&self, request: Request) -> Response {
        let path = request.uri().path().to_owned();
        let query = request.uri().query().unwrap_or_default().to_owned();
        if let Some(answer) = self.answered_here(request.method(), &path, &query) {
            return answer;
        }
        let target = match parse_route_target(&path, &query) {
            Ok(target) => target,
            Err(err) => return json_refusal(StatusCode::BAD_REQUEST, err.code, &err.message),
        };
        let (actor_name, actor_key, scope, limit) =
            resolve_actor_dispatch(&target, request.method().as_str(), &path);
        if self
            .tenant_environments
            .as_ref()
            .is_some_and(|allowed| !allowed.contains(&scope.environment_id))
        {
            return json_refusal(StatusCode::FORBIDDEN, "scope.denied", "access denied");
        }
        if actor_name != CELL_ACTOR
            && crate::access::authorize(&target, request.method(), request.uri(), request.headers())
                .await
                .is_none()
        {
            return json_refusal(StatusCode::FORBIDDEN, "authz.denied", "access denied");
        }
        if let Err(err) = norn_api::http_server::validate_reveal_headers(
            request.method().as_str(),
            &path,
            request.headers(),
        ) {
            return json_refusal(StatusCode::BAD_REQUEST, &err.code, &err.message);
        }
        if live_updates() {
            match asked(request.method(), &path, request.headers()) {
                Asked::Answer => {}
                Asked::Unsupported => {
                    return json_refusal(
                        StatusCode::BAD_REQUEST,
                        "live.unsupported_protocol",
                        "open the WebSocket with the norn.live.v2 protocol",
                    );
                }
                Asked::Live(opening) => {
                    let actor = (actor_name, actor_key);
                    return self.open_live(request, opening, actor, &scope).await;
                }
            }
        }
        let (parts, body) = request.into_parts();
        let has_body = matches!(parts.method, Method::POST | Method::PUT | Method::PATCH);
        let reserve_bytes = ingress_reservation(has_body, &parts.headers, limit);
        let Some(_ingress_permit) = global_ingress_budget().try_acquire(reserve_bytes) else {
            return json_refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                "host.overloaded",
                "runner ingress byte budget saturated",
            );
        };
        let body = if has_body {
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
        let forwarded = with_query(path, &query);
        self.forward(
            (actor_name, actor_key),
            &forwarded,
            parts.method,
            headers,
            body,
        )
        .await
    }

    async fn forward(
        &self,
        (name, key): (&str, String),
        path: &str,
        method: Method,
        headers: HeaderMap,
        body: Option<Bytes>,
    ) -> Response {
        let options = GetOrCreateOptions::default();
        let Ok(handle) = self.client.get_or_create(name, vec![key], options) else {
            return actor_unavailable("the actor is unavailable");
        };
        let Ok(answered) = handle.fetch(path, method, headers, body).await else {
            return actor_unavailable("the actor did not answer");
        };
        let status = answered.status();
        let out = response_headers(answered.headers());
        let body = if status == StatusCode::NOT_MODIFIED {
            Body::empty()
        } else {
            let Ok(bytes) = answered.bytes().await else {
                return actor_unavailable("the actor response body was interrupted");
            };
            Body::from(bytes)
        };
        let mut response = Response::new(body);
        *response.status_mut() = status;
        *response.headers_mut() = out;
        response
    }

    async fn open_live(
        &self,
        request: Request,
        opening: Opening,
        (name, key): (&str, String),
        scope: &CellScope,
    ) -> Response {
        let path = request.uri().path().to_owned();
        let headers = forward_headers(request.headers(), scope);
        let options = GetOrCreateOptions::default();
        let Ok(handle) = self.client.get_or_create(name, vec![key], options) else {
            return actor_unavailable("the actor is unavailable");
        };
        let cell = async { handle.web_socket(&path, None).await.ok() };
        Box::pin(relay(request, opening, cell, &headers, scope))
            .await
            .unwrap_or_else(|| actor_unavailable("the actor did not answer"))
    }
}

fn with_query(path: String, query: &str) -> String {
    if query.is_empty() {
        path
    } else {
        format!("{path}?{query}")
    }
}

fn ingress_reservation(has_body: bool, headers: &HeaderMap, limit: usize) -> usize {
    if !has_body {
        return 1;
    }
    headers
        .get(http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<usize>().ok())
        .map_or(limit, |declared| declared.min(limit).max(1))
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
        RouteTarget::Agent(scope) => (AGENT_ACTOR, cell_key(scope), scope.clone(), limit),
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
    if !safe_route_segment(repo, 128) {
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

fn arrives_unchanged(path: &str) -> bool {
    let Ok(plain) = percent_decode_path(path) else {
        return false;
    };
    let steps_aside = |path: &str| {
        path.split('/').any(|segment| {
            matches!(
                segment.to_ascii_lowercase().replace("%2e", ".").as_str(),
                "." | ".."
            )
        })
    };
    !path.starts_with("//")
        && !plain.starts_with("//")
        && !path.contains('\\')
        && !steps_aside(path)
        && !steps_aside(&plain)
        && (plain == path
            || (![crate::access::ADMISSION, crate::access::PROJECTIONS].contains(&plain.as_str())
                && ActorKind::for_path(&plain) == ActorKind::for_path(path)))
}

fn uses_reserved_name(query: &str) -> bool {
    query.split('&').any(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        percent_decode_query(name)
            .map_or(true, |plain| plain.to_ascii_lowercase().starts_with("rvt-"))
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

pub(crate) fn cell_name(scope: &CellScope) -> String {
    json!([scope.org_id, scope.environment_id]).to_string()
}

fn forward_headers(incoming: &HeaderMap, scope: &CellScope) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in incoming {
        let text = name.as_str();
        if matches!(
            text,
            "authorization"
                | "content-encoding"
                | "content-type"
                | "if-match"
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
    if let Ok(value) = HeaderValue::from_str(&cell_name(scope)) {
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

fn resolve_scope(query: &str) -> Result<CellScope, &'static str> {
    let mut org: Option<String> = None;
    let mut env: Option<String> = None;
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let key = norn_api::runtime::percent_decode_query(k)
            .map_err(|_err| "malformed query parameter")?;
        if key == "orgId" {
            let val = norn_api::runtime::percent_decode_query(v)
                .map_err(|_err| "malformed orgId query parameter")?;
            if org.replace(val).is_some() {
                return Err("duplicate orgId query parameter");
            }
        } else if key == "environmentId" {
            let val = norn_api::runtime::percent_decode_query(v)
                .map_err(|_err| "malformed environmentId query parameter")?;
            if env.replace(val).is_some() {
                return Err("duplicate environmentId query parameter");
            }
        }
    }
    match (org, env) {
        (Some(org_id), Some(environment_id))
            if scope_part(&org_id, 128) && scope_part(&environment_id, 64) =>
        {
            Ok(CellScope {
                org_id,
                environment_id,
            })
        }
        _ => Err("explicit, valid orgId and environmentId query parameters are required"),
    }
}

fn safe_route_segment(part: &str, max_len: usize) -> bool {
    !part.contains("..")
        && scope_part(part, max_len)
        && crate::blob_store::validate_safe_segment("scope", part).is_ok()
}

pub(crate) fn scope_part(part: &str, max_len: usize) -> bool {
    let bytes = part.as_bytes();
    (1..=max_len).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
}

fn actor_unavailable(message: &str) -> Response {
    json_refusal(StatusCode::SERVICE_UNAVAILABLE, "host.unavailable", message)
}

fn json_refusal(status: StatusCode, code: &str, message: &str) -> Response {
    let body = crate::blob_store::refusal_body(status, code, message);
    (status, [("content-type", "application/json")], body).into_response()
}

#[doc = "`pub fn app(router: Arc<Router>) -> axum::Router`"]
pub fn app(router: Arc<Router>) -> axum::Router {
    axum::Router::new()
        .fallback(axum::routing::any(
            |State(router): State<Arc<Router>>, req: Request| async move { router.serve(req).await },
        ))
        .with_state(router)
}
