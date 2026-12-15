//! Portable live-read WebSocket state machine (`UI-LIVE-1`, protocol `norn.live.v1`).
//!
//! Runs identically over any [`WsTransport`] (Rivet, bare-metal `ChannelWs`,
//! Cloudflare Durable Object Hibernatable WS, or `axum` WS) and any [`LiveHost`].

pub mod changes;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use async_trait::async_trait;
use norn_api::live::{
    Dependency, LiveBatch, LiveRefusal, LiveReply, LiveServerMessage, expired, expires_at,
    object_dependency,
};
use norn_api::scope::CellScope;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::sync::Mutex;

use crate::http::{percent_decode, scope_of};
use crate::runtime::{WsFrame, WsTransport};
use changes::Changes;

/// The subprotocol a client asks for.
pub const PROTOCOL: &str = norn_api::live::PROTOCOL;
/// Subscriptions per socket.
pub const MAX_SUBSCRIPTIONS: usize = norn_api::live::MAX_SUBSCRIPTIONS;
/// Sockets per cell actor.
pub const MAX_SOCKETS: usize = 256;
/// Maximum inbound client frame size in bytes.
pub const MAX_MESSAGE: usize = norn_api::live::MAX_MESSAGE;
/// Maximum size of the router's initial `norn.hello` frame, in bytes.
pub const MAX_HELLO_MESSAGE: usize = 16_384;
/// Maximum inbound frames buffered per live socket before shedding slow readers.
pub const MAX_QUEUED_FRAMES: usize = 64;
/// The router's first frame type.
pub const HELLO: &str = "norn.hello";

/// One live GET call evaluated by a [`LiveHost`].
#[derive(Debug, Clone)]
pub struct LiveCall {
    /// Request path (`/v1/...`).
    pub path: String,
    /// Raw query string without `?`.
    pub query: String,
    /// Caller's `Authorization` header.
    pub authorization: String,
    /// Host clock timestamp in Unix milliseconds.
    pub now_ms: u64,
}

/// Host callbacks required by the portable live subscription engine.
#[async_trait]
pub trait LiveHost<W: WsTransport>: Send + Sync + 'static {
    /// Access this cell's live socket registry.
    fn sockets(&self) -> &LiveSockets<W>;

    /// Current wall clock in Unix milliseconds.
    fn now_ms(&self) -> u64;

    /// Whether `scope` is refused by this actor's routing key.
    fn scope_refused(&self, scope: &CellScope) -> bool;

    /// Ensure the cell for `scope` is open and ready to serve reads.
    async fn ready(&self, scope: &CellScope) -> anyhow::Result<()>;

    /// Verify that `authorization` is currently admitted by this cell.
    async fn live_valid(&self, authorization: String) -> bool;

    /// Execute one live GET read under `batch`, returning `Err(())` if the cell is unavailable.
    async fn live_read(
        &self,
        call: LiveCall,
        batch: Arc<LiveBatch>,
    ) -> Result<Option<Arc<LiveReply>>, ()>;

    /// Drain committed dependency changes since the last publish pass.
    async fn live_changes(&self) -> Result<Changes, ()>;
}

struct Sub {
    pathname: String,
    query: String,
    digest: String,
    dependencies: Vec<Dependency>,
}

impl Sub {
    fn matches(&self, id: &str, selection: &Selection<'_>) -> bool {
        match selection {
            Selection::One(only) => *only == id,
            Selection::Changed(changes) => {
                for dependency in &self.dependencies {
                    if changes.intersects(dependency) {
                        return true;
                    }
                }
                false
            }
        }
    }
}

#[derive(Default)]
struct Attachment {
    hello: Option<(CellScope, String)>,
    subs: BTreeMap<String, Sub>,
}

/// One registered live reader socket.
pub struct LiveSocket<W: WsTransport> {
    ws: W,
    state: Mutex<Attachment>,
    id: u64,
}

impl<W: WsTransport> LiveSocket<W> {
    /// Stable per-actor socket identifier.
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Underlying transport handle.
    #[must_use]
    pub const fn transport(&self) -> &W {
        &self.ws
    }
}

/// Registry of active live sockets for one cell actor.
pub struct LiveSockets<W: WsTransport> {
    open: std::sync::Mutex<Vec<Arc<LiveSocket<W>>>>,
    next: AtomicU64,
    publishing: AtomicBool,
    dirty: AtomicBool,
    generation: Arc<AtomicU64>,
}

impl<W: WsTransport> Default for LiveSockets<W> {
    fn default() -> Self {
        Self {
            open: std::sync::Mutex::new(Vec::new()),
            next: AtomicU64::new(0),
            publishing: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            generation: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl<W: WsTransport> LiveSockets<W> {
    /// Whether no socket is currently open.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.open.lock().map_or(true, |open| open.is_empty())
    }

    /// Shared generation counter (odd when at least one socket is open).
    #[must_use]
    pub fn generation(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.generation)
    }

    /// Register a newly accepted WebSocket, returning `None` if [`MAX_SOCKETS`] is reached.
    #[must_use]
    pub fn register(&self, ws: W) -> Option<Arc<LiveSocket<W>>> {
        let id = self.next.fetch_add(1, Ordering::AcqRel);
        let socket = Arc::new(LiveSocket {
            ws,
            state: Mutex::new(Attachment::default()),
            id,
        });
        let admitted = match self.open.lock() {
            Ok(mut open) if open.len() < MAX_SOCKETS => {
                if open.is_empty() {
                    self.generation.fetch_add(1, Ordering::AcqRel);
                }
                open.push(Arc::clone(&socket));
                true
            }
            Ok(_) | Err(_) => false,
        };
        admitted.then_some(socket)
    }

    fn all(&self) -> Vec<Arc<LiveSocket<W>>> {
        self.open.lock().map_or_default(|open| open.clone())
    }

    /// Remove socket `id` from the open registry.
    pub fn remove(&self, id: u64) {
        if let Ok(mut open) = self.open.lock() {
            let had_sockets = !open.is_empty();
            open.retain(|socket| socket.id != id);
            if had_sockets && open.is_empty() {
                self.generation.fetch_add(1, Ordering::AcqRel);
            }
        }
    }
}

fn send_msg<W: WsTransport>(ws: &W, message: &LiveServerMessage) {
    if let Ok(text) = message.to_text() {
        ws.send_text(text);
    }
}

/// Deterministic 24-hex digest of `(status, body)` used to suppress duplicate snapshots.
#[must_use]
pub fn digest(status: u16, body: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(status.to_string().as_bytes());
    hasher.update(b"\n");
    hasher.update(body.as_bytes());
    let mut out = String::with_capacity(24);
    for byte in hasher.finalize().iter().take(12) {
        for nibble in [byte >> 4, byte & 0x0f] {
            out.push(char::from_digit(u32::from(nibble), 16).unwrap_or('0'));
        }
    }
    out
}

/// Validate and split a subscribable `/v1/*` GET route into `(pathname, query)`.
#[must_use]
pub fn subscribable(path: &str) -> Option<(String, String)> {
    if path.len() > norn_api::live::MAX_PATH
        || !path.starts_with("/v1/")
        || path.starts_with("/v1/subscribe")
    {
        return None;
    }
    let (pathname, query) = path.split_once('?').unwrap_or((path, ""));
    let pathname = pathname
        .split_once('#')
        .map_or(pathname, |(before, _)| before);
    if pathname.contains("..") {
        return None;
    }
    Some((
        pathname.to_owned(),
        query
            .split_once('#')
            .map_or(query, |(before, _)| before)
            .to_owned(),
    ))
}

/// Derive the invalidation dependencies of a subscribable `(path, query)`.
#[must_use]
pub fn dependencies(path: &str, query: &str) -> Vec<Dependency> {
    if let Some(dependency) = object_dependency(path) {
        let mut deps = vec![dependency];
        if norn_api::live::has_cursor(query) {
            deps.push(Dependency::View);
        }
        return deps;
    }
    if path == "/v1/actions" {
        let mut deps = vec![Dependency::Policy];
        if let Some(dependency) = action_catalog_dependency(query) {
            deps.push(dependency);
        }
        return deps;
    }
    if path.starts_with("/v1/scenarios/") && path.ends_with(":diff") {
        return vec![Dependency::Scenarios, Dependency::View];
    }
    vec![match path {
        "/v1/inbox" => Dependency::Inbox,
        "/v1/decisions" | "/v1/decisions:requested" => Dependency::Decisions,
        "/v1/access"
        | "/v1/definitions"
        | "/v1/definitions:list"
        | "/v1/labels"
        | "/v1/questions:catalog" => Dependency::Policy,
        "/v1/scenarios" => Dependency::Scenarios,
        _ if path.starts_with("/v1/scenarios/") => Dependency::Scenarios,
        _ if path.starts_with("/v1/runs/") => Dependency::Runs,
        _ => Dependency::View,
    }]
}

fn action_catalog_dependency(query: &str) -> Option<Dependency> {
    let mut object_kind: Option<String> = None;
    let mut object_id: Option<String> = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        match percent_decode(name).as_str() {
            "objectKind" => object_kind = Some(percent_decode(value)),
            "objectId" => object_id = Some(percent_decode(value)),
            _ => {}
        }
    }
    let object_type = object_kind.filter(|kind| !kind.is_empty())?;
    let key = object_id.filter(|id| !id.is_empty());
    Some(Dependency::Object { object_type, key })
}

/// Process one inbound WebSocket frame for `socket`; returns `false` when the
/// socket was closed and its loop should terminate.
pub async fn handle_frame<W: WsTransport, H: LiveHost<W>>(
    host: &Arc<H>,
    socket: &Arc<LiveSocket<W>>,
    frame: WsFrame,
) -> bool {
    let WsFrame::Text(raw) = frame else {
        socket
            .ws
            .close(Some(1003), Some("text frames only".to_owned()))
            .await;
        return false;
    };
    let hello = socket.state.lock().await.hello.clone();
    let max_len = if hello.is_some() {
        MAX_MESSAGE
    } else {
        MAX_HELLO_MESSAGE
    };
    if raw.len() > max_len {
        socket
            .ws
            .close(Some(1009), Some("message too large".to_owned()))
            .await;
        return false;
    }
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        socket
            .ws
            .close(Some(1007), Some("not JSON".to_owned()))
            .await;
        return false;
    };
    let Some((scope, _authorization)) = hello else {
        return greet(host, socket, &parsed).await;
    };
    if host.ready(&scope).await.is_err() {
        socket
            .ws
            .close(Some(1011), Some("the cell is unavailable".to_owned()))
            .await;
        return false;
    }
    let id = parsed
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 64
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
        })
        .map(str::to_owned);
    let Some(id) = id else {
        send_msg(&socket.ws, &LiveRefusal::InvalidId.frame(None));
        return true;
    };
    match parsed.get("type").and_then(Value::as_str) {
        Some("unsubscribe") => {
            socket.state.lock().await.subs.remove(&id);
            true
        }
        Some("subscribe") => {
            let Some((pathname, query)) = parsed
                .get("path")
                .and_then(Value::as_str)
                .and_then(subscribable)
            else {
                send_msg(&socket.ws, &LiveRefusal::NotSubscribable.frame(Some(&id)));
                return true;
            };
            {
                let mut state = socket.state.lock().await;
                if !state.subs.contains_key(&id) && state.subs.len() >= MAX_SUBSCRIPTIONS {
                    send_msg(
                        &socket.ws,
                        &LiveRefusal::TooManySubscriptions.frame(Some(&id)),
                    );
                    return true;
                }
                state.subs.insert(
                    id.clone(),
                    Sub {
                        dependencies: dependencies(&pathname, &query),
                        pathname,
                        query,
                        digest: String::new(),
                    },
                );
            }
            evaluate(host, socket, &Selection::One(&id), &Arc::default()).await
        }
        Some(_) | None => {
            send_msg(&socket.ws, &LiveRefusal::UnknownMessage.frame(Some(&id)));
            true
        }
    }
}

async fn greet<W: WsTransport, H: LiveHost<W>>(
    host: &Arc<H>,
    socket: &Arc<LiveSocket<W>>,
    hello: &Value,
) -> bool {
    let authorization = hello.get("authorization").and_then(Value::as_str);
    let scope = hello.get("scope").map(Value::to_string);
    let scope = scope_of(scope.as_deref()).ok();
    let (Some(HELLO), Some(authorization), Some(scope)) = (
        hello.get("type").and_then(Value::as_str),
        authorization,
        scope,
    ) else {
        socket
            .ws
            .close(Some(1008), Some("no live state".to_owned()))
            .await;
        return false;
    };
    if host.scope_refused(&scope) || host.ready(&scope).await.is_err() {
        socket
            .ws
            .close(Some(1011), Some("the cell is unavailable".to_owned()))
            .await;
        return false;
    }
    if !host.live_valid(authorization.to_owned()).await {
        close_expired(socket).await;
        return false;
    }
    socket.state.lock().await.hello = Some((scope, authorization.to_owned()));
    if let Some(expiry) = expires_at(authorization) {
        let live: Weak<LiveSocket<W>> = Arc::downgrade(socket);
        let delay = expiry.saturating_sub(host.now_ms());
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            if let Some(socket) = live.upgrade() {
                close_expired(&socket).await;
            }
        });
    }
    true
}

enum Selection<'a> {
    One(&'a str),
    Changed(&'a Changes),
}

async fn close_expired<W: WsTransport>(socket: &LiveSocket<W>) {
    socket
        .ws
        .close(Some(4401), Some("token expired".to_owned()))
        .await;
}

async fn evaluate<W: WsTransport, H: LiveHost<W>>(
    host: &Arc<H>,
    socket: &LiveSocket<W>,
    selection: &Selection<'_>,
    batch: &Arc<LiveBatch>,
) -> bool {
    let mut state = socket.state.lock().await;
    let Attachment { hello, subs } = &mut *state;
    let Some((_, authorization)) = hello.as_ref() else {
        return true;
    };
    if expired(Some(authorization), host.now_ms()) {
        close_expired(socket).await;
        return false;
    }
    for (id, sub) in subs.iter_mut() {
        if !sub.matches(id, selection) {
            continue;
        }
        let call = LiveCall {
            path: sub.pathname.clone(),
            query: sub.query.clone(),
            authorization: authorization.clone(),
            now_ms: host.now_ms(),
        };
        let Ok(reply) = host.live_read(call, Arc::clone(batch)).await else {
            socket
                .ws
                .close(Some(1011), Some("the cell is unavailable".to_owned()))
                .await;
            return false;
        };
        let Some(reply) = reply
            .filter(|reply| reply.status != 401 && !expired(Some(authorization), host.now_ms()))
        else {
            close_expired(socket).await;
            return false;
        };
        let value = digest(reply.status, &reply.body);
        if sub.digest == value {
            continue;
        }
        sub.digest.clone_from(&value);
        send_msg(
            &socket.ws,
            &LiveServerMessage::snapshot(id, reply.status, &value, reply.body.clone()),
        );
    }
    true
}

/// Drain and coalesce committed dependency changes across all open live sockets.
pub async fn publish<W: WsTransport, H: LiveHost<W>>(host: &Arc<H>) {
    struct PublishGuard<'a, W: WsTransport>(&'a LiveSockets<W>);
    impl<W: WsTransport> Drop for PublishGuard<'_, W> {
        fn drop(&mut self) {
            self.0.publishing.store(false, Ordering::SeqCst);
        }
    }

    let sockets = host.sockets();
    sockets.dirty.store(true, Ordering::SeqCst);
    loop {
        if sockets
            .publishing
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let guard = PublishGuard(sockets);
        while sockets.dirty.swap(false, Ordering::SeqCst) {
            let Ok(changes) = host.live_changes().await else {
                break;
            };
            if changes.is_empty() {
                continue;
            }
            let batch = Arc::default();
            for socket in sockets.all() {
                if !evaluate(host, &socket, &Selection::Changed(&changes), &batch).await {
                    sockets.remove(socket.id);
                }
            }
        }
        drop(guard);
        if !sockets.dirty.load(Ordering::SeqCst) {
            return;
        }
    }
}
