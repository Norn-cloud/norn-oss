use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Result;
use norn_api::auth_lease::LeaseEnd;
use norn_api::definition_changes::FrozenFork;
use norn_api::http_server::PrincipalResolver;
use norn_api::live::LiveCell as _;
use norn_api::personal::Fetched;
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
use crate::fork_entry::{FORK_ACCESS, ForkEntry, Received, receive};
use crate::fork_promotion::{DECISION_PATH, SETTLE_PATH, decides};
use crate::fork_registry::{FORKS_PATH, ForkRegistry};
use crate::home::{Home, MainExecution, Standing};
use crate::live::{Live, follow};
use crate::personal_text::{Sweep, Turned, dispatched, earliest, next_erasure_on, with_text};
use crate::search_follow::ReadSearchChanges;
use crate::thread::CellThread;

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
    pub(crate) forks: ForkRegistry,
    pub(crate) entry: ForkEntry,
    watching: tokio::sync::OnceCell<()>,
    failed_wakes: AtomicU32,
    pub(crate) resolver: Arc<PrincipalResolver>,
    live: Option<Arc<Live>>,
    pub(crate) erasing: tokio::sync::Mutex<Option<Sweep>>,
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
            entry: ForkEntry::default(),
            watching: tokio::sync::OnceCell::new(),
            failed_wakes: AtomicU32::new(0),
            live: live_updates().then(|| Arc::new(Live::new(Arc::clone(&resolver)))),
            resolver,
            erasing: tokio::sync::Mutex::new(None),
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
                    let timers = this.deliver_due_timers(&wake_ctx, now).await;
                    let erasure = match this.resolve_alarm_scope(&wake_ctx).await? {
                        Some(scope) => this.finish_erasures(&scope, now).await,
                        None => None,
                    };
                    let erasure = erasure.map(|at| i64::try_from(at).unwrap_or(i64::MAX));
                    timers.map(|next| match (next, erasure) {
                        (Some(next), Some(erasure)) => Some(next.min(erasure)),
                        (next, erasure) => next.or(erasure),
                    })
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
        let answer = self.forks.take(ctx, main, req.body()).await?;
        self.ends_changes_of(ctx, answer.as_ref()).await?;
        host_answer(answer.as_ref())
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
                let checked_at = slot.keys_checked;
                next_known(slot.runtime.as_deref(), now, |runtime| {
                    let _advanced = runtime.advance_clock_to(now);
                    earliest(
                        next_timer_on(runtime, now),
                        next_erasure_on(runtime, checked_at, now),
                    )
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
            Standing::Preview if req.uri().path() == SETTLE_PATH => {
                return self
                    .settle(ctx)
                    .await
                    .unwrap_or_else(|error| {
                        unavailable_rivet(&format!("the fork cannot settle: {error:#}"))
                    })
                    .into();
            }
            Standing::Preview => return self.serve_fork(ctx, req).await.into(),
            Standing::Refused => {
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
        if req.uri().path() == DECISION_PATH {
            return self
                .tell_decision(ctx, main, &mut req)
                .await
                .unwrap_or_else(|error| {
                    unavailable_rivet(&format!("the cell cannot decide for its fork: {error:#}"))
                })
                .into();
        }
        if req.uri().path() == norn_api::fork_rebase::SOURCE_PATH {
            return self
                .find_source(ctx, main, &mut req)
                .await
                .unwrap_or_else(|error| {
                    unavailable_rivet(&format!("the cell cannot reach that fork: {error:#}"))
                })
                .into();
        }
        self.serve_http(ctx, main, req).await
    }

    pub(crate) async fn asked_by(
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
        req: Request,
    ) -> ActorHttpResponse {
        let Received {
            request: http_req,
            scope,
            ..
        } = match receive(ctx, req).await {
            Ok(received) => received,
            Err(refused) => return (*refused).into(),
        };
        let asks = http_req.method == "POST"
            && [crate::access::PROJECTIONS, FORK_ACCESS].contains(&http_req.path.as_str());
        let is_mutating = !asks && !["GET", "HEAD"].contains(&http_req.method.as_str());
        let asked_by = match self.asked_by(&http_req, &scope, now_ms()).await {
            Ok(asked_by) => asked_by,
            Err(refusal) => return into_rivet_response(HttpResponse::refusal(&refusal)).into(),
        };
        if http_req.path == FORK_ACCESS
            && let Err(refused) = self.knows_fork(ctx, main, &http_req).await
        {
            return into_rivet_response(refused).into();
        }
        let frozen = match self
            .holds_fork_still(ctx, main, &scope, &http_req, asked_by.as_ref())
            .await
        {
            Ok(frozen) => frozen,
            Err(refused) => return into_rivet_response(*refused).into(),
        };
        let decides = decides(&http_req);
        let may_commit = is_mutating
            || norn_api::route_table::effect(&http_req.method, &http_req.path)
                == Some(norn_api::route_table::RouteEffect::Commits);
        let asked = Arc::new(AskedOf {
            request: http_req,
            frozen,
            asked_by,
            scope,
            is_mutating,
            may_commit,
        });
        let mut turned = self.take_request(ctx, main, &asked, Vec::new()).await;
        for _again in 0..KEY_ROUNDS {
            let asks = match &mut turned {
                Ok(turned) if turned.needs_keys() => std::mem::take(&mut turned.asks),
                Ok(_) | Err(_) => break,
            };
            turned = match self.fetch_keys(ctx, main, &asked.scope, asks).await {
                Ok(fetched) => self.take_request(ctx, main, &asked, fetched).await,
                Err(refused) => Ok(Turned::plain(refused)),
            };
        }
        let response = match turned {
            Ok(turned) => with_text(main, turned).await,
            Err(overloaded) => return (*overloaded).into(),
        };
        if decides {
            self.releases_fork(ctx, main, &response).await;
        }
        into_rivet_response(response).into()
    }
}

const KEY_ROUNDS: usize = 4;

struct AskedOf {
    request: HttpRequest,
    frozen: Option<(String, FrozenFork)>,
    asked_by: Option<SignedIn>,
    scope: CellScope,
    is_mutating: bool,
    may_commit: bool,
}

impl CellActor {
    async fn take_request(
        &self,
        ctx: &Ctx<Self>,
        main: &MainExecution,
        asked: &Arc<AskedOf>,
        fetched: Vec<Fetched>,
    ) -> Result<Turned, Box<Response>> {
        let actor = asked.asked_by.as_ref().and_then(SignedIn::actor);
        let Some(place) = self.cell.enter(actor.map(Arc::as_ref)) else {
            return Err(Box::new(overloaded_response(
                "too many requests are waiting",
            )));
        };
        let request = &asked.request;
        let live = self.live.clone().filter(|_| asked.may_commit);
        let failed_wakes = self.failed_wakes.load(Ordering::Acquire);
        let installing =
            norn_api::route_table::installing(&request.method, &request.path).is_some();
        let announced = installing.then(|| self.cell.announce());
        let guard = self.guard(ctx, main, &asked.scope);
        let on_slot = Arc::clone(asked);
        let save = self.cell.call_as(
            announced,
            place.until_served(move |slot: &mut crate::thread::Slot| {
                dispatch_on_slot(
                    slot,
                    (&on_slot, failed_wakes),
                    fetched,
                    (live.as_deref(), guard),
                )
            }),
        );
        let arm = |(turned, next_due): (Turned, Option<u64>)| async move {
            let Some(at) = next_due else {
                return (turned, Arming::NotAsked);
            };
            if self.arm_next_timer(ctx, main, &asked.scope, at).await {
                (turned, Arming::Settled)
            } else {
                (turned, Arming::Failed)
            }
        };
        Ok(self
            .alarm
            .saving(save, |_gone| false, arm)
            .await
            .unwrap_or_else(|_gone| Turned::plain(unavailable_response("cell worker unavailable"))))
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
    frozen: Option<&(String, FrozenFork)>,
    keys: (u64, Vec<Fetched>),
) -> Turned {
    let http_req = ready.request();
    Turned::plain(
        if http_req.method == "POST" && http_req.path == crate::access::PROJECTIONS {
            runtime
                .project_batch(http_req, actor)
                .unwrap_or_else(|error| HttpResponse::refusal(&error))
        } else if http_req.method == "GET" && http_req.path == crate::access::ADMISSION {
            runtime
                .admission(actor)
                .unwrap_or_else(|error| HttpResponse::refusal(&error))
        } else if http_req.method == "POST" && http_req.path == FORK_ACCESS {
            runtime.answer_fork_request(http_req, actor)
        } else if let Some((operation, frozen)) = frozen {
            runtime.review_fork(http_req, actor, operation, frozen)
        } else {
            return dispatched(runtime, http_req, actor, keys);
        },
    )
}

fn dispatch_on_slot(
    slot: &mut crate::thread::Slot,
    (asked, failed_wakes): (&AskedOf, u32),
    fetched: Vec<Fetched>,
    (live, guard): (Option<&Live>, impl FnOnce(&Handle) -> Result<Covered>),
) -> (Turned, Option<u64>) {
    let AskedOf {
        request: http_req,
        frozen,
        asked_by,
        scope,
        is_mutating,
        ..
    } = asked;
    let (now, frozen, asked_by) = (now_ms(), frozen.as_ref(), asked_by.as_ref());
    let handle = slot.handle.clone();
    if let Err(refusal) = runtime_on_slot(slot, scope.clone(), now) {
        return (Turned::plain(HttpResponse::refusal(&refusal)), None);
    }
    let checked_at = slot.keys_checked;
    let opening = std::mem::take(&mut slot.unasked);
    let Some(runtime) = slot.runtime.as_ref() else {
        return (
            Turned::plain(unavailable_response("cell unavailable")),
            None,
        );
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
            return (Turned::plain(unarmed_response()), None);
        }
    };
    let actor = asked_by.and_then(SignedIn::actor);
    let writer = actor.map(|actor| actor.user_id.as_str());
    let resp = waking(live, runtime, writer, |runtime| match asked_by {
        Some(who) => who.ask(|actor| match runtime.note_definer(actor) {
            Ok(()) => answer(runtime, &ready, actor, frozen, (checked_at, fetched)),
            Err(refusal) => Turned::plain(HttpResponse::refusal(&refusal)),
        }),
        None => answer(runtime, &ready, None, frozen, (checked_at, fetched)),
    });
    let next_due = if *is_mutating || opening || runtime.timers().needs_alarm() {
        earliest(
            next_timer_on(runtime, now),
            next_erasure_on(runtime, checked_at, now),
        )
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

pub(crate) fn collect_headers(header_map: &http::HeaderMap) -> BTreeMap<String, Vec<String>> {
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

pub(crate) fn overloaded_response(message: &str) -> Response {
    into_rivet_response(HttpResponse::json(
        503,
        json!({
            "format": "norn/refusal@2",
            "code": "host.overloaded",
            "message": message,
            "explanation": "retry with backoff",
            "retryable": true,
        })
        .to_string(),
    ))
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

pub(crate) fn unavailable_response(message: &str) -> HttpResponse {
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

pub(crate) async fn collect_body(req: &mut Request, limit: usize) -> Option<Response> {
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

pub(crate) fn into_rivet_response(resp: HttpResponse) -> Response {
    let headers: std::collections::HashMap<String, String> = resp.headers.into_iter().collect();
    Response::from_parts(resp.status, headers, resp.body.into_bytes())
        .unwrap_or_else(|_| Response::new(Vec::new()))
}
