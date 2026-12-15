//! The 4-primitive [`ActorRuntime`] trait and its composable per-primitive seams.
//!
//! Every host adapter (native bare metal, Rivet, Cloudflare Durable Objects /
//! Open Orange, Turso/LibSQL) implements only these four runtime-specific
//! primitives:
//! 1. [`ActorSql`] / [`norn_cell::engine::SqlEngine`] — per-actor `SQLite`
//! 2. [`ActorDispatcher`] — actor placement & keyed HTTP/WS dispatch
//! 3. [`AlarmTrigger`] — durable alarm arming/disarming
//! 4. [`WsTransport`] & [`WsDuplex`] — WebSocket frame transport

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use bytes::Bytes;
use futures::Stream;
use http::{HeaderMap, Method, StatusCode};
use norn_cell::engine::{SqlEngine, SqlValue};
use tokio::sync::{Mutex, mpsc};

/// Injected wall-clock source returning Unix milliseconds (avoids ambient clock reads).
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// Keyed address of one actor instance (`(actor, key)`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActorTarget {
    /// Registered actor type name (e.g. `"cell"`, `"session"`).
    pub actor: String,
    /// Stable routing key (e.g. `"{org}/{env}"` or `"session/{kind}/{org}/{env}/{res}"`).
    pub key: String,
}

impl ActorTarget {
    /// Construct a keyed actor target.
    #[must_use]
    pub fn new(actor: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            actor: actor.into(),
            key: key.into(),
        }
    }
}

/// Platform-neutral HTTP request forwarded to a keyed actor.
#[derive(Debug, Clone)]
pub struct ActorRequest {
    /// HTTP method.
    pub method: Method,
    /// Request path and optional query string (`/v1/...?...`).
    pub path_and_query: String,
    /// Forwarded request headers.
    pub headers: HeaderMap,
    /// Optional buffered request body.
    pub body: Option<Bytes>,
}

/// Boxed byte stream returned by a streaming actor HTTP response (e.g. OLAP export).
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send>>;

/// Body returned by a keyed actor HTTP response.
pub enum ActorBody {
    /// Complete in-memory response body.
    Buffered(Bytes),
    /// Streamed response body.
    Stream(ByteStream),
}

impl std::fmt::Debug for ActorBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Buffered(bytes) => f.debug_tuple("Buffered").field(&bytes.len()).finish(),
            Self::Stream(_) => f.write_str("Stream(..)"),
        }
    }
}

impl ActorBody {
    /// Collect the body up to `limit` bytes, returning `None` if it exceeds `limit`
    /// or the stream errors.
    pub async fn collect_bounded(self, limit: usize) -> Option<Vec<u8>> {
        use futures::StreamExt as _;
        match self {
            Self::Buffered(bytes) => (bytes.len() <= limit).then(|| bytes.to_vec()),
            Self::Stream(mut stream) => {
                let mut out = Vec::new();
                while let Some(chunk) = stream.next().await {
                    let chunk = chunk.ok()?;
                    if out.len().saturating_add(chunk.len()) > limit {
                        return None;
                    }
                    out.extend_from_slice(&chunk);
                }
                Some(out)
            }
        }
    }
}

/// Platform-neutral HTTP response returned by a keyed actor.
#[derive(Debug)]
pub struct ActorResponse {
    /// HTTP status code.
    pub status: StatusCode,
    /// Response headers.
    pub headers: HeaderMap,
    /// Response payload.
    pub body: ActorBody,
}

impl ActorResponse {
    /// Construct a buffered JSON response.
    #[must_use]
    pub fn json(status: StatusCode, body: impl Into<Bytes>) -> Self {
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("application/json"),
        );
        Self {
            status,
            headers,
            body: ActorBody::Buffered(body.into()),
        }
    }
}

/// Primitive 1 (async surface): per-actor `SQLite` execution over [`SqlValue`].
///
/// Used by portable host services ([`crate::alarm::DurableAlarm`],
/// [`crate::session::store`]) so they run identically over Rivet's async
/// `SqliteDb`, native [`norn_cell::engine::NativeEngine`], Cloudflare DO
/// `storage.sql`, or Turso/LibSQL.
#[async_trait]
pub trait ActorSql: Send + Sync {
    /// Execute a multi-statement SQL script without parameters.
    async fn exec_batch(&self, sql: &str) -> Result<()>;

    /// Execute a read query and return all rows.
    async fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>>;

    /// Execute a statement (including `INSERT ... RETURNING`) and return any rows.
    async fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>>;
}

/// Primitive 2: actor placement and keyed HTTP / WebSocket dispatch.
#[async_trait]
pub trait ActorDispatcher: Send + Sync {
    /// Route an HTTP request to the actor identified by `target`.
    async fn dispatch(&self, target: ActorTarget, req: ActorRequest) -> Result<ActorResponse>;

    /// Open a bidirectional WebSocket link to `target` at `path`.
    async fn open_ws(&self, target: ActorTarget, path: &str) -> Result<Box<dyn WsDuplex>>;
}

#[async_trait]
impl<D: ActorDispatcher + ?Sized> ActorDispatcher for Arc<D> {
    async fn dispatch(&self, target: ActorTarget, req: ActorRequest) -> Result<ActorResponse> {
        (**self).dispatch(target, req).await
    }

    async fn open_ws(&self, target: ActorTarget, path: &str) -> Result<Box<dyn WsDuplex>> {
        (**self).open_ws(target, path).await
    }
}

/// Primitive 3: durable platform trigger behind [`crate::alarm::DurableAlarm`].
///
/// `DurableAlarm` owns the durable `_norn_host_alarm` row, generation fencing,
/// and retry backoff; the host only supplies `arm(at_ms)` and `disarm()`.
#[async_trait]
pub trait AlarmTrigger: Send + Sync {
    /// Arm a one-shot platform wake trigger at Unix millisecond timestamp `at_ms`.
    async fn arm(&self, at_ms: i64) -> Result<()>;

    /// Cancel any pending wake trigger for this actor.
    async fn disarm(&self) -> Result<()>;
}

/// A portable WebSocket frame exchanged across [`WsTransport`] and [`WsDuplex`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsFrame {
    /// UTF-8 text frame.
    Text(String),
    /// Binary frame.
    Binary(Vec<u8>),
    /// Close handshake frame.
    Close {
        /// Optional RFC 6455 close status code.
        code: Option<u16>,
        /// Optional UTF-8 close reason.
        reason: Option<String>,
    },
}

/// Primitive 4 (actor side): cloneable WebSocket handle used by `live` and `session`.
pub trait WsTransport: Clone + Send + Sync + 'static {
    /// Queue a UTF-8 text frame for delivery to the peer.
    fn send_text(&self, text: String);

    /// Initiate a WebSocket close handshake with optional `code` and `reason`.
    fn close(
        &self,
        code: Option<u16>,
        reason: Option<String>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

/// Primitive 4 (router side): full-duplex WebSocket connection bridged by [`crate::router::HostRouter`].
#[async_trait]
pub trait WsDuplex: Send {
    /// Send a frame to the upstream actor socket.
    async fn send(&mut self, frame: WsFrame) -> Result<()>;

    /// Receive the next frame from the upstream actor socket, or `None` on EOF.
    async fn recv(&mut self) -> Option<WsFrame>;

    /// Close the upstream socket.
    async fn close(&mut self);
}

/// The unified 4-primitive portable actor runtime trait.
///
/// Implementing these four primitives allows Norn Cells, live subscriptions,
/// universal `SessionActors`, durable alarms, and the public HTTP/WS router to
/// run unchanged on any compute and `SQLite` substrate.
#[async_trait]
pub trait ActorRuntime: Send + Sync + 'static {
    /// Primitive 1: per-actor synchronous [`SqlEngine`] backend.
    type Sql: SqlEngine;
    /// Primitive 4: per-connection actor-side [`WsTransport`].
    type Ws: WsTransport;

    /// Primitive 1: open or obtain a per-actor `SqlEngine` for `(actor, key)`.
    async fn open_sql(&self, actor: &str, key: &str) -> Result<Self::Sql>;

    /// Primitive 2: route a keyed HTTP request to the owning actor.
    async fn dispatch(&self, target: ActorTarget, req: ActorRequest) -> Result<ActorResponse>;

    /// Primitive 3: arm (or clear when `at_ms` is `None`) the durable alarm
    /// trigger for `target` at Unix millisecond timestamp `at_ms`.
    async fn set_alarm(&self, target: &ActorTarget, at_ms: Option<i64>) -> Result<()>;

    /// Primitive 4: open a WebSocket connection bridged to `target` at `path`.
    async fn open_websocket(&self, target: ActorTarget, path: &str) -> Result<Box<dyn WsDuplex>>;
}

/// Bounded in-memory [`WsTransport`] backed by a `tokio::sync::mpsc` channel.
#[derive(Debug, Clone)]
pub struct ChannelWs {
    outbound: mpsc::Sender<WsFrame>,
}

impl ChannelWs {
    /// Create a connected `(actor_side, client_side)` in-memory WebSocket pair
    /// with per-direction channel `capacity`.
    #[must_use]
    pub fn pair(capacity: usize) -> (Self, mpsc::Receiver<WsFrame>, ChannelWsPair) {
        let (to_client, from_actor) = mpsc::channel(capacity);
        let (to_actor, from_client) = mpsc::channel(capacity);
        let actor_ws = Self {
            outbound: to_client,
        };
        let client_duplex = ChannelWsPair {
            outbound: to_actor,
            inbound: Mutex::new(from_actor),
        };
        (actor_ws, from_client, client_duplex)
    }
}

impl WsTransport for ChannelWs {
    fn send_text(&self, text: String) {
        let _ignored = self.outbound.try_send(WsFrame::Text(text));
    }

    fn close(
        &self,
        code: Option<u16>,
        reason: Option<String>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            let _ignored = self.outbound.send(WsFrame::Close { code, reason }).await;
        })
    }
}

/// Client/router end of an in-memory [`ChannelWs`] pair implementing [`WsDuplex`].
#[derive(Debug)]
pub struct ChannelWsPair {
    outbound: mpsc::Sender<WsFrame>,
    inbound: Mutex<mpsc::Receiver<WsFrame>>,
}

#[async_trait]
impl WsDuplex for ChannelWsPair {
    async fn send(&mut self, frame: WsFrame) -> Result<()> {
        self.outbound
            .send(frame)
            .await
            .map_err(|_closed| anyhow::anyhow!("actor websocket closed"))
    }

    async fn recv(&mut self) -> Option<WsFrame> {
        self.inbound.lock().await.recv().await
    }

    async fn close(&mut self) {
        let _ignored = self
            .outbound
            .send(WsFrame::Close {
                code: Some(1000),
                reason: None,
            })
            .await;
    }
}
