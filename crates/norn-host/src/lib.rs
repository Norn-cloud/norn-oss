//! `norn-host`: portable 4-primitive [`ActorRuntime`] seam and generic host runtime.
//!
//! Lifts the actor runtime out of any single platform behind four minimal primitives
//! ([`runtime::ActorRuntime`]):
//!
//! 1. **Per-actor `SqlEngine` backend** ([`runtime::ActorRuntime::Sql`], [`runtime::ActorSql`]) —
//!    native `SQLite` ([`norn_cell::engine::NativeEngine`]), Rivet `sqlite-local`,
//!    Cloudflare Durable Objects / Open Orange `storage.sql`, or Turso/LibSQL.
//! 2. **Actor placement & keyed HTTP/WS dispatch** ([`runtime::ActorDispatcher`]) —
//!    in-process map on a single node, Rivet actor handle, DO stub / Open Orange, or
//!    Kubernetes/Fly consistent-hash forwarding.
//! 3. **Durable alarm scheduling** ([`runtime::AlarmTrigger`], [`alarm::DurableAlarm`]) —
//!    `tokio` timer + `SQLite` on bare metal, Rivet schedule, or DO `setAlarm`.
//! 4. **WebSocket transport** ([`runtime::WsTransport`], [`runtime::WsDuplex`]) —
//!    piping frames into the portable [`live`] and [`session`] state machines.
//!
//! ## Plugging in Other Platforms
//!
//! ### Bare Metal / Fly / Kubernetes ([`local::LocalActorRuntime`], `native` feature)
//! - Primitive 1: per-actor `SQLite` file via `NativeEngine::open` (or `open_in_memory`).
//! - Primitive 2: in-process `BTreeMap<(actor, key), Slot>` registry hosting both Cell
//!   and Session actors (extendable with consistent-hash HTTP forwarding across nodes).
//! - Primitive 3: `tokio::time::sleep_until` task backed by [`alarm::DurableAlarm`]'s
//!   `_norn_host_alarm` table so missed deadlines recover on process restart.
//! - Primitive 4: bounded in-memory [`runtime::ChannelWs`] pairs bridged directly to
//!   `axum` client `WebSockets` via [`router::HostRouter`].
//!
//! ### Rivet (`crates/norn-cell-rivet`)
//! - Primitive 1: `RivetEngine` (`SqlEngine` over `rivetkit::SqliteDb`) + `RivetSql` (`ActorSql`).
//! - Primitive 2: `rivetkit::client::Client::get_or_create` (`ActorDispatcher`).
//! - Primitive 3: `ctx.schedule().at(at_ms, WAKE_ACTION, &[])` (`AlarmTrigger`).
//! - Primitive 4: `rivetkit::WebSocket` (`WsTransport`) + gateway `tokio-tungstenite` (`WsDuplex`).
//!
//! ### Cloudflare Durable Objects / Open Orange
//! - Primitive 1: `ctx.storage.sql` wrapped as `SqlEngine` / `ActorSql` (synchronous
//!   `exec` inside `transactionSync`).
//! - Primitive 2: `env.CELL.get(env.CELL.idFromName(key)).fetch(req)` (`ActorDispatcher`).
//! - Primitive 3: `ctx.storage.setAlarm(at_ms)` / `deleteAlarm()` (`AlarmTrigger`).
//! - Primitive 4: Hibernatable WebSocket API (`ctx.acceptWebSocket(ws)`,
//!   `ws.send(text)`, `ws.close(code, reason)`) wrapped as `WsTransport`.
//!
//! ### Turso / `LibSQL`
//! - Primitive 1: per-tenant `libsql::Connection` wrapped in `SqlEngine` + `ActorSql`
//!   (using `sql::refuse_transaction_control` and `sql::mutated_table`).
//! - Primitive 2: consistent-hash router table forwarding `(actor, key)` over HTTP/2 or
//!   gRPC (`ActorDispatcher`).
//! - Primitive 3: `DurableAlarm` backed by `_norn_host_alarm` in `LibSQL` + process timer
//!   loop (`AlarmTrigger`).
//! - Primitive 4: `axum` WebSocket split sink/stream wrapped in `WsTransport`.

pub mod alarm;
pub mod gate;
pub mod http;
pub mod live;
#[cfg(feature = "native")]
pub mod local;
pub mod router;
pub mod runtime;
pub mod session;
pub mod sql;
pub mod telemetry;
pub mod thread;

pub use runtime::{
    ActorBody, ActorDispatcher, ActorRequest, ActorResponse, ActorRuntime, ActorSql, ActorTarget,
    AlarmTrigger, ChannelWs, ChannelWsPair, Clock, WsDuplex, WsFrame, WsTransport,
};
