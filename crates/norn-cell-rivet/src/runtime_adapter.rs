//! Thin `RivetKit` implementation of [`norn_host`]'s 4-primitive
//! [`ActorRuntime`](norn_host::ActorRuntime) seam:
//!
//! 1. [`RivetSql`] + [`crate::engine::RivetEngine`] (`ActorSql` / `SqlEngine`)
//! 2. [`RivetDispatcher`] (`ActorDispatcher` over `rivetkit::client::Client`)
//! 3. [`RivetAlarmTrigger`] (`AlarmTrigger` over `Ctx::schedule`)
//! 4. [`RivetWs`] (`WsTransport` over `rivetkit::WebSocket`) and
//!    [`RivetWsDuplex`] (`WsDuplex` over `rivetkit` gateway WebSocket)

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use async_trait::async_trait;
use futures::{SinkExt as _, StreamExt as _};
use norn_cell::engine::SqlValue;
use norn_host::alarm::WAKE_ACTION;
use norn_host::runtime::{
    ActorBody, ActorDispatcher, ActorRequest, ActorResponse, ActorRuntime, ActorSql, ActorTarget,
    AlarmTrigger, Clock, WsDuplex, WsFrame, WsTransport,
};
use rivetkit::client::{Client, GetOrCreateOptions};
use rivetkit::{Actor, BindParam, ColumnValue, Ctx, SqliteDb, WebSocket, WsMessage};
use tokio_tungstenite::tungstenite::Message as UpstreamMessage;

use crate::engine::RivetEngine;

/// Shared wall-clock adapter passing `crate::actor::now_ms` into `norn-host`.
#[must_use]
pub fn host_clock() -> Clock {
    Arc::new(crate::actor::now_ms)
}

/// Encode a portable [`SqlValue`] into Rivet's [`BindParam`].
#[must_use]
pub fn encode_sql_value(value: &SqlValue) -> BindParam {
    match value {
        SqlValue::Null => BindParam::Null,
        SqlValue::Integer(v) => BindParam::Integer(*v),
        SqlValue::Real(v) => BindParam::Float(*v),
        SqlValue::Text(v) => BindParam::Text(v.clone()),
        SqlValue::Blob(v) => BindParam::Blob(v.clone()),
    }
}

/// Decode Rivet's [`ColumnValue`] into a portable [`SqlValue`].
#[must_use]
pub fn decode_column_value(value: ColumnValue) -> SqlValue {
    match value {
        ColumnValue::Null => SqlValue::Null,
        ColumnValue::Integer(v) => SqlValue::Integer(v),
        ColumnValue::Float(v) => SqlValue::Real(v),
        ColumnValue::Text(v) => SqlValue::Text(v),
        ColumnValue::Blob(v) => SqlValue::Blob(v),
    }
}

/// Primitive 1 adapter: wraps `&rivetkit::SqliteDb` as [`ActorSql`].
#[derive(Clone, Copy)]
pub struct RivetSql<'a>(pub &'a SqliteDb);

impl std::fmt::Debug for RivetSql<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RivetSql").finish_non_exhaustive()
    }
}

#[async_trait]
impl ActorSql for RivetSql<'_> {
    async fn exec_batch(&self, sql: &str) -> Result<()> {
        self.0.exec(sql).await.map(|_| ())
    }

    async fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>> {
        let bindings = (!params.is_empty()).then(|| params.iter().map(encode_sql_value).collect());
        let result = self.0.query(sql, bindings).await?;
        Ok(result
            .rows
            .into_iter()
            .map(|row| row.into_iter().map(decode_column_value).collect())
            .collect())
    }

    async fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>> {
        let bindings = (!params.is_empty()).then(|| params.iter().map(encode_sql_value).collect());
        let result = self.0.execute(sql, bindings).await?;
        Ok(result
            .rows
            .into_iter()
            .map(|row| row.into_iter().map(decode_column_value).collect())
            .collect())
    }
}

/// Primitive 2 adapter: wraps `rivetkit::client::Client` as [`ActorDispatcher`].
#[derive(Clone)]
pub struct RivetDispatcher {
    client: Client,
}

impl std::fmt::Debug for RivetDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RivetDispatcher").finish_non_exhaustive()
    }
}

impl RivetDispatcher {
    /// Wrap a `RivetKit` gateway client.
    #[must_use]
    pub const fn new(client: Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl ActorDispatcher for RivetDispatcher {
    async fn dispatch(&self, target: ActorTarget, req: ActorRequest) -> Result<ActorResponse> {
        let handle = self.client.get_or_create(
            &target.actor,
            vec![target.key],
            GetOrCreateOptions::default(),
        )?;
        let answered = handle
            .fetch(&req.path_and_query, req.method, req.headers, req.body)
            .await?;
        let status = answered.status();
        let headers = answered.headers().clone();
        let stream = answered
            .bytes_stream()
            .map(|chunk| chunk.map_err(std::io::Error::other));
        Ok(ActorResponse {
            status,
            headers,
            body: ActorBody::Stream(Box::pin(stream)),
        })
    }

    async fn open_ws(&self, target: ActorTarget, path: &str) -> Result<Box<dyn WsDuplex>> {
        let handle = self.client.get_or_create(
            &target.actor,
            vec![target.key],
            GetOrCreateOptions::default(),
        )?;
        let upstream = handle.web_socket(path, None).await?;
        Ok(Box::new(RivetWsDuplex { upstream }))
    }
}

/// Primitive 3 adapter: wraps `&rivetkit::Ctx<A>` scheduling as [`AlarmTrigger`].
pub struct RivetAlarmTrigger<'a, A: Actor>(pub &'a Ctx<A>);

impl<A: Actor> std::fmt::Debug for RivetAlarmTrigger<'_, A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RivetAlarmTrigger").finish_non_exhaustive()
    }
}

#[async_trait]
impl<A: Actor> AlarmTrigger for RivetAlarmTrigger<'_, A> {
    async fn arm(&self, at_ms: i64) -> Result<()> {
        let id = self
            .0
            .schedule()
            .at(at_ms, WAKE_ACTION, &[])
            .await
            .context("arm the alarm trigger")?;
        disarm_except(self.0, Some(&id)).await
    }

    async fn disarm(&self) -> Result<()> {
        disarm_except(self.0, None).await
    }
}

async fn disarm_except<A: Actor>(ctx: &Ctx<A>, keep: Option<&str>) -> Result<()> {
    for event in ctx.schedule().list().await? {
        if event.action == WAKE_ACTION && Some(event.id.as_str()) != keep {
            ctx.schedule().cancel(&event.id).await?;
        }
    }
    Ok(())
}

/// Primitive 4 (actor side) adapter: wraps `rivetkit::WebSocket` as [`WsTransport`].
#[derive(Clone)]
pub struct RivetWs(pub WebSocket);

impl std::fmt::Debug for RivetWs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RivetWs").finish_non_exhaustive()
    }
}

impl WsTransport for RivetWs {
    fn send_text(&self, text: String) {
        self.0.send(WsMessage::Text(text));
    }

    fn close(
        &self,
        code: Option<u16>,
        reason: Option<String>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            self.0.close(code, reason).await;
        })
    }
}

/// Convert a `rivetkit::WsMessage` into a portable [`WsFrame`].
#[must_use]
pub fn ws_message_to_frame(message: WsMessage) -> WsFrame {
    match message {
        WsMessage::Text(text) => WsFrame::Text(text),
        WsMessage::Binary(bytes) => WsFrame::Binary(bytes),
    }
}

/// Primitive 4 (router side) adapter: wraps a `RivetKit` gateway `WebSocket` as [`WsDuplex`].
pub struct RivetWsDuplex<S> {
    upstream: S,
}

#[async_trait]
impl<S, E> WsDuplex for RivetWsDuplex<S>
where
    S: futures::Stream<Item = std::result::Result<UpstreamMessage, E>>
        + futures::Sink<UpstreamMessage, Error = E>
        + Unpin
        + Send,
    E: std::error::Error + Send + Sync + 'static,
{
    async fn send(&mut self, frame: WsFrame) -> Result<()> {
        let msg = match frame {
            WsFrame::Text(text) => UpstreamMessage::text(text),
            WsFrame::Binary(bytes) => UpstreamMessage::binary(bytes),
            WsFrame::Close { .. } => {
                let _closed = self.upstream.close().await;
                return Ok(());
            }
        };
        self.upstream
            .send(msg)
            .await
            .context("send frame to Rivet gateway websocket")
    }

    async fn recv(&mut self) -> Option<WsFrame> {
        loop {
            match self.upstream.next().await {
                Some(Ok(UpstreamMessage::Text(text))) => {
                    return Some(WsFrame::Text(text.to_string()));
                }
                Some(Ok(UpstreamMessage::Binary(bytes))) => {
                    return Some(WsFrame::Binary(bytes.to_vec()));
                }
                Some(Ok(UpstreamMessage::Close(frame))) => {
                    let (code, reason) = frame.map_or((None, None), |f| {
                        (Some(u16::from(f.code)), Some(f.reason.to_string()))
                    });
                    return Some(WsFrame::Close { code, reason });
                }
                Some(Ok(
                    UpstreamMessage::Ping(_) | UpstreamMessage::Pong(_) | UpstreamMessage::Frame(_),
                )) => {}
                Some(Err(_)) | None => return None,
            }
        }
    }

    async fn close(&mut self) {
        let _closed = self.upstream.close().await;
    }
}

/// Unified [`ActorRuntime`] implementation binding `RivetKit`'s 4 primitives.
#[derive(Clone)]
pub struct RivetActorRuntime {
    dispatcher: RivetDispatcher,
}

impl std::fmt::Debug for RivetActorRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RivetActorRuntime").finish_non_exhaustive()
    }
}

impl RivetActorRuntime {
    /// Construct a Rivet runtime over a gateway `client`.
    #[must_use]
    pub const fn new(client: Client) -> Self {
        Self {
            dispatcher: RivetDispatcher::new(client),
        }
    }
}

#[async_trait]
impl ActorRuntime for RivetActorRuntime {
    type Sql = RivetEngine;
    type Ws = RivetWs;

    async fn open_sql(&self, _actor: &str, _key: &str) -> Result<Self::Sql> {
        Err(anyhow!(
            "Rivet supplies per-actor SqliteDb exclusively inside actor callbacks via Ctx::sql()"
        ))
    }

    async fn dispatch(&self, target: ActorTarget, req: ActorRequest) -> Result<ActorResponse> {
        self.dispatcher.dispatch(target, req).await
    }

    async fn set_alarm(&self, _target: &ActorTarget, _at_ms: Option<i64>) -> Result<()> {
        Err(anyhow!(
            "Rivet schedules actor alarms inside actor callbacks via Ctx::schedule()"
        ))
    }

    async fn open_websocket(&self, target: ActorTarget, path: &str) -> Result<Box<dyn WsDuplex>> {
        self.dispatcher.open_ws(target, path).await
    }
}
