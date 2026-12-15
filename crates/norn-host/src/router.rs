//! Portable public HTTP and WebSocket router over any [`ActorDispatcher`]
//! (Primitive 2) and [`WsDuplex`] (Primitive 4).
//!
//! Works identically over Rivet (`rivetkit::client::Client`), native bare-metal
//! ([`crate::local::LocalActorRuntime`]), or a Kubernetes/Fly consistent-hash
//! dispatcher.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::ws::{Message, WebSocket as ClientSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts as _, Request, State};
use axum::response::{IntoResponse as _, Response};
use futures::{SinkExt as _, StreamExt as _};
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use norn_api::scope::CellScope;
use serde_json::json;

use crate::gate::{Admission, TokenGate};
use crate::http::{
    CELL_ACTOR, CELL_HEADER, SESSION_ACTOR, cell_key, environment_part, form_pairs, org_part,
    percent_decode, refusal_body,
};
use crate::live::{HELLO, PROTOCOL};
use crate::runtime::{
    ActorBody, ActorDispatcher, ActorRequest, ActorTarget, Clock, WsDuplex, WsFrame,
};
use crate::session::capability::{CapabilityDenied, SessionSigner};
use crate::session::frame::{
    MAX_SESSION_FRAME_BYTES, SESSION_HELLO, SESSION_PROTOCOL, SessionAddress, SessionKind,
};

/// The demo cell: where a request naming no well-formed scope lands.
const DEMO: (&str, &str) = ("org_demo", "dev");
/// The parameter a conformance request names its own cell object with.
const OBJECT_PARAM: &str = "conformanceObject";
/// Edge bound on client WebSocket frames.
const MAX_CLIENT_WS_FRAME: usize = 64 * 1024;

fn is_demo(org: &str, env: &str) -> bool {
    org == DEMO.0 && (env == "dev" || env == "analytics")
}

/// Optional conformance routing configuration (enabled only on opted-in test stages).
#[derive(Debug, Clone)]
pub struct ConformanceRouting {
    /// Synthetic scope (`org_demo/analytics`).
    pub synthetic_scope: CellScope,
    /// Probe actor name (`"probe"`).
    pub probe_actor: &'static str,
}

/// Portable router settings supplied by the host.
pub struct RouterConfig {
    /// Allowed CORS origins.
    pub allowed_origins: Vec<String>,
    /// Declared tenant environments.
    pub environments: Vec<String>,
    /// Whether the standard demo scopes (`org_demo/dev`, `org_demo/analytics`) are allowed.
    pub allow_demo: bool,
    /// Optional conformance routing mode.
    pub conformance: Option<ConformanceRouting>,
    /// Session capability signer factory for verifying `x-norn-session-capability`.
    pub session_signer: Arc<dyn Fn() -> Result<SessionSigner, CapabilityDenied> + Send + Sync>,
    /// Wall clock in Unix milliseconds.
    pub clock: Clock,
}

impl std::fmt::Debug for RouterConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RouterConfig")
            .field("allow_demo", &self.allow_demo)
            .field("conformance", &self.conformance.is_some())
            .finish_non_exhaustive()
    }
}

struct Target {
    actor: &'static str,
    key: String,
    scope: Option<CellScope>,
    query: String,
}

/// Portable public HTTP + WebSocket router over any [`ActorDispatcher`].
pub struct HostRouter<D: ActorDispatcher> {
    dispatcher: D,
    config: RouterConfig,
    gate: TokenGate,
}

impl<D: ActorDispatcher> std::fmt::Debug for HostRouter<D> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostRouter")
            .field("config", &self.config)
            .field("gate", &self.gate)
            .finish_non_exhaustive()
    }
}

fn refuse(
    status: StatusCode,
    code: &str,
    category: &str,
    message: &str,
    explanation: &str,
    retryable: bool,
) -> Response {
    (
        status,
        [("content-type", "application/json")],
        refusal_body(code, category, message, explanation, retryable),
    )
        .into_response()
}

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

impl<D: ActorDispatcher + 'static> HostRouter<D> {
    /// Construct a router dispatching over `dispatcher`, gated by `gate`.
    #[must_use]
    pub const fn new(dispatcher: D, config: RouterConfig, gate: TokenGate) -> Self {
        Self {
            dispatcher,
            config,
            gate,
        }
    }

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
        if let Some(conf) = &self.config.conformance {
            if path.starts_with("/__probe/") {
                let object = all("object")
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| "probe".to_owned());
                return Ok(Target {
                    actor: conf.probe_actor,
                    key: object,
                    scope: None,
                    query: query.to_owned(),
                });
            }
            let synthetic = &conf.synthetic_scope;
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
                    scope: Some(synthetic.clone()),
                    query: kept,
                });
            }
            if !(orgs.len() == 1
                && envs.len() == 1
                && orgs.first() == Some(&synthetic.org_id)
                && envs.first() == Some(&synthetic.environment_id))
            {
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
        let allow_demo = self.config.allow_demo;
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
        Ok(Target {
            actor: CELL_ACTOR,
            key: cell_key(&scope),
            scope: Some(scope),
            query: query.to_owned(),
        })
    }

    /// Serve one incoming HTTP or WebSocket upgrade request.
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
        let limit = norn_api::route_table::max_body_bytes(request.method().as_str(), &path);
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
        let headers = forward_request_headers(
            &parts.headers,
            target.scope.as_ref(),
            self.config.conformance.is_some(),
        );
        let forwarded = if target.query.is_empty() {
            path.clone()
        } else {
            format!("{path}?{}", target.query)
        };
        let answered = match self
            .dispatcher
            .dispatch(
                ActorTarget::new(target.actor, target.key),
                ActorRequest {
                    method: parts.method,
                    path_and_query: forwarded,
                    headers,
                    body,
                },
            )
            .await
        {
            Ok(answered) => answered,
            Err(error) => return unavailable(&error),
        };
        let out = filter_response_headers(&answered.headers);
        let body = match answered.body {
            ActorBody::Buffered(bytes) => Body::from(bytes),
            ActorBody::Stream(stream) => Body::from_stream(stream),
        };
        let mut response = Response::new(body);
        *response.status_mut() = answered.status;
        *response.headers_mut() = out;
        response
    }

    async fn subscribe(self: &Arc<Self>, request: Request, target: Target) -> Response {
        let (mut parts, _body) = request.into_parts();
        let upgrade_required = || {
            refuse(
                StatusCode::UPGRADE_REQUIRED,
                "live.upgrade_required",
                "invalid",
                "live reads are a WebSocket",
                &format!("open a WebSocket with the {PROTOCOL} protocol"),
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
            .protocols([PROTOCOL])
            .max_message_size(MAX_CLIENT_WS_FRAME)
            .max_frame_size(MAX_CLIENT_WS_FRAME)
            .on_upgrade(move |socket| async move {
                let hello = json!({
                    "type": HELLO,
                    "authorization": authorization,
                    "scope": [scope.org_id, scope.environment_id],
                })
                .to_string();
                if let Err(error) = router
                    .bridge_ws(
                        socket,
                        ActorTarget::new(target.actor, target.key),
                        "/v1/subscribe",
                        hello,
                    )
                    .await
                {
                    tracing::warn!(error = %format!("{error:#}"), "live socket ended");
                }
            })
    }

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
        let authorization = match self
            .authorize_session_upgrade(&parts.headers, &target, &address)
            .await
        {
            Ok(auth) => auth,
            Err(refused) => return *refused,
        };
        let Ok(upgrade) = WebSocketUpgrade::from_request_parts(&mut parts, &()).await else {
            return upgrade_required();
        };
        let router = Arc::clone(self);
        upgrade
            .protocols([SESSION_PROTOCOL])
            .max_message_size(MAX_SESSION_FRAME_BYTES)
            .max_frame_size(MAX_SESSION_FRAME_BYTES)
            .on_upgrade(move |socket| async move {
                let key = address.actor_key();
                let hello = json!({
                    "type": SESSION_HELLO,
                    "address": key,
                    "authorization": authorization,
                })
                .to_string();
                if let Err(error) = router
                    .bridge_ws(
                        socket,
                        ActorTarget::new(SESSION_ACTOR, key),
                        "/v1/sessions",
                        hello,
                    )
                    .await
                {
                    tracing::warn!(error = %format!("{error:#}"), "session socket ended");
                }
            })
    }

    async fn authorize_session_upgrade(
        &self,
        headers: &HeaderMap,
        target: &Target,
        address: &SessionAddress,
    ) -> Result<Option<String>, Box<Response>> {
        let authorization = headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let cap_header = headers
            .get("x-norn-session-capability")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let now = (self.config.clock)();
        let cap_verified = cap_header.as_deref().is_some_and(|token| {
            (self.config.session_signer)()
                .and_then(|signer| signer.verify(token, address, now))
                .is_ok()
        });
        if !cap_verified {
            if authorization.is_none() {
                return Err(Box::new(refuse(
                    StatusCode::UNAUTHORIZED,
                    "authn.required",
                    "permission",
                    "sign in or present a signed session capability",
                    "supply Authorization or x-norn-session-capability before upgrading",
                    false,
                )));
            }
            self.admitted(headers, target).await?;
        }
        Ok(authorization)
    }

    async fn bridge_ws(
        &self,
        client: ClientSocket,
        target: ActorTarget,
        path: &str,
        hello_json: String,
    ) -> anyhow::Result<()> {
        let mut upstream = self.dispatcher.open_ws(target, path).await?;
        upstream.send(WsFrame::Text(hello_json)).await?;
        bridge_client_and_duplex(client, upstream).await;
        Ok(())
    }
}

async fn bridge_client_and_duplex(client: ClientSocket, mut upstream: Box<dyn WsDuplex>) {
    let (mut to_client, mut from_client) = client.split();
    loop {
        tokio::select! {
            client_msg = from_client.next() => {
                match client_msg {
                    Some(Ok(Message::Text(text))) => {
                        if upstream.send(WsFrame::Text(text.to_string())).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Binary(bytes))) => {
                        if upstream.send(WsFrame::Binary(bytes.to_vec())).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(Message::Close(_)) | Err(_)) | None => {
                        upstream.close().await;
                        break;
                    }
                }
            }
            actor_msg = upstream.recv() => {
                match actor_msg {
                    Some(WsFrame::Text(text)) => {
                        if to_client.send(Message::text(text)).await.is_err() {
                            break;
                        }
                    }
                    Some(WsFrame::Binary(bytes)) => {
                        if to_client.send(Message::binary(bytes)).await.is_err() {
                            break;
                        }
                    }
                    Some(WsFrame::Close { code, reason }) => {
                        let frame = code.map(|code| axum::extract::ws::CloseFrame {
                            code,
                            reason: reason.unwrap_or_default().into(),
                        });
                        let _closed = to_client.send(Message::Close(frame)).await;
                        break;
                    }
                    None => break,
                }
            }
        }
    }
}

fn forward_request_headers(
    incoming: &HeaderMap,
    scope: Option<&CellScope>,
    conformance_active: bool,
) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in incoming {
        let name_text = name.as_str();
        if name_text == "if-none-match" {
            headers.append(name.clone(), value.clone());
        } else if name_text == "authorization"
            || name_text == "content-type"
            || (conformance_active && name_text.starts_with("x-norn-conformance-"))
        {
            headers.insert(name.clone(), value.clone());
        }
    }
    if let Some(scope) = scope
        && let Ok(value) =
            HeaderValue::from_str(&json!([scope.org_id, scope.environment_id]).to_string())
    {
        headers.insert(CELL_HEADER, value);
    }
    headers
}

fn filter_response_headers(incoming: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in incoming {
        let text = name.as_str();
        if text == "content-type"
            || text == "cache-control"
            || text == "content-disposition"
            || text == "etag"
            || text == "norn-snapshot"
            || text == "norn-withheld-rows"
            || text.starts_with("x-norn-")
        {
            out.insert(name.clone(), value.clone());
        }
    }
    out
}

fn parse_session_ws_path(path: &str) -> Option<(SessionKind, String)> {
    let rest = path.strip_prefix("/v1/sessions/")?;
    let (kind_raw, resource_key) = rest.split_once('/')?;
    if resource_key.is_empty() || resource_key.contains('/') {
        return None;
    }
    let kind = SessionKind::parse(kind_raw)?;
    Some((kind, percent_decode(resource_key)))
}

/// Mount any [`HostRouter`] as an `axum::Router` handling every path.
pub fn app<D: ActorDispatcher + 'static>(router: Arc<HostRouter<D>>) -> axum::Router {
    axum::Router::new()
        .fallback(
            move |State(router): State<Arc<HostRouter<D>>>, request: Request| async move {
                router.serve(request).await
            },
        )
        .with_state(router)
}

/// Wrap a TCP listener so every accepted connection sets `TCP_NODELAY`.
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
