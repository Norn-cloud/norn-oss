//! The public router: the native port of `apps/norn-cell-do/worker.mjs`'s
//! default export. It picks the actor: each well-formed scope in a
//! declared environment has its own cell actor, named by its key; anything
//! else reaches the demo cell, whose scope admission answers the same opaque
//! denial as any other failed read. Before a body is read, an actor is looked
//! up or created, or a socket is upgraded, the [`Gate`] verifies the caller's
//! host token for that scope; a request without one is refused here and
//! never reaches the engine. Nothing here inspects data or grants access:
//! the cell verifies the token again and authorizes the request. Requests
//! reach the actor through the engine's gateway, so any runner process can
//! route to a cell another runner hosts.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::ws::{Message, WebSocket as ClientSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts as _, Request, State};
use axum::response::{IntoResponse as _, Response};
use futures::{SinkExt as _, StreamExt as _};
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use rivetkit::client::{Client, GetOrCreateOptions};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message as UpstreamMessage;

use crate::actor::{CELL_ACTOR, CELL_HEADER, cell_key, now_ms};
use crate::config::{HostConfig, HostProfile};
use crate::gate::{Admission, Gate};
use crate::session::SESSION_ACTOR;
use crate::session::capability::SessionSigner;
use crate::session::frame::{
    MAX_SESSION_FRAME_BYTES, SESSION_HELLO, SESSION_PROTOCOL, SessionAddress, SessionKind,
};
use norn_api::scope::CellScope;

/// The demo cell: where a request naming no well-formed scope lands.
const DEMO: (&str, &str) = ("org_demo", "dev");
/// The runner's liveness answer for the edge's health check.
pub const HEALTH_PATH: &str = "/healthz";
/// The parameter a conformance request names its own cell object with.
const OBJECT_PARAM: &str = "conformanceObject";
/// Edge bound on client WebSocket frames (above `norn_api::live::MAX_MESSAGE` so
/// moderately oversize frames still receive the cell's protocol close 1009, while
/// multi-megabyte frames are rejected before buffering at the router).
const MAX_CLIENT_WS_FRAME: usize = 64 * 1024;

fn scope_part(part: &str, max_len: usize) -> bool {
    let bytes = part.as_bytes();
    (1..=max_len).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
}

/// Whether `part` can name an organization.
fn org_part(part: &str) -> bool {
    scope_part(part, 128)
}

/// Whether `part` can name an environment.
#[must_use]
pub fn environment_part(part: &str) -> bool {
    scope_part(part, 64)
}

fn is_demo(org: &str, env: &str) -> bool {
    org == DEMO.0 && (env == "dev" || env == "analytics")
}

/// The router's state.
pub struct Router {
    client: Client,
    config: Arc<HostConfig>,
    gate: Gate,
}

impl std::fmt::Debug for Router {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Router")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// Where a request goes: an actor, its key, the scope header and the query
/// it is forwarded with.
struct Target {
    actor: &'static str,
    key: String,
    scope: Option<CellScope>,
    query: String,
}

fn form_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(name), decode(value))
        })
        .collect()
}

fn decode(text: &str) -> String {
    let replaced = text.replace('+', " ");
    let bytes = replaced.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%'
            && let Some(hex) = replaced.get(index.saturating_add(1)..index.saturating_add(3))
            && let Ok(value) = u8::from_str_radix(hex, 16)
        {
            out.push(value);
            index = index.saturating_add(3);
            continue;
        }
        out.push(byte);
        index = index.saturating_add(1);
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn refuse(
    status: StatusCode,
    code: &str,
    category: &str,
    message: &str,
    explanation: &str,
    retryable: bool,
) -> Response {
    let body = json!({"format": "norn/refusal@2", "retryable": retryable, "reason": null, "code": code, "category": category, "message": message, "explanation": explanation});
    (
        status,
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
}

impl Router {
    /// A router over the engine at `client`, gated by `config`'s issuer.
    ///
    /// # Errors
    /// The gate's outbound HTTP client cannot be built.
    pub fn new(client: Client, config: Arc<HostConfig>) -> anyhow::Result<Self> {
        let gate = Gate::new(&config)?;
        Ok(Self {
            client,
            config,
            gate,
        })
    }

    /// The gate's answer for a request carrying `headers` to `target`, as a
    /// refusal when it is not admitted.
    async fn admitted(&self, headers: &HeaderMap, target: &Target) -> Result<(), Box<Response>> {
        let authorization = headers
            .get("authorization")
            .and_then(|value| value.to_str().ok());
        match self.gate.admit(authorization, target.scope.as_ref()).await {
            Admission::Admit => Ok(()),
            Admission::Deny => Err(Box::new(denied())),
            Admission::Unavailable => Err(Box::new(unavailable_now())),
        }
    }

    fn cors(&self, headers: &HeaderMap) -> Vec<(&'static str, String)> {
        let origin = headers.get("origin").and_then(|value| value.to_str().ok());
        match origin {
            Some(origin)
                if self
                    .config
                    .allowed_origins
                    .iter()
                    .any(|allowed| allowed == origin) =>
            {
                vec![
                    ("access-control-allow-origin", origin.to_owned()),
                    (
                        "access-control-allow-headers",
                        "authorization, content-type".to_owned(),
                    ),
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

    fn target(&self, path: &str, query: &str) -> Result<Target, Box<Response>> {
        let pairs = form_pairs(query);
        let all = |name: &str| {
            pairs
                .iter()
                .filter(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .collect::<Vec<_>>()
        };
        let orgs = all("orgId");
        let envs = all("environmentId");
        if self.config.conformance {
            if path.starts_with("/__probe/") {
                let object = all("object")
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| "probe".to_owned());
                return Ok(Target {
                    actor: crate::conformance_probe_actor(),
                    key: object,
                    scope: None,
                    query: query.to_owned(),
                });
            }
            let synthetic = crate::synthetic_scope();
            if let Some(object) = all(OBJECT_PARAM).into_iter().next() {
                let prefix = format!("{OBJECT_PARAM}=");
                let kept = query
                    .split('&')
                    .filter(|pair| !pair.starts_with(&prefix))
                    .collect::<Vec<_>>()
                    .join("&");
                return Ok(Target {
                    actor: CELL_ACTOR,
                    key: format!("conformance/{object}"),
                    scope: Some(synthetic),
                    query: kept,
                });
            }
            if !(orgs.len() == 1
                && envs.len() == 1
                && orgs.first() == Some(&synthetic.org_id)
                && envs.first() == Some(&synthetic.environment_id))
            {
                tracing::debug!(
                    scope_named = !orgs.is_empty() || !envs.is_empty(),
                    "the router refused a request (conformance scope mismatch)"
                );
                return Err(Box::new(refuse(
                    StatusCode::FORBIDDEN,
                    "conformance.scope",
                    "permission",
                    "this conformance entry serves only its synthetic scope",
                    "a conformance build serves only an opted-in test stage and its synthetic scope",
                    false,
                )));
            }
        }
        let allow_demo = self.config.profile == HostProfile::Standard;
        let named = match (orgs.as_slice(), envs.as_slice()) {
            ([org], [env])
                if org_part(org)
                    && environment_part(env)
                    && ((allow_demo && is_demo(org, env))
                        || self
                            .config
                            .environments
                            .iter()
                            .any(|declared| declared == env)) =>
            {
                Some(CellScope {
                    org_id: org.clone(),
                    environment_id: env.clone(),
                })
            }
            _ => None,
        };
        let scope = named.unwrap_or_else(|| CellScope {
            org_id: DEMO.0.to_owned(),
            environment_id: DEMO.1.to_owned(),
        });
        let (actor, key) = if path.starts_with("/v1/search/") || path.starts_with("/v1/repo/") {
            (
                crate::search_repo::SEARCH_REPO_ACTOR,
                format!("search-repo/{}/{}", scope.org_id, scope.environment_id),
            )
        } else {
            (CELL_ACTOR, cell_key(&scope))
        };
        Ok(Target {
            actor,
            key,
            scope: Some(scope),
            query: query.to_owned(),
        })
    }

    /// Serve one request.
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

    async fn dispatch(self: &Arc<Self>, request: Request) -> Response {
        if request.method() == Method::OPTIONS {
            return StatusCode::NO_CONTENT.into_response();
        }
        let path = request.uri().path().to_owned();
        if norn_api::route_table::is_public_health(request.method().as_str(), &path) {
            return (StatusCode::OK, "ok").into_response();
        }
        let query = request.uri().query().unwrap_or_default().to_owned();
        let target = match self.target(&path, &query) {
            Ok(target) => target,
            Err(refused) => return *refused,
        };
        if path == "/v1/subscribe" {
            return self.subscribe(request, target).await;
        }
        if let Some((kind, resource_key)) = parse_session_ws_path(&path) {
            return self.session_ws(request, target, kind, resource_key).await;
        }
        if let Err(refused) = self.admitted(request.headers(), &target).await {
            return *refused;
        }
        let limit = crate::actor::request_body_limit(&path, request.method());
        let (parts, body) = request.into_parts();
        let body = if matches!(parts.method, Method::POST | Method::PUT | Method::PATCH) {
            match axum::body::to_bytes(body, limit).await {
                Ok(bytes) => Some(bytes),
                Err(_too_large) => {
                    return refuse(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "request.too_large",
                        "limit",
                        "the request body is too large",
                        &format!("submissions are at most {limit} bytes"),
                        false,
                    );
                }
            }
        } else {
            None
        };
        let mut headers = HeaderMap::new();
        for (name, value) in &parts.headers {
            let name_text = name.as_str();
            if name_text == "authorization"
                || name_text == "content-type"
                || (self.config.conformance && name_text.starts_with("x-norn-conformance-"))
            {
                headers.insert(name.clone(), value.clone());
            }
        }
        if let Some(scope) = &target.scope
            && let Ok(value) =
                HeaderValue::from_str(&json!([scope.org_id, scope.environment_id]).to_string())
        {
            headers.insert(CELL_HEADER, value);
        }
        let forwarded = if target.query.is_empty() {
            path.clone()
        } else {
            format!("{path}?{}", target.query)
        };
        let handle = match self.client.get_or_create(
            target.actor,
            vec![target.key],
            GetOrCreateOptions::default(),
        ) {
            Ok(handle) => handle,
            Err(error) => return unavailable(&error),
        };
        let answered = match handle.fetch(&forwarded, parts.method, headers, body).await {
            Ok(answered) => answered,
            Err(error) => return unavailable(&error),
        };
        let status = answered.status();
        let mut out = HeaderMap::new();
        for (name, value) in answered.headers() {
            let text = name.as_str();
            if text == "content-type"
                || text == "cache-control"
                || text == "content-disposition"
                || text == "norn-snapshot"
                || text == "norn-withheld-rows"
                || text.starts_with("x-norn-")
            {
                out.insert(name.clone(), value.clone());
            }
        }
        let mut response = Response::new(Body::from_stream(answered.bytes_stream()));
        *response.status_mut() = status;
        *response.headers_mut() = out;
        response
    }

    /// `/v1/subscribe`: refuse without an upgrade or a token, then join the
    /// client's socket to one with the cell actor.
    async fn subscribe(self: &Arc<Self>, request: Request, target: Target) -> Response {
        let (mut parts, _body) = request.into_parts();
        let upgrade_required = || {
            refuse(
                StatusCode::UPGRADE_REQUIRED,
                "live.upgrade_required",
                "invalid",
                "live reads are a WebSocket",
                &format!(
                    "open a WebSocket with the {} protocol",
                    crate::live::PROTOCOL
                ),
                false,
            )
        };
        let asked = parts
            .headers
            .get("upgrade")
            .and_then(|value| value.to_str().ok());
        if !asked.is_some_and(|value| value.eq_ignore_ascii_case("websocket")) {
            return upgrade_required();
        }
        let Some(authorization) = parts
            .headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
        else {
            tracing::debug!(
                scope_named = target.scope.is_some(),
                "the router refused a WebSocket upgrade (no authorization header)"
            );
            return refuse(
                StatusCode::UNAUTHORIZED,
                "authn.required",
                "permission",
                "sign in first",
                "a live socket carries the caller's token",
                false,
            );
        };
        if let Err(refused) = self.admitted(&parts.headers, &target).await {
            return *refused;
        }
        let Ok(upgrade) = WebSocketUpgrade::from_request_parts(&mut parts, &()).await else {
            return upgrade_required();
        };
        let Some(scope) = target.scope else {
            return refuse(
                StatusCode::NOT_FOUND,
                "live.not_subscribable",
                "invalid",
                "no cell here",
                "live reads name a cell scope",
                false,
            );
        };
        let router = Arc::clone(self);
        upgrade
            .protocols([crate::live::PROTOCOL])
            .max_message_size(MAX_CLIENT_WS_FRAME)
            .max_frame_size(MAX_CLIENT_WS_FRAME)
            .on_upgrade(move |socket| async move {
                if let Err(error) = router
                    .join(socket, target.actor, target.key, &scope, authorization)
                    .await
                {
                    tracing::warn!(error = %format!("{error:#}"), "live socket ended");
                }
            })
    }

    async fn join(
        &self,
        client: ClientSocket,
        actor: &str,
        key: String,
        scope: &CellScope,
        authorization: String,
    ) -> anyhow::Result<()> {
        let handle = self
            .client
            .get_or_create(actor, vec![key], GetOrCreateOptions::default())?;
        let mut upstream = handle.web_socket("/v1/subscribe", None).await?;
        let hello = json!({"type": crate::live::HELLO, "authorization": authorization, "scope": [scope.org_id, scope.environment_id]});
        upstream
            .send(UpstreamMessage::text(hello.to_string()))
            .await?;
        let (mut to_cell, mut from_cell) = upstream.split();
        let (mut to_client, mut from_client) = client.split();
        let inbound = async {
            while let Some(Ok(message)) = from_client.next().await {
                let forwarded = match message {
                    Message::Text(text) => UpstreamMessage::text(text.as_str()),
                    Message::Binary(bytes) => UpstreamMessage::binary(bytes),
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => continue,
                };
                if to_cell.send(forwarded).await.is_err() {
                    break;
                }
            }
            let _closed = to_cell.close().await;
        };
        let outbound = async {
            while let Some(Ok(message)) = from_cell.next().await {
                let forwarded = match message {
                    UpstreamMessage::Text(text) => Message::text(text.as_str()),
                    UpstreamMessage::Binary(bytes) => Message::binary(bytes),
                    UpstreamMessage::Close(frame) => {
                        let frame = frame.map(|frame| axum::extract::ws::CloseFrame {
                            code: frame.code.into(),
                            reason: frame.reason.as_str().into(),
                        });
                        let _closed = to_client.send(Message::Close(frame)).await;
                        break;
                    }
                    UpstreamMessage::Ping(_)
                    | UpstreamMessage::Pong(_)
                    | UpstreamMessage::Frame(_) => continue,
                };
                if to_client.send(forwarded).await.is_err() {
                    break;
                }
            }
        };
        tokio::select! {
            () = inbound => {}
            () = outbound => {}
        }
        Ok(())
    }

    /// `/v1/sessions/{kind}/{resourceKey}`: verify either a valid host token or a signed
    /// `SessionCapability`, then bridge the client WebSocket (`norn.session.v1`) to the
    /// target `SessionActor` addressed as `session/{kind}/{orgId}/{envId}/{resourceKey}`.
    async fn session_ws(
        self: &Arc<Self>,
        request: Request,
        target: Target,
        kind: SessionKind,
        resource_key: String,
    ) -> Response {
        let (mut parts, _body) = request.into_parts();
        let upgrade_required = || {
            refuse(
                StatusCode::UPGRADE_REQUIRED,
                "session.upgrade_required",
                "invalid",
                "session streams require a WebSocket",
                &format!("open a WebSocket with the {SESSION_PROTOCOL} protocol"),
                false,
            )
        };
        let asked = parts
            .headers
            .get("upgrade")
            .and_then(|value| value.to_str().ok());
        if !asked.is_some_and(|value| value.eq_ignore_ascii_case("websocket")) {
            return upgrade_required();
        }
        let Some(scope) = target.scope.clone() else {
            return refuse(
                StatusCode::NOT_FOUND,
                "session.invalid_scope",
                "invalid",
                "session requires a cell scope",
                "supply orgId and environmentId query parameters",
                false,
            );
        };
        let address =
            match SessionAddress::new(kind, scope.org_id, scope.environment_id, resource_key) {
                Ok(address) => address,
                Err(reason) => {
                    return refuse(
                        StatusCode::BAD_REQUEST,
                        "session.invalid_address",
                        "invalid",
                        "invalid session address",
                        &reason,
                        false,
                    );
                }
            };
        let authorization = parts
            .headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let cap_header = parts
            .headers
            .get("x-norn-session-capability")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let cap_verified = cap_header.as_deref().is_some_and(|token| {
            SessionSigner::from_config(&self.config)
                .and_then(|signer| signer.verify(token, &address, now_ms()))
                .is_ok()
        });
        if !cap_verified {
            if authorization.is_none() {
                return refuse(
                    StatusCode::UNAUTHORIZED,
                    "authn.required",
                    "permission",
                    "sign in or present a signed session capability",
                    "supply Authorization or x-norn-session-capability before upgrading",
                    false,
                );
            }
            if let Err(refused) = self.admitted(&parts.headers, &target).await {
                return *refused;
            }
        }
        let Ok(upgrade) = WebSocketUpgrade::from_request_parts(&mut parts, &()).await else {
            return upgrade_required();
        };
        let router = Arc::clone(self);
        upgrade
            .protocols([SESSION_PROTOCOL])
            .max_message_size(MAX_SESSION_FRAME_BYTES)
            .max_frame_size(MAX_SESSION_FRAME_BYTES)
            .on_upgrade(move |socket| async move {
                if let Err(error) = router.join_session(socket, address, authorization).await {
                    tracing::warn!(error = %format!("{error:#}"), "session socket ended");
                }
            })
    }

    async fn join_session(
        &self,
        client: ClientSocket,
        address: SessionAddress,
        authorization: Option<String>,
    ) -> anyhow::Result<()> {
        let key = address.actor_key();
        let handle =
            self.client
                .get_or_create(SESSION_ACTOR, vec![key], GetOrCreateOptions::default())?;
        let mut upstream = handle.web_socket("/v1/sessions", None).await?;
        let hello = json!({
            "type": SESSION_HELLO,
            "address": address.actor_key(),
            "authorization": authorization,
        });
        upstream
            .send(UpstreamMessage::text(hello.to_string()))
            .await?;
        let (mut to_session, mut from_session) = upstream.split();
        let (mut to_client, mut from_client) = client.split();
        let inbound = async {
            while let Some(Ok(message)) = from_client.next().await {
                let forwarded = match message {
                    Message::Text(text) => UpstreamMessage::text(text.as_str()),
                    Message::Binary(bytes) => UpstreamMessage::binary(bytes),
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => continue,
                };
                if to_session.send(forwarded).await.is_err() {
                    break;
                }
            }
            let _closed = to_session.close().await;
        };
        let outbound = async {
            while let Some(Ok(message)) = from_session.next().await {
                let forwarded = match message {
                    UpstreamMessage::Text(text) => Message::text(text.as_str()),
                    UpstreamMessage::Binary(bytes) => Message::binary(bytes),
                    UpstreamMessage::Close(frame) => {
                        let frame = frame.map(|frame| axum::extract::ws::CloseFrame {
                            code: frame.code.into(),
                            reason: frame.reason.as_str().into(),
                        });
                        let _closed = to_client.send(Message::Close(frame)).await;
                        break;
                    }
                    UpstreamMessage::Ping(_)
                    | UpstreamMessage::Pong(_)
                    | UpstreamMessage::Frame(_) => continue,
                };
                if to_client.send(forwarded).await.is_err() {
                    break;
                }
            }
        };
        tokio::select! {
            () = inbound => {}
            () = outbound => {}
        }
        Ok(())
    }
}

fn parse_session_ws_path(path: &str) -> Option<(SessionKind, String)> {
    let rest = path.strip_prefix("/v1/sessions/")?;
    let (kind_raw, resource_key) = rest.split_once('/')?;
    if resource_key.is_empty() || resource_key.contains('/') {
        return None;
    }
    let kind = SessionKind::parse(kind_raw)?;
    Some((kind, decode(resource_key)))
}

/// The gate's denial: the cell's own `authz.denied`, indistinguishable for
/// every kind of bad token.
fn denied() -> Response {
    refuse(
        StatusCode::FORBIDDEN,
        norn_api::refusal::codes::AUTHZ_DENIED,
        "permission",
        "the request is not authorized",
        "the request carries no valid identity for this cell",
        false,
    )
}

fn unavailable(error: &anyhow::Error) -> Response {
    tracing::warn!(error = %format!("{error:#}"), "the cell actor did not answer");
    unavailable_now()
}

fn unavailable_now() -> Response {
    refuse(
        StatusCode::SERVICE_UNAVAILABLE,
        "host.unavailable",
        "host",
        "the cell is unavailable",
        "retry the request",
        true,
    )
}

/// The router as an axum service on every path.
pub fn app(router: Arc<Router>) -> axum::Router {
    axum::Router::new()
        .fallback(
            move |State(router): State<Arc<Router>>, request: Request| async move {
                router.serve(request).await
            },
        )
        .with_state(router)
}

/// The router's listener: every accepted connection sets `TCP_NODELAY`.
/// hyper writes a response in more than one segment, and with Nagle's
/// algorithm on the last one waits for the client's delayed ACK (an 88 ms
/// floor per request at one client on the dev host).
pub fn listener(
    listener: tokio::net::TcpListener,
) -> impl axum::serve::Listener<Io = tokio::net::TcpStream, Addr = std::net::SocketAddr> {
    use axum::serve::ListenerExt as _;
    listener.tap_io(|tcp| {
        if let Err(error) = tcp.set_nodelay(true) {
            tracing::warn!(%error, "could not set TCP_NODELAY on an accepted connection");
        }
    })
}
