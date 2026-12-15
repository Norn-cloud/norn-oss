//! Thin Rivet WebSocket adapter over [`norn_host::live`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use async_trait::async_trait;
use norn_api::live::{LiveBatch, LiveReply};
use norn_api::scope::CellScope;
pub use norn_host::live::{HELLO, MAX_SOCKETS, MAX_SUBSCRIPTIONS, PROTOCOL, changes};
use norn_host::live::{LiveCall, LiveHost, LiveSockets, MAX_QUEUED_FRAMES};
use rivetkit::{Ctx, WebSocket, WsMessage};
use tokio::sync::mpsc;

use crate::actor::{CellActor, now_ms};
use crate::core::Call;
use crate::runtime_adapter::{RivetWs, ws_message_to_frame};

/// Live sockets registry for one Rivet `CellActor`.
pub type Sockets = LiveSockets<RivetWs>;

struct RivetLiveHost {
    actor: Arc<CellActor>,
    ctx: Option<Ctx<CellActor>>,
}

#[async_trait]
impl LiveHost<RivetWs> for RivetLiveHost {
    fn sockets(&self) -> &LiveSockets<RivetWs> {
        self.actor.sockets()
    }

    fn now_ms(&self) -> u64 {
        now_ms()
    }

    fn scope_refused(&self, scope: &CellScope) -> bool {
        self.ctx.as_ref().is_none_or(|ctx| {
            crate::actor::scope_refused(ctx, scope, self.actor.config().conformance)
        })
    }

    async fn ready(&self, scope: &CellScope) -> anyhow::Result<()> {
        let Some(ctx) = &self.ctx else {
            anyhow::bail!("missing actor context");
        };
        self.actor.ready(ctx, scope).await
    }

    async fn live_valid(&self, authorization: String) -> bool {
        self.actor.live_valid(authorization).await
    }

    async fn live_read(
        &self,
        call: LiveCall,
        batch: Arc<LiveBatch>,
    ) -> Result<Option<Arc<LiveReply>>, ()> {
        self.actor
            .live_read(
                Call {
                    method: "GET".to_owned(),
                    path: call.path,
                    query: call.query,
                    authorization: Some(call.authorization),
                    now_ms: call.now_ms,
                    body: None,
                },
                batch,
            )
            .await
            .map_err(|_gone| ())
    }

    async fn live_changes(&self) -> Result<changes::Changes, ()> {
        self.actor.live_changes().await.map_err(|_gone| ())
    }
}

/// Accept one live WebSocket from the router on `actor`.
pub fn accept(actor: Arc<CellActor>, ctx: Ctx<CellActor>, ws: &WebSocket) {
    let Some(socket) = actor.sockets().register(RivetWs(ws.clone())) else {
        let ws = ws.clone();
        tokio::spawn(async move {
            ws.close(Some(1013), Some("too many live readers".to_owned()))
                .await;
        });
        return;
    };
    let id = socket.id();
    let (frames, mut queue) = mpsc::channel::<WsMessage>(MAX_QUEUED_FRAMES);
    let weak_socket = Arc::downgrade(&socket);
    let overflowed = AtomicBool::new(false);
    ws.configure_message_event_callback(Some(Arc::new(move |message, _index| {
        if let Err(mpsc::error::TrySendError::Full(_)) = frames.try_send(message)
            && !overflowed.swap(true, Ordering::AcqRel)
            && let Some(live) = weak_socket.upgrade()
        {
            tokio::spawn(async move {
                live.transport()
                    .0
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
    let host = Arc::new(RivetLiveHost {
        actor: Arc::clone(&actor),
        ctx: Some(ctx),
    });
    tokio::spawn(async move {
        while let Some(message) = queue.recv().await {
            if !norn_host::live::handle_frame(&host, &socket, ws_message_to_frame(message)).await {
                break;
            }
        }
        actor.sockets().remove(id);
    });
}

/// Drain and coalesce committed dependency changes of `actor`.
pub async fn publish(actor: &Arc<CellActor>) {
    let host = Arc::new(RivetLiveHost {
        actor: Arc::clone(actor),
        ctx: None,
    });
    norn_host::live::publish(&host).await;
}
