//! Bare-metal / single-node [`LocalActorRuntime`] implementing the 4-primitive
//! [`ActorRuntime`] trait without Rivet or any external control plane.
//!
//! Runs Norn standalone on any Linux host, Fly Machine, or Kubernetes pod:
//! 1. **Primitive 1 (`SqlEngine` / `ActorSql`)**: native `SQLite` via
//!    [`NativeEngine`] (per-actor `.sqlite` files in a data directory, or
//!    in-memory `SQLite` for ephemeral/test deployments).
//! 2. **Primitive 2 (`ActorDispatcher`)**: in-process `BTreeMap` actor registry
//!    hosting both Cell actors (`norn_cell_do::tenant::Tenant<NativeEngine>`)
//!    and universal realtime Session actors ([`SessionEngine<ChannelWs>`]).
//! 3. **Primitive 3 (`AlarmTrigger`)**: per-actor `tokio` timer backed by
//!    [`DurableAlarm`]'s `_norn_host_alarm` table.
//! 4. **Primitive 4 (`WsTransport` / `WsDuplex`)**: bounded [`ChannelWs`] pairs
//!    piped straight into [`SessionEngine`] and [`LiveSockets`], and bridgeable
//!    to `axum` client `WebSockets` via [`crate::router::HostRouter`].

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use async_trait::async_trait;
use http::StatusCode;
use norn_api::live::LiveBatch;
use norn_api::scope::CellScope;
use norn_cell::StoreOptions;
use norn_cell::engine::NativeEngine;
use norn_cell_do::policy::{CallerSlot, DEMO_GRANTS};
use norn_cell_do::principal::PrincipalResolver;
use norn_cell_do::tenant::{Served, Tenant};
use norn_cell_do::{seed, server};
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;

use crate::alarm::{Delivery, DurableAlarm};
use crate::http::{CELL_ACTOR, CELL_HEADER, SESSION_ACTOR, refusal_body, scope_of};
use crate::live::{LiveCall, LiveHost, LiveSockets, changes::Changes};
use crate::runtime::{
    ActorDispatcher, ActorRequest, ActorResponse, ActorRuntime, ActorTarget, AlarmTrigger,
    ChannelWs, Clock, WsDuplex,
};
use crate::session::capability::{CapabilityDenied, SessionSigner};
use crate::session::frame::{MAX_QUEUED_SESSION_FRAMES, SessionAddress};
use crate::session::{SessionConfig, SessionEngine};
use crate::sql::SyncSql;
use crate::telemetry::{NoopTelemetrySink, TelemetrySink};
use crate::thread::{CellMailbox, CellPool, DEFAULT_WORKERS};

/// Storage mode for per-actor `SQLite` databases in [`LocalActorRuntime`].
#[derive(Debug, Clone)]
pub enum LocalStorage {
    /// Ephemeral in-memory `SQLite` per actor (ideal for tests and local sandboxes).
    InMemory,
    /// Persistent per-actor `SQLite` files under `root` (`<root>/<actor>/<hash>.sqlite`).
    Directory(PathBuf),
}

/// Configuration for [`LocalActorRuntime`].
pub struct LocalRuntimeConfig {
    /// Where per-actor `SQLite` databases are stored.
    pub storage: LocalStorage,
    /// Optional HMAC secret (`>= 32` bytes) for signing/verifying `SessionCapability` tokens.
    pub session_key: Option<String>,
    /// Optional `>= 32`-byte lineage key for cell receipt handles.
    pub lineage_key: Option<String>,
    /// Optional telemetry sink (defaults to [`NoopTelemetrySink`]).
    pub telemetry: Arc<dyn TelemetrySink>,
    /// Injected wall-clock source returning Unix milliseconds.
    pub clock: Clock,
}

impl std::fmt::Debug for LocalRuntimeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalRuntimeConfig")
            .field("storage", &self.storage)
            .field("has_session_key", &self.session_key.is_some())
            .finish_non_exhaustive()
    }
}

impl LocalRuntimeConfig {
    /// Construct an in-memory configuration with an explicit `clock` and `session_key`.
    #[must_use]
    pub fn in_memory(clock: Clock, session_key: Option<String>) -> Self {
        Self {
            storage: LocalStorage::InMemory,
            session_key,
            lineage_key: None,
            telemetry: Arc::new(NoopTelemetrySink),
            clock,
        }
    }

    /// Construct a persistent on-disk configuration rooted at `dir`.
    #[must_use]
    pub fn on_disk(dir: PathBuf, clock: Clock, session_key: Option<String>) -> Self {
        Self {
            storage: LocalStorage::Directory(dir),
            session_key,
            lineage_key: None,
            telemetry: Arc::new(NoopTelemetrySink),
            clock,
        }
    }
}

/// Per-actor `tokio` alarm trigger for [`LocalActorRuntime`].
pub struct LocalAlarmTrigger {
    clock: Clock,
    handle: Mutex<Option<JoinHandle<()>>>,
    on_fire: Arc<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for LocalAlarmTrigger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalAlarmTrigger").finish_non_exhaustive()
    }
}

impl LocalAlarmTrigger {
    /// Construct a trigger invoking `on_fire` when the armed timestamp arrives.
    #[must_use]
    pub fn new(clock: Clock, on_fire: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            clock,
            handle: Mutex::new(None),
            on_fire,
        }
    }
}

#[async_trait]
impl AlarmTrigger for LocalAlarmTrigger {
    async fn arm(&self, at_ms: i64) -> Result<()> {
        let mut slot = self.handle.lock().await;
        if let Some(prev) = slot.take() {
            prev.abort();
        }
        let now = i64::try_from((self.clock)()).unwrap_or(i64::MAX);
        let delay_ms = u64::try_from(at_ms.saturating_sub(now).max(0)).unwrap_or(0);
        let callback = Arc::clone(&self.on_fire);
        *slot = Some(tokio::spawn(async move {
            if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            callback();
        }));
        Ok(())
    }

    async fn disarm(&self) -> Result<()> {
        let mut slot = self.handle.lock().await;
        if let Some(prev) = slot.take() {
            prev.abort();
        }
        Ok(())
    }
}

struct LocalSessionSlot {
    engine: Arc<SessionEngine<ChannelWs>>,
    sql: Arc<SyncSql<NativeEngine>>,
}

struct LocalCellInner {
    tenant: Option<Tenant<NativeEngine>>,
    scope: Option<CellScope>,
    storage: LocalStorage,
    key: String,
    lineage_key: Option<Vec<u8>>,
}

impl LocalCellInner {
    fn open_engine(&self) -> Result<NativeEngine, String> {
        open_native_sql(&self.storage, CELL_ACTOR, &self.key).map_err(|err| err.to_string())
    }

    fn ensure_open(&mut self, scope: &CellScope) -> Result<&mut Tenant<NativeEngine>, String> {
        if self.tenant.is_none() {
            let storage = self.storage.clone();
            let key = self.key.clone();
            let tenant = if *scope == seed::demo_scope() {
                let engine = self.open_engine()?;
                let store = seed::provision(engine, scope).map_err(|err| err.to_string())?;
                Tenant::seeded(scope.clone(), &DEMO_GRANTS, store, None)
                    .and_then(|t| t.with_receipt_handles(self.lineage_key.as_deref()))
                    .map_err(|err| err.to_string())?
            } else {
                Tenant::open(
                    scope.clone(),
                    &DEMO_GRANTS,
                    Box::new(move || {
                        open_native_sql(&storage, CELL_ACTOR, &key).map_err(|err| err.to_string())
                    }),
                    self.lineage_key.as_deref(),
                )
                .map_err(|err| err.to_string())?
            };
            self.scope = Some(scope.clone());
            self.tenant = Some(tenant);
        }
        self.tenant
            .as_mut()
            .ok_or_else(|| "local cell failed to initialize".to_owned())
    }
}

struct LocalPrincipalStub;

impl PrincipalResolver for LocalPrincipalStub {
    fn resolve(&self, _authorization: Option<&str>, _now: u64) -> Option<String> {
        None
    }

    fn end_request(&self) {}
}

fn served_to_response(served: Served) -> server::Response {
    match served {
        Served::Cell(response) => response,
        Served::Connect(routed) => routed.response,
    }
}

struct LocalCellSlot {
    key: String,
    mailbox: CellMailbox<LocalCellInner>,
    sockets: LiveSockets<ChannelWs>,
    alarm: Arc<DurableAlarm>,
    alarm_sql: Arc<SyncSql<NativeEngine>>,
    clock: Clock,
}

#[async_trait]
impl LiveHost<ChannelWs> for LocalCellSlot {
    fn sockets(&self) -> &LiveSockets<ChannelWs> {
        &self.sockets
    }

    fn now_ms(&self) -> u64 {
        (self.clock)()
    }

    fn scope_refused(&self, scope: &CellScope) -> bool {
        crate::http::cell_key(scope) != self.key
    }

    async fn ready(&self, scope: &CellScope) -> Result<()> {
        let scope = scope.clone();
        self.mailbox
            .call(
                move |slot| slot.ensure_open(&scope).map(|_| ()),
                |slot| slot.tenant = None,
            )
            .await
            .map_err(|err| anyhow!("{err}"))?
            .map_err(|err| anyhow!("{err}"))
    }

    async fn live_valid(&self, _authorization: String) -> bool {
        norn_cell_do::fixtures_enabled()
    }

    async fn live_read(
        &self,
        call: LiveCall,
        _batch: Arc<LiveBatch>,
    ) -> Result<Option<Arc<norn_api::live::LiveReply>>, ()> {
        let reply = self
            .mailbox
            .call(
                move |slot| {
                    let scope = slot.scope.clone()?;
                    let tenant = slot.tenant.as_mut()?;
                    let req = server::Request {
                        method: "GET",
                        path: &call.path,
                        query: &call.query,
                        authorization: Some(call.authorization.as_str()),
                        now: call.now_ms / 1000,
                        body: "",
                    };
                    let resolver = local_resolver(&tenant.caller(), &scope);
                    let response = served_to_response(tenant.serve(
                        None,
                        resolver.as_ref(),
                        &req,
                        call.now_ms,
                    ));
                    Some(Arc::new(norn_api::live::LiveReply {
                        status: response.status,
                        body: response.body,
                    }))
                },
                |slot| slot.tenant = None,
            )
            .await
            .map_err(|_gone| ())?;
        Ok(reply)
    }

    async fn live_changes(&self) -> Result<Changes, ()> {
        Ok(Changes::default())
    }
}

#[cfg_attr(
    not(feature = "fixtures"),
    allow(
        unused_variables,
        reason = "fixture principals are only compiled with the fixtures feature"
    )
)]
fn local_resolver(slot: &Arc<CallerSlot>, scope: &CellScope) -> Box<dyn PrincipalResolver> {
    #[cfg(feature = "fixtures")]
    {
        Box::new(
            norn_cell_do::principal::FixturePrincipals::new(
                norn_cell_do::principal::DEMO_FIXTURES,
                Arc::clone(slot),
            )
            .of_org(norn_cell_do::principal::FIXTURE_ORG, scope),
        )
    }
    #[cfg(not(feature = "fixtures"))]
    {
        Box::new(LocalPrincipalStub)
    }
}

static LOCAL_CELL_POOL: OnceLock<std::io::Result<CellPool<LocalCellInner>>> = OnceLock::new();

fn local_cell_pool() -> Result<&'static CellPool<LocalCellInner>> {
    LOCAL_CELL_POOL
        .get_or_init(|| CellPool::new(DEFAULT_WORKERS, "norn-local-cell"))
        .as_ref()
        .map_err(|err| anyhow!("start local cell worker pool: {err}"))
}

/// Standalone bare-metal actor runtime implementing all 4 [`ActorRuntime`] primitives.
pub struct LocalActorRuntime {
    config: LocalRuntimeConfig,
    cells: RwLock<BTreeMap<String, Arc<LocalCellSlot>>>,
    sessions: RwLock<BTreeMap<String, Arc<LocalSessionSlot>>>,
    alarms: RwLock<BTreeMap<ActorTarget, Arc<LocalAlarmTrigger>>>,
}

impl std::fmt::Debug for LocalActorRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalActorRuntime")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl LocalActorRuntime {
    /// Construct a new standalone runtime.
    #[must_use]
    pub fn new(config: LocalRuntimeConfig) -> Arc<Self> {
        Arc::new(Self {
            config,
            cells: RwLock::new(BTreeMap::new()),
            sessions: RwLock::new(BTreeMap::new()),
            alarms: RwLock::new(BTreeMap::new()),
        })
    }

    fn session_signer_factory(
        &self,
    ) -> Arc<dyn Fn() -> Result<SessionSigner, CapabilityDenied> + Send + Sync> {
        let session_key = self.config.session_key.clone();
        let lineage_key = self.config.lineage_key.clone();
        Arc::new(move || {
            SessionSigner::from_secrets(session_key.as_deref(), lineage_key.as_deref(), true)
        })
    }

    /// Resolve or create a local `SessionActor` slot for `key`.
    async fn session_slot(&self, key: &str) -> Result<Arc<LocalSessionSlot>> {
        if let Some(existing) = self.sessions.read().await.get(key).cloned() {
            return Ok(existing);
        }
        let mut guard = self.sessions.write().await;
        if let Some(existing) = guard.get(key).cloned() {
            return Ok(existing);
        }
        let engine_sql = open_native_sql(&self.config.storage, SESSION_ACTOR, key)?;
        let sql = Arc::new(SyncSql::new(engine_sql));
        let engine = Arc::new(SessionEngine::new(SessionConfig {
            signer: self.session_signer_factory(),
            telemetry: Arc::clone(&self.config.telemetry),
            clock: Arc::clone(&self.config.clock),
        }));
        let slot = Arc::new(LocalSessionSlot { engine, sql });
        guard.insert(key.to_owned(), Arc::clone(&slot));
        Ok(slot)
    }

    /// Resolve or create a local `CellActor` slot for `key`.
    async fn cell_slot(&self, key: &str) -> Result<Arc<LocalCellSlot>> {
        if let Some(existing) = self.cells.read().await.get(key).cloned() {
            return Ok(existing);
        }
        let mut guard = self.cells.write().await;
        if let Some(existing) = guard.get(key).cloned() {
            return Ok(existing);
        }
        let storage = self.config.storage.clone();
        let owned_key = key.to_owned();
        let lineage_key = self.config.lineage_key.clone().map(String::into_bytes);
        let mailbox = local_cell_pool()?.register(move || LocalCellInner {
            tenant: None,
            scope: None,
            storage,
            key: owned_key,
            lineage_key,
        })?;
        let alarm_engine = open_native_sql(&self.config.storage, CELL_ACTOR, key)?;
        let slot = Arc::new(LocalCellSlot {
            key: key.to_owned(),
            mailbox,
            sockets: LiveSockets::default(),
            alarm: Arc::new(DurableAlarm::new()),
            alarm_sql: Arc::new(SyncSql::new(alarm_engine)),
            clock: Arc::clone(&self.config.clock),
        });
        guard.insert(key.to_owned(), Arc::clone(&slot));
        Ok(slot)
    }

    /// Arm a durable alarm on `target` that invokes `on_delivery` when due.
    pub async fn schedule_cell_alarm<F, Fut>(
        &self,
        key: &str,
        at_ms: i64,
        on_delivery: F,
    ) -> Result<()>
    where
        F: Fn(Delivery) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<()>> + Send + 'static,
    {
        let slot = self.cell_slot(key).await?;
        let target = ActorTarget::new(CELL_ACTOR, key);
        let alarm = Arc::clone(&slot.alarm);
        let sql = Arc::clone(&slot.alarm_sql);
        let clock = Arc::clone(&self.config.clock);
        let handler = Arc::new(on_delivery);
        let trigger = Arc::new(LocalAlarmTrigger::new(
            Arc::clone(&self.config.clock),
            Arc::new(move || {
                let alarm = Arc::clone(&alarm);
                let sql = Arc::clone(&sql);
                let clock = Arc::clone(&clock);
                let handler = Arc::clone(&handler);
                let noop_trigger = LocalAlarmTrigger::new(Arc::clone(&clock), Arc::new(|| {}));
                tokio::spawn(async move {
                    let now = i64::try_from(clock()).unwrap_or(i64::MAX);
                    if let Err(error) = alarm
                        .fire(sql.as_ref(), &noop_trigger, now, move |delivery| {
                            handler(delivery)
                        })
                        .await
                    {
                        tracing::warn!(%error, "local cell alarm handler failed");
                    }
                });
            }),
        ));
        slot.alarm
            .set(slot.alarm_sql.as_ref(), trigger.as_ref(), at_ms)
            .await?;
        self.alarms.write().await.insert(target, trigger);
        Ok(())
    }

    /// Return the currently persisted alarm timestamp for cell `key`, if set.
    pub async fn get_cell_alarm(&self, key: &str) -> Result<Option<i64>> {
        let slot = self.cell_slot(key).await?;
        slot.alarm.get(slot.alarm_sql.as_ref()).await
    }

    async fn dispatch_cell(&self, key: &str, req: ActorRequest) -> Result<ActorResponse> {
        let slot = self.cell_slot(key).await?;
        let scope_header = req
            .headers
            .get(CELL_HEADER)
            .and_then(|value| value.to_str().ok());
        let scope = match scope_of(scope_header) {
            Ok(scope) => scope,
            Err(error) => {
                return Ok(ActorResponse::json(
                    StatusCode::BAD_REQUEST,
                    refusal_body(
                        "cell.invalid_scope",
                        "invalid",
                        "invalid cell scope header",
                        &format!("{error:#}"),
                        false,
                    ),
                ));
            }
        };
        let (path, query) = req
            .path_and_query
            .split_once('?')
            .map_or((req.path_and_query.as_str(), ""), |(p, q)| (p, q));
        let method = req.method.as_str().to_owned();
        let path_owned = path.to_owned();
        let query_owned = query.to_owned();
        let authorization = req
            .headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = req
            .body
            .map_or_default(|bytes| String::from_utf8_lossy(&bytes).into_owned());
        let now_ms = (self.config.clock)();
        let now_secs = now_ms / 1000;
        let response = slot
            .mailbox
            .call(
                move |inner| {
                    let tenant = inner.ensure_open(&scope)?;
                    let resolver = local_resolver(&tenant.caller(), &scope);
                    let req = server::Request {
                        method: &method,
                        path: &path_owned,
                        query: &query_owned,
                        authorization: authorization.as_deref(),
                        now: now_secs,
                        body: &body,
                    };
                    Ok::<server::Response, String>(served_to_response(tenant.serve(
                        None,
                        resolver.as_ref(),
                        &req,
                        now_ms,
                    )))
                },
                |inner| inner.tenant = None,
            )
            .await
            .map_err(|err| anyhow!("{err}"))?
            .map_err(|err| anyhow!("{err}"))?;
        let status =
            StatusCode::from_u16(response.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        Ok(ActorResponse::json(status, response.body))
    }

    async fn dispatch_session(&self, key: &str, req: ActorRequest) -> Result<ActorResponse> {
        let slot = self.session_slot(key).await?;
        let path = req
            .path_and_query
            .split_once('?')
            .map_or(req.path_and_query.as_str(), |(p, _)| p);
        let body = req.body.unwrap_or_default();
        Ok(slot
            .engine
            .handle_http(
                slot.sql.as_ref(),
                key,
                &req.method,
                path,
                &req.headers,
                &body,
            )
            .await)
    }

    async fn open_session_ws(
        &self,
        dispatcher: Option<Arc<dyn ActorDispatcher>>,
        key: String,
    ) -> Result<Box<dyn WsDuplex>> {
        let _parsed = SessionAddress::parse_actor_key(&key).map_err(anyhow::Error::msg)?;
        let slot = self.session_slot(&key).await?;
        let (actor_ws, mut from_client, client_duplex) = ChannelWs::pair(MAX_QUEUED_SESSION_FRAMES);
        let Some((address, peer_id)) = slot
            .engine
            .register_peer(slot.sql.as_ref(), &key, &actor_ws)
            .await
        else {
            return Ok(Box::new(client_duplex));
        };
        tokio::spawn(async move {
            while let Some(frame) = from_client.recv().await {
                if !slot
                    .engine
                    .handle_ws_frame(
                        slot.sql.as_ref(),
                        dispatcher.as_deref(),
                        &address,
                        peer_id,
                        &actor_ws,
                        frame,
                    )
                    .await
                {
                    break;
                }
            }
            slot.engine.disconnect_peer(peer_id, &address).await;
        });
        Ok(Box::new(client_duplex))
    }

    async fn open_live_ws(&self, key: String) -> Result<Box<dyn WsDuplex>> {
        let slot = self.cell_slot(&key).await?;
        let (actor_ws, mut from_client, client_duplex) =
            ChannelWs::pair(crate::live::MAX_QUEUED_FRAMES);
        let Some(socket) = slot.sockets.register(actor_ws) else {
            return Ok(Box::new(client_duplex));
        };
        tokio::spawn(async move {
            while let Some(frame) = from_client.recv().await {
                if !crate::live::handle_frame(&slot, &socket, frame).await {
                    break;
                }
            }
            slot.sockets.remove(socket.id());
        });
        Ok(Box::new(client_duplex))
    }
}

#[async_trait]
impl ActorDispatcher for LocalActorRuntime {
    async fn dispatch(&self, target: ActorTarget, req: ActorRequest) -> Result<ActorResponse> {
        match target.actor.as_str() {
            CELL_ACTOR => self.dispatch_cell(&target.key, req).await,
            SESSION_ACTOR => self.dispatch_session(&target.key, req).await,
            other => Err(anyhow!("unknown local actor type {other:?}")),
        }
    }

    async fn open_ws(&self, target: ActorTarget, path: &str) -> Result<Box<dyn WsDuplex>> {
        match target.actor.as_str() {
            SESSION_ACTOR => self.open_session_ws(None, target.key).await,
            CELL_ACTOR if path == "/v1/subscribe" => self.open_live_ws(target.key).await,
            other => Err(anyhow!("unsupported websocket target {other:?} at {path}")),
        }
    }
}

#[async_trait]
impl ActorRuntime for Arc<LocalActorRuntime> {
    type Sql = NativeEngine;
    type Ws = ChannelWs;

    async fn open_sql(&self, actor: &str, key: &str) -> Result<Self::Sql> {
        open_native_sql(&self.config.storage, actor, key)
    }

    async fn dispatch(&self, target: ActorTarget, req: ActorRequest) -> Result<ActorResponse> {
        <LocalActorRuntime as ActorDispatcher>::dispatch(self, target, req).await
    }

    async fn set_alarm(&self, target: &ActorTarget, at_ms: Option<i64>) -> Result<()> {
        let slot = self.cell_slot(&target.key).await?;
        let trigger = {
            let existing = self.alarms.read().await.get(target).cloned();
            if let Some(trigger) = existing {
                trigger
            } else {
                let fresh = Arc::new(LocalAlarmTrigger::new(
                    Arc::clone(&self.config.clock),
                    Arc::new(|| {}),
                ));
                self.alarms
                    .write()
                    .await
                    .insert(target.clone(), Arc::clone(&fresh));
                fresh
            }
        };
        match at_ms {
            Some(at) => {
                slot.alarm
                    .set(slot.alarm_sql.as_ref(), trigger.as_ref(), at)
                    .await
            }
            None => {
                slot.alarm
                    .delete(slot.alarm_sql.as_ref(), trigger.as_ref())
                    .await
            }
        }
    }

    async fn open_websocket(&self, target: ActorTarget, path: &str) -> Result<Box<dyn WsDuplex>> {
        match target.actor.as_str() {
            SESSION_ACTOR => {
                let cloned = Arc::clone(self);
                let dispatcher: Arc<dyn ActorDispatcher> = cloned;
                self.open_session_ws(Some(dispatcher), target.key).await
            }
            CELL_ACTOR if path == "/v1/subscribe" => self.open_live_ws(target.key).await,
            other => Err(anyhow!("unsupported websocket target {other:?} at {path}")),
        }
    }
}

fn open_native_sql(storage: &LocalStorage, actor: &str, key: &str) -> Result<NativeEngine> {
    match storage {
        LocalStorage::InMemory => {
            NativeEngine::open_in_memory().map_err(|err| anyhow!("open in-memory SQLite: {err}"))
        }
        LocalStorage::Directory(root) => {
            let dir = root.join(actor);
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("create actor storage directory {}", dir.display()))?;
            let filename = format!("{}.sqlite", crate::telemetry::hash_identifier(actor, key));
            let path = dir.join(filename);
            NativeEngine::open(&path, StoreOptions::default())
                .map_err(|err| anyhow!("open SQLite {}: {err}", path.display()))
        }
    }
}
