use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Result;
use norn_api::http_server::PrincipalResolver;
use norn_api::live::LiveCell as _;
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;
use norn_api::{CellRuntime, HttpRequest, HttpResponse, LocalCellPacks};
use rivetkit::action::Raw;
use rivetkit::{Action, Actor, ActorHttpResponse, Ctx, Handler, Request, Response, WebSocket};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::alarm::{Alarm, WAKE_ACTION};
use crate::config::parse_scope_pair;
use crate::live::{Live, follow};
use crate::thread::{CellThread, global_ingress_budget};

#[doc = "`pub const CELL_ACTOR: &str`"]
pub const CELL_ACTOR: &str = "cell";
#[doc = "`pub const CELL_HEADER: &str`"]
pub const CELL_HEADER: &str = "x-norn-cell";

static RESOLVER: OnceLock<Arc<PrincipalResolver>> = OnceLock::new();
static LIVE_UPDATES: OnceLock<bool> = OnceLock::new();
static CHECKPOINT_KEY: OnceLock<Option<norn_cell::CheckpointKey>> = OnceLock::new();

#[doc = "`pub fn install_resolver(resolver: Arc<PrincipalResolver>)`"]
pub fn install_resolver(resolver: Arc<PrincipalResolver>) {
    let _installed = RESOLVER.set(resolver);
}

#[doc = "`pub fn install_live_updates(enabled: bool)`"]
pub fn install_live_updates(enabled: bool) {
    let _installed = LIVE_UPDATES.set(enabled);
}

pub(crate) fn live_updates() -> bool {
    LIVE_UPDATES.get().copied().unwrap_or(false)
}

#[doc = "`pub fn install_checkpoint_key(key: Option<norn_cell::CheckpointKey>)`"]
pub fn install_checkpoint_key(key: Option<norn_cell::CheckpointKey>) {
    let _installed = CHECKPOINT_KEY.set(key);
}

fn resolver() -> Arc<PrincipalResolver> {
    Arc::clone(RESOLVER.get_or_init(|| {
        Arc::new(PrincipalResolver {
            dev_token: None,
            static_token: None,
            jwks: None,
        })
    }))
}

fn checkpoint_key() -> Option<norn_cell::CheckpointKey> {
    CHECKPOINT_KEY.get().copied().flatten()
}

#[must_use]
#[doc = "`pub fn cell_key(scope: &CellScope) -> String`"]
pub fn cell_key(scope: &CellScope) -> String {
    format!("{}/{}", scope.org_id, scope.environment_id)
}

#[must_use]
#[allow(
    clippy::disallowed_methods,
    reason = "Rivet host actor supplies wall time at the host boundary"
)]
#[doc = "`pub fn now_ms() -> u64`"]
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[doc = "`pub struct WakeNow`"]
pub struct WakeNow;

impl Action for WakeNow {
    const NAME: &'static str = WAKE_ACTION;
    type Output = ();
}

#[doc = "`pub struct CellActor`"]
pub struct CellActor {
    pub(crate) cell: CellThread,
    alarm: Alarm,
    pub(crate) resolver: Arc<PrincipalResolver>,
    live: Option<Arc<Live>>,
}

#[async_trait::async_trait]
impl Actor for CellActor {
    type Input = ();
    type Actions = (WakeNow,);
    type Events = ();
    type ConnParams = ();
    type Action = Raw;

    const CONCURRENT_HTTP_CALLBACKS: bool = true;

    async fn create(ctx: &Ctx<Self>) -> Result<Self> {
        let resolver = resolver();
        let cell = CellThread::spawn(
            ctx.sql().clone(),
            tokio::runtime::Handle::current(),
            checkpoint_key(),
            Arc::clone(&resolver),
        )?;
        Ok(Self {
            cell,
            alarm: Alarm::default(),
            resolver,
            live: live_updates().then(Arc::default),
        })
    }

    async fn on_start(self: Arc<Self>, ctx: Ctx<Self>) -> Result<()> {
        self.alarm.resync(&ctx).await
    }

    async fn on_sleep(self: Arc<Self>, _ctx: Ctx<Self>) -> Result<()> {
        self.cell.evict_and_shrink().await;
        Ok(())
    }

    async fn on_fetch_response(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        req: Request,
    ) -> Result<ActorHttpResponse> {
        Ok(self.serve_http(&ctx, req).await)
    }

    async fn on_websocket(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        ws: WebSocket,
        _req: Request,
    ) -> Result<()> {
        if let Some(live) = self.live.clone() {
            follow(self, live, ws, scope_from_actor_key(ctx.key()));
        } else {
            let reason = "live updates are off".to_owned();
            ws.close(Some(1008), Some(reason)).await;
        }
        Ok(())
    }
}

impl Handler<WakeNow> for CellActor {
    async fn handle(self: Arc<Self>, ctx: Ctx<Self>, _action: WakeNow) -> Result<()> {
        let now_u64 = now_ms();
        let now = i64::try_from(now_u64).unwrap_or(i64::MAX);
        let this = Arc::clone(&self);
        let wake_ctx = ctx.clone();
        self.alarm
            .fire(&ctx, now, move |_delivery| async move {
                this.deliver_due_timers(&wake_ctx, now_u64).await
            })
            .await
    }
}

impl CellActor {
    async fn resolve_alarm_scope(&self, ctx: &Ctx<Self>) -> Result<Option<CellScope>> {
        if let Some(raw) = self.alarm.scope(ctx).await?
            && let Ok([org_id, environment_id]) = serde_json::from_str::<[String; 2]>(&raw)
        {
            let scope = CellScope {
                org_id,
                environment_id,
            };
            if scope
                .admit(Some(&scope.org_id), Some(&scope.environment_id))
                .is_ok()
            {
                return Ok(Some(scope));
            }
        }
        Ok(scope_from_actor_key(ctx.key()))
    }

    async fn deliver_due_timers(&self, ctx: &Ctx<Self>, now_u64: u64) -> Result<()> {
        let Some(scope) = self.resolve_alarm_scope(ctx).await? else {
            return Ok(());
        };
        let live = self.live.clone();
        let next_due = self
            .cell
            .call(move |slot| -> Result<Option<u64>, String> {
                let runtime =
                    runtime_on_slot(slot, scope, now_u64).map_err(|refusal| refusal.message)?;
                let work = waking(live.as_deref(), runtime, None, CellRuntime::run_due_timers);
                Ok(work.map_err(|refusal| refusal.message)?.next)
            })
            .await
            .map_err(|gone| anyhow::anyhow!("timer delivery failed: {gone}"))?
            .map_err(|msg| anyhow::anyhow!("timer delivery refused: {msg}"))?;
        if let Some(next_at) = next_due {
            let at = i64::try_from(next_at).unwrap_or(i64::MAX);
            self.alarm.set(ctx, at).await?;
        }
        Ok(())
    }

    async fn arm_next_timer(&self, ctx: &Ctx<Self>, scope: &CellScope, next_at: u64) {
        let scope_json = json!([scope.org_id, scope.environment_id]).to_string();
        if let Err(err) = self.alarm.keep_scope(ctx, &scope_json).await {
            tracing::warn!(error = %err, "failed persisting alarm scope");
        }
        let at = i64::try_from(next_at).unwrap_or(i64::MAX);
        if let Err(err) = self.alarm.set_earliest(ctx, at).await {
            tracing::warn!(error = %err, at, "failed arming durable timer alarm");
        }
    }

    async fn serve_http(&self, ctx: &Ctx<Self>, mut req: Request) -> ActorHttpResponse {
        let method = req.method().as_str().to_owned();
        let raw_path = req.uri().path().to_owned();
        let query = req.uri().query().unwrap_or_default().to_owned();
        let limit = norn_api::route_table::max_body_bytes(&method, &raw_path);
        let reserve = req.body().len().max(1).min(limit);
        let Some(_ingress_permit) = global_ingress_budget().try_acquire(reserve) else {
            return overloaded_response().into();
        };
        if let Some(refused) = collect_body(&mut req, limit).await {
            return refused.into();
        }
        if let Err(refusal) =
            norn_api::http_server::validate_reveal_headers(&method, &raw_path, req.headers())
        {
            return into_rivet_response(HttpResponse::refusal(&refusal)).into();
        }
        let headers = collect_headers(req.headers());
        let Ok(body) = String::from_utf8(req.into_body()) else {
            return into_rivet_response(HttpResponse::refusal(&Refusal::invalid(
                "request body must be valid UTF-8",
            )))
            .into();
        };
        let scope = match parse_cell_header(&headers) {
            Ok(scope) => scope,
            Err(refusal) => return into_rivet_response(HttpResponse::refusal(&refusal)).into(),
        };
        if !actor_key_matches_scope(ctx.key(), &scope) {
            return into_rivet_response(HttpResponse::refusal(&norn_api::authz::read_denied()))
                .into();
        }
        let is_mutating = method != "GET" && method != "HEAD";
        let http_req = HttpRequest {
            method,
            path: raw_path,
            query,
            headers,
            body,
        };
        let now = now_ms();
        let now_secs = Duration::from_millis(now).as_secs();
        let actor = if norn_api::route_table::is_public_health(&http_req.method, &http_req.path) {
            None
        } else {
            match self
                .resolver
                .resolve_async(&http_req, &scope, now_secs)
                .await
            {
                Ok(actor) => actor,
                Err(refusal) => return into_rivet_response(HttpResponse::refusal(&refusal)).into(),
            }
        };
        let scope_for_alarm = scope.clone();
        let may_commit = is_mutating
            || norn_api::route_table::effect(&http_req.method, &http_req.path)
                == Some(norn_api::route_table::RouteEffect::Commits);
        let live = self.live.clone().filter(|_| may_commit);
        let (response, next_due) = match self
            .cell
            .call(move |slot| {
                let runtime = match runtime_on_slot(slot, scope, now) {
                    Ok(runtime) => runtime,
                    Err(refusal) => return (HttpResponse::refusal(&refusal), None),
                };
                let writer = actor.as_ref().map(|actor| actor.user_id.as_str());
                let response = waking(live.as_deref(), runtime, writer, |runtime| {
                    runtime.dispatch(&http_req, actor.as_ref())
                });
                let next_due = is_mutating
                    .then(|| runtime.next_due_timer().ok().flatten())
                    .flatten();
                (response, next_due)
            })
            .await
        {
            Ok(outcome) => outcome,
            Err(_) => (unavailable_response("cell worker unavailable"), None),
        };
        if let Some(next_at) = next_due {
            self.arm_next_timer(ctx, &scope_for_alarm, next_at).await;
        }
        into_rivet_response(response).into()
    }
}

pub(crate) fn runtime_on_slot(
    slot: &mut crate::thread::Slot,
    scope: CellScope,
    now: u64,
) -> Result<&CellRuntime<crate::engine::RivetEngine>, Refusal> {
    if slot.runtime.is_none() {
        type Artifacts = Vec<Box<serde_json::value::RawValue>>;
        static FOUNDATION: OnceLock<serde_json::Result<Artifacts>> = OnceLock::new();
        let base_artifacts = FOUNDATION
            .get_or_init(|| {
                serde_json::from_slice(include_bytes!(concat!(
                    env!("OUT_DIR"),
                    "/foundation_artifacts.json"
                )))
            })
            .as_ref()
            .map_err(Refusal::host)?;
        let packs = LocalCellPacks {
            base_artifacts,
            ..LocalCellPacks::default()
        };
        slot.runtime = Some(CellRuntime::open_engine(
            slot.open_engine(),
            scope,
            now,
            &packs,
            None,
        )?);
    }
    let runtime = slot
        .runtime
        .as_ref()
        .ok_or_else(|| Refusal::host("cell unavailable"))?;
    let _advanced = runtime.advance_clock_to(now);
    Ok(runtime)
}

fn waking<T>(
    live: Option<&Live>,
    runtime: &CellRuntime<crate::engine::RivetEngine>,
    writer: Option<&str>,
    work: impl FnOnce(&CellRuntime<crate::engine::RivetEngine>) -> T,
) -> T {
    let Some(live) = live else {
        return work(runtime);
    };
    let before = runtime.position();
    let done = work(runtime);
    live.wake_since(&before, runtime, writer);
    done
}

fn actor_key_matches_scope(key: &[rivetkit::ActorKeySegment], scope: &CellScope) -> bool {
    let Some(bound_key) = key.first() else {
        return true;
    };
    match bound_key {
        rivetkit::ActorKeySegment::String(value) => value == &cell_key(scope),
        rivetkit::ActorKeySegment::Number(_) => false,
    }
}

fn collect_headers(header_map: &http::HeaderMap) -> BTreeMap<String, Vec<String>> {
    let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, value) in header_map {
        if let Ok(text) = value.to_str() {
            headers
                .entry(name.as_str().to_ascii_lowercase())
                .or_default()
                .push(text.to_owned());
        }
    }
    headers
}

fn overloaded_response() -> Response {
    into_rivet_response(HttpResponse::json(
        503,
        json!({
            "format": "norn/refusal@2",
            "code": "host.overloaded",
            "message": "runner ingress byte budget saturated",
            "explanation": "retry with backoff",
            "retryable": true,
        })
        .to_string(),
    ))
}

fn unavailable_response(message: &str) -> HttpResponse {
    HttpResponse::json(
        503,
        json!({ "code": "host.unavailable", "message": message }).to_string(),
    )
}

fn scope_from_actor_key(key: &[rivetkit::ActorKeySegment]) -> Option<CellScope> {
    match key.first()? {
        rivetkit::ActorKeySegment::String(raw) => parse_scope_pair(raw).ok(),
        rivetkit::ActorKeySegment::Number(_) => None,
    }
}

pub(crate) fn parse_cell_header(
    headers: &BTreeMap<String, Vec<String>>,
) -> Result<CellScope, Refusal> {
    let vals = headers
        .get(CELL_HEADER)
        .ok_or_else(|| Refusal::invalid("missing x-norn-cell scope header"))?;
    if vals.len() > 1 {
        return Err(Refusal::invalid(format!("duplicate {CELL_HEADER} header")));
    }
    let raw = vals
        .first()
        .ok_or_else(|| Refusal::invalid("missing x-norn-cell scope header"))?;
    let pair: [String; 2] = serde_json::from_str(raw)
        .map_err(|err| Refusal::invalid(format!("invalid {CELL_HEADER}: {err}")))?;
    let [org_id, environment_id] = pair;
    let scope = CellScope {
        org_id,
        environment_id,
    };
    scope.admit(Some(&scope.org_id), Some(&scope.environment_id))?;
    Ok(scope)
}

async fn collect_body(req: &mut Request, limit: usize) -> Option<Response> {
    if req.body().len() > limit {
        return Some(into_rivet_response(HttpResponse::refusal(&Refusal::new(
            http::StatusCode::PAYLOAD_TOO_LARGE,
            "request.too_large",
            "the request body is too large",
            format!("submissions are at most {limit} bytes"),
        ))));
    }
    if let Some(mut stream) = req.take_body_stream() {
        loop {
            match stream.recv().await {
                Ok(Some(chunk)) if chunk.len() <= limit.saturating_sub(req.body().len()) => {
                    req.body_mut().extend_from_slice(&chunk);
                }
                Ok(Some(_)) => {
                    return Some(into_rivet_response(HttpResponse::refusal(&Refusal::new(
                        http::StatusCode::PAYLOAD_TOO_LARGE,
                        "request.too_large",
                        "the request body is too large",
                        format!("submissions are at most {limit} bytes"),
                    ))));
                }
                Ok(None) => break,
                Err(_) => {
                    return Some(into_rivet_response(HttpResponse::refusal(
                        &Refusal::invalid("the request body was interrupted"),
                    )));
                }
            }
        }
    }
    None
}

fn into_rivet_response(resp: HttpResponse) -> Response {
    let headers: std::collections::HashMap<String, String> = resp.headers.into_iter().collect();
    Response::from_parts(resp.status, headers, resp.body.into_bytes())
        .unwrap_or_else(|_| Response::new(Vec::new()))
}
