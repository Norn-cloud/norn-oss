//! Live reads over one WebSocket per client (UI-LIVE-1, protocol
//! `norn.live.v1`): the native port of `apps/norn-cell-do/subscribe.mjs`.
//!
//! A subscription names a GET route of this cell. The cell answers it the way
//! it answers that GET, as the subscriber, after a commit that changes one
//! of the route's inputs; only a changed answer is sent. A token the cell no longer admits ends the socket (4401).
//!
//! The router ([`crate::router`]) accepts the client's socket and opens one
//! to this actor through the engine's gateway. Its first frame is the
//! router's `norn.hello`, carrying the caller's `Authorization` and the scope
//! (a gateway socket carries no request headers of its own); every later
//! frame is the client's. Sockets do not hibernate: an open socket keeps the
//! actor awake.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use norn_api::live::{
    Dependency, LiveBatch, LiveRefusal, LiveServerMessage, expired, expires_at, object_dependency,
};
use norn_api::scope::CellScope;
use rivetkit::{Ctx, WebSocket, WsMessage};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::sync::{Mutex, mpsc};

use crate::actor::{CellActor, now_ms, scope_of};
use crate::core::Call;
pub(crate) mod changes;
use changes::Changes;

/// The subprotocol a client asks for.
pub const PROTOCOL: &str = norn_api::live::PROTOCOL;
/// Subscriptions per socket.
pub const MAX_SUBSCRIPTIONS: usize = norn_api::live::MAX_SUBSCRIPTIONS;
/// Sockets per cell actor.
pub const MAX_SOCKETS: usize = 256;
const MAX_MESSAGE: usize = norn_api::live::MAX_MESSAGE;
/// Maximum size of the router's initial `norn.hello` frame, in bytes.
const MAX_HELLO_MESSAGE: usize = 16_384;
/// Maximum inbound frames buffered per live socket before shedding slow readers.
const MAX_QUEUED_FRAMES: usize = 64;
/// The router's first frame.
pub const HELLO: &str = "norn.hello";

struct Sub {
    pathname: String,
    query: String,
    digest: String,
    dependencies: Vec<Dependency>,
}

#[derive(Default)]
struct Attachment {
    hello: Option<(CellScope, String)>,
    subs: BTreeMap<String, Sub>,
}

struct LiveSocket {
    ws: WebSocket,
    state: Mutex<Attachment>,
    id: u64,
}

/// The live sockets of one actor.
#[derive(Default)]
pub struct Sockets {
    open: std::sync::Mutex<Vec<Arc<LiveSocket>>>,
    next: AtomicU64,
    publishing: AtomicBool,
    dirty: AtomicBool,
    generation: Arc<AtomicU64>,
}

impl Sockets {
    /// Whether no socket is open.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.open.lock().map_or(true, |open| open.is_empty())
    }

    pub(crate) fn generation(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.generation)
    }

    fn all(&self) -> Vec<Arc<LiveSocket>> {
        self.open.lock().map_or_default(|open| open.clone())
    }

    fn remove(&self, id: u64) {
        if let Ok(mut open) = self.open.lock() {
            let had_sockets = !open.is_empty();
            open.retain(|socket| socket.id != id);
            if had_sockets && open.is_empty() {
                self.generation.fetch_add(1, Ordering::AcqRel);
            }
        }
    }
}

fn send(ws: &WebSocket, message: &LiveServerMessage) {
    if let Ok(text) = message.to_text() {
        ws.send(WsMessage::Text(text));
    }
}

fn digest(status: u16, body: &str) -> String {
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

/// A path a subscription may name: one of this cell's GET routes, never the
/// live route itself.
fn subscribable(path: &str) -> Option<(String, String)> {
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

fn dependencies(path: &str, query: &str) -> Vec<Dependency> {
    if let Some(dependency) = object_dependency(path) {
        let mut dependencies = vec![dependency];
        if norn_api::live::has_cursor(query) {
            dependencies.push(Dependency::View);
        }
        return dependencies;
    }
    if path == "/v1/actions" {
        let mut dependencies = vec![Dependency::Policy];
        if let Some(dependency) = action_catalog_dependency(query) {
            dependencies.push(dependency);
        }
        return dependencies;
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
        match decode_query_component(name).as_str() {
            "objectKind" => object_kind = Some(decode_query_component(value)),
            "objectId" => object_id = Some(decode_query_component(value)),
            _ => {}
        }
    }
    let object_type = object_kind.filter(|kind| !kind.is_empty())?;
    let key = object_id.filter(|id| !id.is_empty());
    Some(Dependency::Object { object_type, key })
}

fn decode_query_component(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'+' {
            out.push(b' ');
            index = index.saturating_add(1);
        } else if byte == b'%'
            && let Some(hi) = bytes
                .get(index.saturating_add(1))
                .copied()
                .and_then(hex_nibble)
            && let Some(lo) = bytes
                .get(index.saturating_add(2))
                .copied()
                .and_then(hex_nibble)
        {
            out.push(hi.wrapping_shl(4) | lo);
            index = index.saturating_add(3);
        } else {
            out.push(byte);
            index = index.saturating_add(1);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte.wrapping_sub(b'0')),
        b'a'..=b'f' => Some(byte.wrapping_sub(b'a').wrapping_add(10)),
        b'A'..=b'F' => Some(byte.wrapping_sub(b'A').wrapping_add(10)),
        _ => None,
    }
}

/// Accept one socket from the router.
pub fn accept(actor: Arc<CellActor>, ctx: Ctx<CellActor>, ws: &WebSocket) {
    let sockets = actor.sockets();
    let id = sockets
        .next
        .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    let socket = Arc::new(LiveSocket {
        ws: ws.clone(),
        state: Mutex::new(Attachment::default()),
        id,
    });
    let full = match sockets.open.lock() {
        Ok(mut open) if open.len() < MAX_SOCKETS => {
            if open.is_empty() {
                sockets.generation.fetch_add(1, Ordering::AcqRel);
            }
            open.push(Arc::clone(&socket));
            false
        }
        Ok(_) | Err(_) => true,
    };
    if full {
        let ws = ws.clone();
        tokio::spawn(async move {
            ws.close(Some(1013), Some("too many live readers".to_owned()))
                .await;
        });
        return;
    }
    let (frames, mut queue) = mpsc::channel::<WsMessage>(MAX_QUEUED_FRAMES);
    let weak_socket = Arc::downgrade(&socket);
    let overflowed = AtomicBool::new(false);
    ws.configure_message_event_callback(Some(Arc::new(move |message, _index| {
        if let Err(mpsc::error::TrySendError::Full(_)) = frames.try_send(message)
            && !overflowed.swap(true, Ordering::AcqRel)
            && let Some(live) = weak_socket.upgrade()
        {
            tokio::spawn(async move {
                live.ws
                    .close(Some(1008), Some("live reader overwhelmed".to_owned()))
                    .await;
            });
        }
        Ok(())
    })));
    let closing: Weak<CellActor> = Arc::downgrade(&actor);
    ws.configure_close_event_callback(Some(Arc::new(move |_code, _reason, _clean| {
        if let Some(actor) = closing.upgrade() {
            actor.sockets().remove(id);
        }
        Box::pin(async { Ok::<(), anyhow::Error>(()) })
    })));
    tokio::spawn(async move {
        while let Some(message) = queue.recv().await {
            if !handle(&actor, &ctx, &socket, message).await {
                break;
            }
        }
        actor.sockets().remove(socket.id);
    });
}

/// One frame; whether the socket stays open.
async fn handle(
    actor: &Arc<CellActor>,
    ctx: &Ctx<CellActor>,
    socket: &Arc<LiveSocket>,
    message: WsMessage,
) -> bool {
    let WsMessage::Text(raw) = message else {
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
        return greet(actor, ctx, socket, &parsed).await;
    };
    if actor.ready(ctx, &scope).await.is_err() {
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
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        })
        .map(str::to_owned);
    let Some(id) = id else {
        send(&socket.ws, &LiveRefusal::InvalidId.frame(None));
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
                send(&socket.ws, &LiveRefusal::NotSubscribable.frame(Some(&id)));
                return true;
            };
            {
                let mut state = socket.state.lock().await;
                if !state.subs.contains_key(&id) && state.subs.len() >= MAX_SUBSCRIPTIONS {
                    send(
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
            evaluate(actor, socket, Selection::One(&id), &Arc::default()).await
        }
        Some(_) | None => {
            send(&socket.ws, &LiveRefusal::UnknownMessage.frame(Some(&id)));
            true
        }
    }
}

/// The router's first frame: the caller's authorization and the scope.
async fn greet(
    actor: &Arc<CellActor>,
    ctx: &Ctx<CellActor>,
    socket: &Arc<LiveSocket>,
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
    if crate::actor::scope_refused(ctx, &scope, actor.config().conformance)
        || actor.ready(ctx, &scope).await.is_err()
    {
        socket
            .ws
            .close(Some(1011), Some("the cell is unavailable".to_owned()))
            .await;
        return false;
    }
    if !actor.live_valid(authorization.to_owned()).await {
        close_expired(socket).await;
        return false;
    }
    socket.state.lock().await.hello = Some((scope, authorization.to_owned()));
    if let Some(expiry) = expires_at(authorization) {
        let live = Arc::downgrade(socket);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(
                expiry.saturating_sub(now_ms()),
            ))
            .await;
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

async fn close_expired(socket: &LiveSocket) {
    socket
        .ws
        .close(Some(4401), Some("token expired".to_owned()))
        .await;
}

/// Evaluate just the new subscription or the dependencies affected by a
/// committed change. Each candidate resolves its own signed authorization.
async fn evaluate(
    actor: &Arc<CellActor>,
    socket: &LiveSocket,
    selection: Selection<'_>,
    batch: &Arc<LiveBatch>,
) -> bool {
    let mut state = socket.state.lock().await;
    let Attachment { hello, subs } = &mut *state;
    let Some((_, authorization)) = hello.as_ref() else {
        return true;
    };
    if expired(Some(authorization), now_ms()) {
        close_expired(socket).await;
        return false;
    }
    for (id, sub) in subs.iter_mut() {
        let selected = match selection {
            Selection::One(only) => only == id,
            Selection::Changed(changes) => sub
                .dependencies
                .iter()
                .any(|dependency| changes.intersects(dependency)),
        };
        if !selected {
            continue;
        }
        let call = Call {
            method: "GET".to_owned(),
            path: sub.pathname.clone(),
            query: sub.query.clone(),
            authorization: Some(authorization.clone()),
            now_ms: now_ms(),
            body: None,
        };
        let Ok(reply) = actor.live_read(call, Arc::clone(batch)).await else {
            socket
                .ws
                .close(Some(1011), Some("the cell is unavailable".to_owned()))
                .await;
            return false;
        };
        let Some(reply) =
            reply.filter(|reply| reply.status != 401 && !expired(Some(authorization), now_ms()))
        else {
            close_expired(socket).await;
            return false;
        };
        let value = digest(reply.status, &reply.body);
        if sub.digest == value {
            continue;
        }
        sub.digest.clone_from(&value);
        send(
            &socket.ws,
            &LiveServerMessage::snapshot(id, reply.status, &value, reply.body.clone()),
        );
    }
    true
}

/// Drain and coalesce the committed dependency changes of this actor.
pub async fn publish(actor: &Arc<CellActor>) {
    struct PublishGuard<'a>(&'a Sockets);
    impl Drop for PublishGuard<'_> {
        fn drop(&mut self) {
            self.0.publishing.store(false, Ordering::SeqCst);
        }
    }

    let sockets = actor.sockets();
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
            let Ok(changes) = actor.live_changes().await else {
                break;
            };
            if changes.is_empty() {
                continue;
            }
            let batch = Arc::default();
            for socket in sockets.all() {
                if !evaluate(actor, &socket, Selection::Changed(&changes), &batch).await {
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
