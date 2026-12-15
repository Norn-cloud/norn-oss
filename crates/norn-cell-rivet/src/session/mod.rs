//! Thin Rivet `SessionActor` shell over [`norn_host::session::SessionEngine`].

pub mod bridge;
pub mod capability;
pub use norn_host::http::SESSION_ACTOR;
pub use norn_host::session::{crdt, frame, presence, store};

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use norn_host::runtime::ActorBody;
use norn_host::session::frame::MAX_QUEUED_SESSION_FRAMES;
use norn_host::session::{SessionConfig, SessionEngine};
use rivetkit::action::Raw;
use rivetkit::{Actor, ActorHttpResponse, Ctx, Request, Response, WebSocket, WsMessage};
use tokio::sync::mpsc;

use crate::actor::json_response;
use crate::runtime_adapter::{RivetDispatcher, RivetSql, RivetWs, host_clock, ws_message_to_frame};
use crate::telemetry::build_sink;

/// Universal governed realtime Rivet actor (`session/{kind}/{orgId}/{envId}/{resourceKey}`).
#[derive(Debug)]
pub struct SessionActor {
    engine: Arc<SessionEngine<RivetWs>>,
}

fn actor_key_string(ctx: &Ctx<SessionActor>) -> String {
    match ctx.key().as_slice() {
        [rivetkit::ActorKeySegment::String(key)] => key.clone(),
        _ => String::new(),
    }
}

#[async_trait]
impl Actor for SessionActor {
    type Input = ();
    type Actions = ();
    type Events = ();
    type ConnParams = ();
    type Action = Raw;

    const CONCURRENT_HTTP_CALLBACKS: bool = true;

    async fn create(_ctx: &Ctx<Self>) -> Result<Self> {
        let config = crate::config::get();
        let http = crate::egress::outbound_client()?;
        let telemetry = build_sink(&config.telemetry, &http, config.conformance);
        let signer_config = Arc::clone(&config);
        let engine = Arc::new(SessionEngine::new(SessionConfig {
            signer: Arc::new(move || capability::signer_from_config(&signer_config)),
            telemetry,
            clock: host_clock(),
        }));
        Ok(Self { engine })
    }

    async fn on_start(self: Arc<Self>, ctx: Ctx<Self>) -> Result<()> {
        let raw_key = actor_key_string(&ctx);
        let _address = self
            .engine
            .ensure_hydrated(&RivetSql(ctx.sql()), &raw_key)
            .await?;
        Ok(())
    }

    async fn on_sleep(self: Arc<Self>, ctx: Ctx<Self>) -> Result<()> {
        self.engine.on_sleep(&RivetSql(ctx.sql())).await;
        Ok(())
    }

    async fn on_fetch_response(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        req: Request,
    ) -> Result<ActorHttpResponse> {
        let raw_key = actor_key_string(&ctx);
        let answered = self
            .engine
            .handle_http(
                &RivetSql(ctx.sql()),
                &raw_key,
                req.method(),
                req.uri().path(),
                req.headers(),
                req.body(),
            )
            .await;
        let bytes = match answered.body {
            ActorBody::Buffered(bytes) => bytes.to_vec(),
            ActorBody::Stream(stream) => ActorBody::Stream(stream)
                .collect_bounded(256 * 1024)
                .await
                .unwrap_or_default(),
        };
        let response: Response = json_response(answered.status.as_u16(), bytes);
        Ok(response.into())
    }

    async fn on_websocket(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        ws: WebSocket,
        _req: Request,
    ) -> Result<()> {
        let raw_key = actor_key_string(&ctx);
        let transport = RivetWs(ws.clone());
        let Some((address, id)) = self
            .engine
            .register_peer(&RivetSql(ctx.sql()), &raw_key, &transport)
            .await
        else {
            return Ok(());
        };
        let (tx, mut rx) = mpsc::channel::<WsMessage>(MAX_QUEUED_SESSION_FRAMES);
        let ws_overflow = ws.clone();
        ws.configure_message_event_callback(Some(Arc::new(move |message, _index| {
            if let Err(mpsc::error::TrySendError::Full(_)) = tx.try_send(message) {
                let ws_close = ws_overflow.clone();
                tokio::spawn(async move {
                    ws_close
                        .close(Some(1008), Some("session peer overwhelmed".to_owned()))
                        .await;
                });
            }
            Ok(())
        })));
        let engine_close = Arc::downgrade(&self.engine);
        let close_addr = address.clone();
        ws.configure_close_event_callback(Some(Arc::new(move |_code, _reason, _clean| {
            let engine = engine_close.upgrade();
            let addr = close_addr.clone();
            Box::pin(async move {
                if let Some(engine) = engine {
                    engine.disconnect_peer(id, &addr).await;
                }
                Ok::<(), anyhow::Error>(())
            })
        })));
        let engine = Arc::clone(&self.engine);
        tokio::spawn(async move {
            let dispatcher = ctx.client().ok().map(RivetDispatcher::new);
            let sql = RivetSql(ctx.sql());
            while let Some(message) = rx.recv().await {
                let disp_ref: Option<&dyn norn_host::ActorDispatcher> =
                    dispatcher.as_ref().map(|d| {
                        let trait_ref: &dyn norn_host::ActorDispatcher = d;
                        trait_ref
                    });
                if !engine
                    .handle_ws_frame(
                        &sql,
                        disp_ref,
                        &address,
                        id,
                        &transport,
                        ws_message_to_frame(message),
                    )
                    .await
                {
                    break;
                }
            }
            engine.disconnect_peer(id, &address).await;
        });
        Ok(())
    }
}
