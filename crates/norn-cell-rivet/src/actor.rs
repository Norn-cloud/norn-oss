use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Result;
use norn_api::auth_lease::LeaseEnd;
use norn_api::http_server::PrincipalResolver;
use norn_api::live::LiveCell as _;
use norn_api::pseudonym_secret::PseudonymSecret;
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;
use norn_api::signed_in::SignedIn;
use norn_api::timer_service::{ASK_AGAIN_MS, CLOCK_JUMP_MS};
use norn_api::{CellRuntime, HttpRequest, HttpResponse, LocalCellPacks};
use norn_cell::search::{Followed, SearchChanges};
use norn_kernel::timer_schedule::{agreed_time, jumped_ahead};
use rivetkit::action::Raw;
use rivetkit::{Action, Actor, ActorHttpResponse, Ctx, Handler, Request, Response, WebSocket};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::runtime::Handle;

use crate::alarm::{
    Alarm, Arming, Covered, WAKE_ACTION, forget_copied_alarm, next_known, wait_for_certificate,
};
use crate::config::parse_scope_pair;
use crate::cover::{Ready, ready};
use crate::fork_registry::{FORKS_PATH, ForkRegistry};
use crate::home::{Home, MainExecution, Standing};
use crate::live::{Live, follow};
use crate::search_follow::ReadSearchChanges;
use crate::thread::{CellThread, global_ingress_budget};

#[doc = "`pub const CELL_ACTOR: &str`"]
pub const CELL_ACTOR: &str = "cell";
#[doc = "`pub const CELL_HEADER: &str`"]
pub const CELL_HEADER: &str = "x-norn-cell";

const TURNS_PER_WAKE: usize = 64;

static RESOLVER: OnceLock<Arc<PrincipalResolver>> = OnceLock::new();
static LIVE_UPDATES: OnceLock<bool> = OnceLock::new();
static PSEUDONYMS: OnceLock<PseudonymSecret> = OnceLock::new();

#[doc = "`pub fn install_resolver(resolver: Arc<PrincipalResolver>)`"]
pub fn install_resolver(resolver: Arc<PrincipalResolver>) {
    let _installed = RESOLVER.set(resolver);
}

#[doc = "`pub fn install_live_updates(enabled: bool)`"]
pub fn install_live_updates(enabled: bool) {
    let _installed = LIVE_UPDATES.set(enabled);
}

#[doc = "`pub fn install_pseudonym_secret(secret: PseudonymSecret)`"]
pub fn install_pseudonym_secret(secret: PseudonymSecret) {
    let _installed = PSEUDONYMS.set(secret);
}

pub(crate) fn live_updates() -> bool {
    LIVE_UPDATES.get().copied().unwrap_or(false)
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
    alarm: Arc<Alarm>,
    home: Home,
    forks: ForkRegistry,
    watching: tokio::sync::OnceCell<()>,
    failed_wakes: AtomicU32,
    pub(crate) resolver: Arc<PrincipalResolver>,
    live: Option<Arc<Live>>,
}

#[async_trait::async_trait]
impl Actor for CellActor {
    type Input = ();
    type Actions = (WakeNow, ReadSearchChanges);
    type Events = ();
    type ConnParams = ();
    type Action = Raw;

    const CONCURRENT_HTTP_CALLBACKS: bool = true;

    async fn create(ctx: &Ctx<Self>) -> Result<Self> {
        let resolver = resolver();
        let cell = CellThread::spawn(ctx.sql().clone(), Handle::current(), Arc::clone(&resolver))?;
        Ok(Self {
            cell,
            alarm: Arc::default(),
            home: Home::default(),
            forks: ForkRegistry::default(),
            watching: tokio::sync::OnceCell::new(),
            failed_wakes: AtomicU32::new(0),
            live: live_updates().then(|| Arc::new(Live::new(Arc::clone(&resolver)))),
            resolver,
        })
    }

    async fn on_fork(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        fork: rivetkit_core::ActorForkStart,
    ) -> Result<()> {
        forget_copied_alarm(&ctx).await?;
        crate::home::forget_source(&ctx).await?;
        let world = match crate::home::asked_world(&ctx, &fork.link).await? {
            Ok(world) => world,
            Err(reason) => return crate::home::quarantine(&ctx, reason).await,
        };
        let adopted = self
            .cell
            .call(move |slot| norn_cell::adopt_hosted_fork(&slot.open_engine(), &world))
            .await?;
        match adopted {
            Ok(_pin) => crate::home::keep_source(&ctx, &fork.link.actor_id).await,
            Err(norn_cell::CellError::Engine(error)) => {
                Err(anyhow::anyhow!("adopt the fork: {error}"))
            }
            Err(refused) => {
                let reason = format!("the copied cell cannot become this fork: {refused}");
                crate::home::quarantine(&ctx, &reason).await
            }
        }
    }

    async fn on_start(self: Arc<Self>, ctx: Ctx<Self>) -> Result<()> {
        match self.home.settle(&ctx).await?.as_ref() {
            Standing::Main(main) => self.watch_timers(&ctx, main).await,
            Standing::Uncertified(retry) => wait_for_certificate(&ctx, retry).await,
            Standing::Preview | Standing::Refused => Ok(()),
        }
    }

    async fn on_sleep(self: Arc<Self>, ctx: Ctx<Self>) -> Result<()> {
        let _closing = self.cell.announce();
        let handed = match self.home.now().await.as_ref() {
            Standing::Main(main) => self.alarm.before_sleep(&ctx, main).await,
            Standing::Uncertified(_) | Standing::Preview | Standing::Refused => {
                crate::alarm::HandedOver::nothing()
            }
        };
        self.cell.evict_and_shrink(&handed).await;
        handed.told()
    }

    async fn on_fetch_response(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        req: Request,
    ) -> Result<ActorHttpResponse> {
        Ok(self.serve(&ctx, req).await)
    }

    async fn on_websocket(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        ws: WebSocket,
        _req: Request,
    ) -> Result<()> {
        if !matches!(self.home.now().await.as_ref(), Standing::Main(_)) {
            ws.close(Some(1008), Some("live updates are off".to_owned()))
                .await;
        } else if let Some(live) = self.live.clone() {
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
        let standing = self.home.now().await;
        let main = match standing.as_ref() {
            Standing::Main(main) => main,
            Standing::Uncertified(retry) => return wait_for_certificate(&ctx, retry).await,
            Standing::Preview | Standing::Refused => return Ok(()),
        };
        let wake = self.alarm.enter();
        let now = self
            .alarm
            .or_call_back(&ctx, main, self.wake_time(&ctx))
            .await?;
        let this = Arc::clone(&self);
        let wake_ctx = ctx.clone();
        let fired = self
            .alarm
            .fire(
                &ctx,
                main,
                wake,
                i64::try_from(now).unwrap_or(i64::MAX),
                move |delivery| async move {
                    let failed = u32::try_from(delivery.retry_count).unwrap_or(0);
                    this.failed_wakes.store(failed, Ordering::Release);
                    this.deliver_due_timers(&wake_ctx, now).await
                },
            )
            .await;
        let failed = match self.alarm.failed_wakes(&ctx).await {
            Ok(failed) => failed,
            Err(_unread) => self
                .failed_wakes
                .load(Ordering::Acquire)
                .saturating_add(u32::from(fired.is_err())),
        };
        self.failed_wakes.store(failed, Ordering::Release);
        let armed = fired.is_ok() || self.alarm.is_set().await;
        let _told = self
            .cell
            .call(move |slot| {
                if let Some(runtime) = &slot.runtime {
                    runtime.timers().resume(failed);
                    runtime.timers().alarm_set(armed);
                }
            })
            .await;
        fired
    }
}

impl CellActor {
    async fn watch_timers(self: &Arc<Self>, ctx: &Ctx<Self>, main: &MainExecution) -> Result<()> {
        self.watching
            .get_or_try_init(|| async {
                self.failed_wakes
                    .store(self.alarm.failed_wakes(ctx).await?, Ordering::Release);
                let actor = Arc::downgrade(self);
                self.alarm
                    .start(ctx, main, move || {
                        let actor = actor.upgrade();
                        async move {
                            match actor {
                                Some(actor) => actor.next_timer().await,
                                None => Ok(None),
                            }
                        }
                    })
                    .await
            })
            .await
            .copied()
    }

    async fn serve_home(self: &Arc<Self>, ctx: &Ctx<Self>, req: &mut Request) -> Result<Response> {
        let answer = match home_certificate(req).await {
            Ok(certificate) => {
                let fence = |from: String| async move {
                    let _fenced = self
                        .fence_work(ctx, format!("operator: rehome from {from}"))
                        .await?;
                    Ok(())
                };
                self.home.answer(ctx, certificate, fence).await?
            }
            Err(refused) => return Ok(*refused),
        };
        if let Standing::Main(main) = self.home.now().await.as_ref() {
            self.watch_timers(ctx, main).await?;
        }
        host_answer(answer.as_ref())
    }

    async fn serve_forks(
        &self,
        ctx: &Ctx<Self>,
        main: &MainExecution,
        req: &mut Request,
    ) -> Result<Response> {
        if req.method() == http::Method::GET {
            return host_answer(Some(&self.forks.list(ctx, main).await?));
        }
        if let Some(refused) = collect_body(req, HOST_BODY_BYTES).await {
            return Ok(refused);
        }
        host_answer(self.forks.take(ctx, main, req.body()).await?.as_ref())
    }

    async fn fence_work(&self, ctx: &Ctx<Self>, operator: String) -> Result<u64> {
        if !crate::work_fence::has_work(ctx).await? {
            return Ok(0);
        }
        let Some(scope) = scope_from_actor_key(ctx.key()) else {
            anyhow::bail!("the cell has no readable key");
        };
        self.cell
            .call(move |slot| -> Result<u64, String> {
                runtime_on_slot(slot, scope, now_ms())
                    .and_then(|runtime| runtime.fence_external_work(&operator))
                    .map_err(|refusal| refusal.code)
            })
            .await?
            .map_err(|code| anyhow::anyhow!("the open work was not fenced: {code}"))
    }

    async fn serve_work_fence(&self, ctx: &Ctx<Self>, req: &mut Request) -> Result<Response> {
        if let Some(refused) = collect_body(req, HOST_BODY_BYTES).await {
            return Ok(refused);
        }
        let Some(order) = crate::work_fence::ordered(ctx, req.body(), now_ms()) else {
            return host_answer(None::<&crate::work_fence::WorkFenced>);
        };
        let count = self
            .fence_work(ctx, format!("operator: {}", order.operator))
            .await?;
        host_answer(Some(&crate::work_fence::fenced(count)))
    }

    async fn resolve_alarm_scope(&self, ctx: &Ctx<Self>) -> Result<Option<CellScope>> {
        let stored = self.alarm.scope(ctx).await?;
        Ok(alarm_scope(ctx.key(), stored.as_deref()))
    }

    async fn wake_time(&self, ctx: &Ctx<Self>) -> Result<u64> {
        let now = now_ms();
        let expected = self.alarm.get(ctx).await?;
        if expected
            .and_then(|at| u64::try_from(at).ok())
            .is_some_and(|at| jumped_ahead(now, at, CLOCK_JUMP_MS))
        {
            tokio::time::sleep(Duration::from_millis(ASK_AGAIN_MS)).await;
            return Ok(agreed_time(now, now_ms()));
        }
        Ok(now)
    }

    async fn deliver_due_timers(&self, ctx: &Ctx<Self>, now: u64) -> Result<Option<i64>> {
        let Some(scope) = self.resolve_alarm_scope(ctx).await? else {
            anyhow::bail!("timer delivery failed: the cell has no stored scope");
        };
        let mut next = None;
        for _turn in 0..TURNS_PER_WAKE {
            next = self.run_timer_turn(scope.clone(), now).await?;
            if next.is_none_or(|at| at > now) {
                break;
            }
        }
        Ok(next.map(|at| i64::try_from(at).unwrap_or(i64::MAX)))
    }

    pub(crate) async fn standing(&self) -> Arc<Standing> {
        self.home.now().await
    }

    pub(crate) async fn search_changes(
        &self,
        ctx: &Ctx<Self>,
        _main: &MainExecution,
        followed: Option<Followed>,
    ) -> Result<SearchChanges> {
        let Some(scope) = scope_from_actor_key(ctx.key()) else {
            anyhow::bail!("the cell has no readable key");
        };
        self.cell
            .call(move |slot| -> Result<SearchChanges, String> {
                runtime_on_slot(slot, scope, now_ms())
                    .and_then(|runtime| runtime.search_changes(followed.as_ref()))
                    .map_err(|refusal| refusal.code)
            })
            .await?
            .map_err(anyhow::Error::msg)
    }

    async fn run_timer_turn(&self, scope: CellScope, now: u64) -> Result<Option<u64>> {
        let live = self.live.clone();
        let failed = self.failed_wakes.load(Ordering::Acquire);
        self.cell
            .call_announced(move |slot| -> Result<Option<u64>, String> {
                let runtime = runtime_on_slot(slot, scope, now).map_err(|refusal| refusal.code)?;
                runtime.timers().resume(failed);
                let turn = waking(live.as_deref(), runtime, None, |runtime| {
                    runtime.run_timer_turn(now)
                });
                let _failures = runtime.timers().report(turn.is_ok());
                Ok(turn.map_err(|refusal| refusal.code)?.next)
            })
            .await
            .map_err(|gone| anyhow::anyhow!("timer delivery failed: {gone}"))?
            .map_err(|code| anyhow::anyhow!("timer delivery failed: {code}"))
    }

    async fn next_timer(&self) -> Result<Option<i64>> {
        let now = now_ms();
        let next = self
            .cell
            .call_announced(move |slot| {
                next_known(slot.runtime.as_deref(), now, |runtime| {
                    let _advanced = runtime.advance_clock_to(now);
                    next_timer_on(runtime, now)
                })
            })
            .await?;
        Ok(next.map(|at| i64::try_from(at).unwrap_or(i64::MAX)))
    }

    async fn arm_next_timer(
        &self,
        ctx: &Ctx<Self>,
        main: &MainExecution,
        scope: &CellScope,
        next_at: u64,
    ) -> bool {
        let kept = self.alarm.keep_scope(ctx, main, &stored_scope(scope)).await;
        if let Err(err) = &kept {
            tracing::warn!(error = %err, "failed persisting alarm scope");
        }
        let at = i64::try_from(next_at).unwrap_or(i64::MAX);
        let armed = self.alarm.set_earliest(ctx, main, at).await;
        if let Err(err) = &armed {
            tracing::warn!(error = %err, at, "failed arming durable timer alarm");
        }
        let worked = kept.is_ok() && armed.is_ok();
        let _told = self
            .cell
            .call(move |slot| {
                if let Some(runtime) = &slot.runtime {
                    runtime.timers().alarm_set(worked);
                }
            })
            .await;
        worked
    }

    fn guard(
        &self,
        ctx: &Ctx<Self>,
        main: &MainExecution,
        scope: &CellScope,
    ) -> impl FnOnce(&Handle) -> Result<Covered> + Send + 'static {
        let guarded = self.alarm.guard(ctx, main, stored_scope(scope));
        move |handle| handle.block_on(guarded)
    }

    async fn serve(self: &Arc<Self>, ctx: &Ctx<Self>, mut req: Request) -> ActorHttpResponse {
        if req.uri().path() == crate::home::HOME_PATH {
            return match self.serve_home(ctx, &mut req).await {
                Ok(response) => response.into(),
                Err(error) => {
                    unavailable_rivet(&format!("the cell cannot answer for its home: {error:#}"))
                        .into()
                }
            };
        }
        let standing = self.home.now().await;
        if req.uri().path() == crate::work_fence::WORK_FENCE_PATH
            && matches!(
                standing.as_ref(),
                Standing::Main(_) | Standing::Uncertified(_)
            )
        {
            return match self.serve_work_fence(ctx, &mut req).await {
                Ok(response) => response.into(),
                Err(error) => {
                    unavailable_rivet(&format!("the cell cannot fence its work: {error:#}")).into()
                }
            };
        }
        let main = match standing.as_ref() {
            Standing::Main(main) => main,
            Standing::Uncertified(_) => {
                return unavailable_rivet("the cell waits for its certificate").into();
            }
            Standing::Preview | Standing::Refused => {
                return into_rivet_response(HttpResponse::refusal(&norn_api::authz::read_denied()))
                    .into();
            }
        };
        if req.uri().path() == FORKS_PATH {
            return match self.serve_forks(ctx, main, &mut req).await {
                Ok(response) => response.into(),
                Err(error) => {
                    unavailable_rivet(&format!("the cell cannot answer for its forks: {error:#}"))
                        .into()
                }
            };
        }
        self.serve_http(ctx, main, req).await
    }

    async fn asked_by(
        &self,
        http_req: &HttpRequest,
        scope: &CellScope,
        now: u64,
    ) -> Result<Option<SignedIn>, Refusal> {
        if norn_api::route_table::is_public_health(&http_req.method, &http_req.path) {
            return Ok(None);
        }
        let now_secs = Duration::from_millis(now).as_secs();
        let lease = self
            .resolver
            .lease_async(http_req, scope, (now_secs, LeaseEnd::WithLeeway))
            .await?;
        Ok(Some(lease.who().clone()))
    }

    async fn serve_http(
        self: &Arc<Self>,
        ctx: &Ctx<Self>,
        main: &MainExecution,
        mut req: Request,
    ) -> ActorHttpResponse {
        let method = req.method().as_str().to_owned();
        let raw_path = req.uri().path().to_owned();
        let query = req.uri().query().unwrap_or_default().to_owned();
        let limit = norn_api::route_table::max_body_bytes(&method, &raw_path);
        let reserve = wire_charge(req.body().len(), req.has_body_stream(), limit);
        let Some(ingress_permit) = global_ingress_budget().try_acquire(reserve) else {
            return overloaded_response("runner ingress byte budget saturated").into();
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
        let is_mutating = method != "GET"
            && method != "HEAD"
            && !(method == "POST" && raw_path == crate::access::PROJECTIONS);
        let http_req = HttpRequest {
            method,
            path: raw_path,
            query,
            headers,
            body,
        };
        let expansion = match expansion_charge(&http_req) {
            Ok(bytes) => bytes,
            Err(refusal) => return into_rivet_response(HttpResponse::refusal(&refusal)).into(),
        };
        let asked_by = match self.asked_by(&http_req, &scope, now_ms()).await {
            Ok(asked_by) => asked_by,
            Err(refusal) => return into_rivet_response(HttpResponse::refusal(&refusal)).into(),
        };
        let actor = asked_by.as_ref().and_then(SignedIn::actor);
        let Some(place) = self.cell.enter(actor.map(Arc::as_ref)) else {
            return overloaded_response("too many requests are waiting").into();
        };
        let scope_for_alarm = scope.clone();
        let may_commit = is_mutating
            || norn_api::route_table::effect(&http_req.method, &http_req.path)
                == Some(norn_api::route_table::RouteEffect::Commits);
        let live = self.live.clone().filter(|_| may_commit);
        let failed_wakes = self.failed_wakes.load(Ordering::Acquire);
        let installing =
            norn_api::route_table::installing(&http_req.method, &http_req.path).is_some();
        let announced = installing.then(|| self.cell.announce());
        let guard = self.guard(ctx, main, &scope);
        let save = self.cell.call_as(
            announced,
            place.until_served(move |slot: &mut crate::thread::Slot| {
                let _ingress_permit = ingress_permit;
                let _expansion_permit = match reserve_expansion(expansion) {
                    Ok(permit) => permit,
                    Err(message) => return (overloaded(message), None),
                };
                dispatch_on_slot(
                    slot,
                    (scope, failed_wakes),
                    &http_req,
                    asked_by.as_ref(),
                    now_ms(),
                    is_mutating,
                    (live.as_deref(), guard),
                )
            }),
        );
        let arm = |(response, next_due): (HttpResponse, Option<u64>)| async move {
            let Some(at) = next_due else {
                return (response, Arming::NotAsked);
            };
            if self.arm_next_timer(ctx, main, &scope_for_alarm, at).await {
                (response, Arming::Settled)
            } else {
                (response, Arming::Failed)
            }
        };
        let response = self
            .alarm
            .saving(save, |_gone| false, arm)
            .await
            .unwrap_or_else(|_gone| unavailable_response("cell worker unavailable"));
        into_rivet_response(response).into()
    }
}

pub(crate) fn runtime_on_slot(
    slot: &mut crate::thread::Slot,
    scope: CellScope,
    now: u64,
) -> Result<&CellRuntime<crate::engine::RivetEngine>, Refusal> {
    if slot
        .runtime
        .as_ref()
        .is_some_and(|runtime| runtime.scope() != &scope)
    {
        return Err(norn_api::authz::read_denied());
    }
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
        slot.runtime = Some(Box::new(
            CellRuntime::open_engine(slot.open_engine(), scope, now, &packs, None)?
                .with_pseudonym_secret(PSEUDONYMS.get()),
        ));
        slot.unasked = true;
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

fn next_timer_on(runtime: &CellRuntime<crate::engine::RivetEngine>, now: u64) -> Option<u64> {
    let next = runtime.next_timer_wake().unwrap_or_else(|_refusal| {
        Some(now.saturating_add(norn_api::actions::timers::MAX_STUCK_RETRY_MS))
    });
    if next.is_none() {
        runtime.timers().alarm_set(true);
    }
    next
}

fn answer(
    runtime: &CellRuntime<crate::engine::RivetEngine>,
    ready: &Ready<'_>,
    actor: Option<&norn_api::LocalActor>,
) -> HttpResponse {
    let http_req = ready.request();
    if http_req.method == "POST" && http_req.path == crate::access::PROJECTIONS {
        runtime
            .project_batch(http_req, actor)
            .unwrap_or_else(|error| HttpResponse::refusal(&error))
    } else if http_req.method == "GET" && http_req.path == crate::access::ADMISSION {
        runtime
            .admission(actor)
            .unwrap_or_else(|error| HttpResponse::refusal(&error))
    } else {
        runtime.dispatch(http_req, actor)
    }
}

fn dispatch_on_slot(
    slot: &mut crate::thread::Slot,
    (scope, failed_wakes): (CellScope, u32),
    http_req: &HttpRequest,
    asked_by: Option<&SignedIn>,
    now: u64,
    is_mutating: bool,
    (live, guard): (Option<&Live>, impl FnOnce(&Handle) -> Result<Covered>),
) -> (HttpResponse, Option<u64>) {
    let handle = slot.handle.clone();
    if let Err(refusal) = runtime_on_slot(slot, scope, now) {
        return (HttpResponse::refusal(&refusal), None);
    }
    let opening = std::mem::take(&mut slot.unasked);
    let Some(runtime) = slot.runtime.as_ref() else {
        return (unavailable_response("cell unavailable"), None);
    };
    if opening {
        runtime.timers().resume(failed_wakes);
        let _looked = runtime.next_timer_wake();
    }
    let ready = ready(http_req, || runtime.needs_timers().ok(), || guard(&handle));
    let was_refusing = std::mem::replace(&mut slot.refusing, ready.is_err());
    let ready = match ready {
        Ok(ready) => ready,
        Err(error) => {
            let reason = format!(
                "did not start a request: the wake that covers its timers isn't stored: {error:#}"
            );
            if let Some(reason) = crate::ignored_rule::at_open(!was_refusing, &reason) {
                tracing::warn!("{reason}");
            }
            return (unarmed_response(), None);
        }
    };
    let writer = asked_by.and_then(SignedIn::actor);
    let writer = writer.map(|actor| actor.user_id.as_str());
    let resp = waking(live, runtime, writer, |runtime| match asked_by {
        Some(who) => who.ask(|actor| answer(runtime, &ready, actor)),
        None => answer(runtime, &ready, None),
    });
    let next_due = if is_mutating || opening || runtime.timers().needs_alarm() {
        next_timer_on(runtime, now)
    } else {
        None
    };
    (resp, next_due)
}

#[must_use]
#[doc = "`pub fn actor_key_matches_scope(key: &[rivetkit::ActorKeySegment], scope: &CellScope) -> bool`"]
pub fn actor_key_matches_scope(key: &[rivetkit::ActorKeySegment], scope: &CellScope) -> bool {
    let Some(rivetkit::ActorKeySegment::String(value)) = key.first() else {
        return false;
    };
    crate::live_delivery::names_one_cell(key.len(), value, &cell_key(scope))
        && !scope.org_id.contains('/')
        && !scope.environment_id.contains('/')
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

fn unavailable_rivet(message: &str) -> Response {
    into_rivet_response(unavailable_response(message))
}

fn overloaded_response(message: &str) -> Response {
    into_rivet_response(overloaded(message))
}

fn overloaded(message: &str) -> HttpResponse {
    HttpResponse::json(
        503,
        json!({
            "format": "norn/refusal@2",
            "code": "host.overloaded",
            "message": message,
            "explanation": "retry with backoff",
            "retryable": true,
        })
        .to_string(),
    )
}

fn unarmed_response() -> HttpResponse {
    HttpResponse::json(
        503,
        json!({
            "format": "norn/refusal@2",
            "code": "host.unavailable",
            "message": "the wake for this cell's timers could not be stored",
            "explanation": "this request was not started; send it again",
            "retryable": true,
        })
        .to_string(),
    )
}

fn stored_scope(scope: &CellScope) -> String {
    json!([scope.org_id, scope.environment_id]).to_string()
}

fn unavailable_response(message: &str) -> HttpResponse {
    HttpResponse::json(
        503,
        json!({ "code": "host.unavailable", "message": message }).to_string(),
    )
}

#[must_use]
#[doc = "`pub fn alarm_scope(key: &[rivetkit::ActorKeySegment], stored: Option<&str>) -> Option<CellScope>`"]
pub fn alarm_scope(key: &[rivetkit::ActorKeySegment], stored: Option<&str>) -> Option<CellScope> {
    let scope = match stored {
        Some(raw) => {
            let [org_id, environment_id] = serde_json::from_str::<[String; 2]>(raw).ok()?;
            let scope = CellScope {
                org_id,
                environment_id,
            };
            scope
                .admit(Some(&scope.org_id), Some(&scope.environment_id))
                .ok()?;
            scope
        }
        None => scope_from_actor_key(key)?,
    };
    actor_key_matches_scope(key, &scope).then_some(scope)
}

fn scope_from_actor_key(key: &[rivetkit::ActorKeySegment]) -> Option<CellScope> {
    let [rivetkit::ActorKeySegment::String(raw)] = key else {
        return None;
    };
    parse_scope_pair(raw).ok()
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

const HOST_BODY_BYTES: usize = 16 * 1024;

pub(crate) async fn home_certificate(req: &mut Request) -> Result<Option<&[u8]>, Box<Response>> {
    if req.method() != http::Method::POST {
        return Ok(None);
    }
    match collect_body(req, HOST_BODY_BYTES).await {
        Some(refused) => Err(Box::new(refused)),
        None => Ok(Some(req.body())),
    }
}

pub(crate) fn host_answer(answer: Option<&impl Serialize>) -> Result<Response> {
    Ok(into_rivet_response(match answer {
        Some(answer) => HttpResponse::json(200, crate::home::written(answer)?),
        None => HttpResponse::refusal(&norn_api::authz::read_denied()),
    }))
}

fn wire_charge(buffered: usize, streamed: bool, limit: usize) -> usize {
    if streamed {
        limit
    } else {
        buffered.max(1).min(limit)
    }
}

fn reserve_expansion(
    bytes: Option<usize>,
) -> Result<Option<crate::thread::IngressPermit>, &'static str> {
    bytes
        .map(|size| {
            global_ingress_budget()
                .try_acquire(size)
                .ok_or("runner ingress byte budget saturated")
        })
        .transpose()
}

fn expansion_charge(request: &HttpRequest) -> Result<Option<usize>, Refusal> {
    if request.method == "POST"
        && matches!(
            request.path.as_str(),
            norn_api::cell_definitions::PLAN_PATH | norn_api::cell_definitions::APPLY_PATH
        )
        && norn_api::runtime::delta::encoded(request)?
    {
        Ok(Some(
            norn_api::route_table::DEFINITION_CHANGE_MAX_BODY_BYTES,
        ))
    } else {
        Ok(None)
    }
}

#[test]
fn streamed_definitions_reserve_the_wire_limit_and_decoded_space() -> Result<()> {
    use norn_api::route_table::DEFINITION_CHANGE_MAX_BODY_BYTES as LIMIT;
    use norn_api::runtime::delta::CODING;
    crate::check_oracle([0, 1, 4096, LIMIT], |initial| {
        assert_eq!(wire_charge(initial, true, LIMIT), LIMIT);
        assert_eq!(wire_charge(initial, false, LIMIT), initial.max(1));
        for path in [
            norn_api::cell_definitions::PLAN_PATH,
            norn_api::cell_definitions::APPLY_PATH,
        ] {
            let mut request = HttpRequest {
                method: "POST".into(),
                path: path.into(),
                ..HttpRequest::default()
            };
            assert!(matches!(expansion_charge(&request), Ok(None)));
            let key = "content-encoding";
            request.headers.insert(key.into(), vec!["identity".into()]);
            assert!(matches!(expansion_charge(&request), Ok(None)));
            request.headers.insert(key.into(), vec![CODING.into()]);
            assert!(matches!(expansion_charge(&request), Ok(Some(LIMIT))));
            for invalid in [vec!["other".into()], vec![CODING.into(), "identity".into()]] {
                request.headers.insert(key.into(), invalid);
                assert!(expansion_charge(&request).is_err());
            }
        }
        Ok(())
    })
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
