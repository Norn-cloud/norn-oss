use std::sync::{Arc, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use norn_api::http_server::PrincipalResolver;
#[doc = "`pub use norn_api::store_share::CellGone`"]
pub use norn_api::store_share::CellGone;
use norn_api::store_share::{Announced, Gate, Kept, Line, News, Place, Turned, Workers};
use norn_api::{CellRuntime, LocalActor};
use norn_cell::engine::SqlEngine as _;
use norn_cell::{CheckedHistories, CheckedHistory, ProofStep};
use rivetkit::SqliteDb;
use tokio::runtime::Handle;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::actor::CellActor;
use crate::alarm::HandedOver;
use crate::config::{DEFAULT_GLOBAL_INGRESS_BYTES, MAX_CONCURRENT_CELL_OPS, MAX_PENDING_PER_ACTOR};
use crate::cover::WriteGate;
use crate::engine::RivetEngine;
use crate::live::Live;

const MAX_CONCURRENT_EXTRA_TURNS: usize = MAX_CONCURRENT_CELL_OPS / 4;
const MAX_PENDING_PER_PERSON: usize = 80;
const _: () = assert!(
    MAX_PENDING_PER_PERSON < MAX_PENDING_PER_ACTOR
        && MAX_PENDING_PER_ACTOR < <CellActor as rivetkit::Actor>::MAX_CONCURRENT_HTTP_CALLBACKS
);
const MAX_KEPT_HISTORIES: usize = 4_096;

#[doc = "`pub struct Slot`"]
pub struct Slot {
    #[doc = "`pub runtime: Option<Box<CellRuntime<RivetEngine>>>`"]
    pub runtime: Option<Box<CellRuntime<RivetEngine>>>,
    db: SqliteDb,
    pub(crate) handle: Handle,
    live: Weak<Live>,
    gate: Arc<WriteGate>,
    pub(crate) unasked: bool,
    pub(crate) refusing: bool,
}

const _: () = assert!(std::mem::size_of::<Slot>() < 4096);

impl Slot {
    pub(crate) fn tell_when_counted(&mut self, live: &Arc<Live>) {
        self.live = Arc::downgrade(live);
    }

    pub(crate) fn write_gate(&self) -> Arc<WriteGate> {
        Arc::clone(&self.gate)
    }

    #[must_use]
    #[doc = "`pub fn open_engine(&self) -> RivetEngine`"]
    pub fn open_engine(&self) -> RivetEngine {
        self.engine().resuming(self.take_history())
    }

    fn engine(&self) -> RivetEngine {
        RivetEngine::new(self.db.clone(), self.handle.clone())
    }

    fn actor_id(&self) -> Option<String> {
        self.db.runtime_config().ok().map(|config| config.actor_id)
    }

    fn take_history(&self) -> Option<CheckedHistory> {
        histories().take(&self.actor_id()?)
    }

    fn keep_history(&self, history: Option<CheckedHistory>) {
        if let Some((actor, history)) = self.actor_id().zip(history) {
            histories().keep(actor, history);
        }
    }
}

fn histories() -> std::sync::MutexGuard<'static, CheckedHistories> {
    static HISTORIES: std::sync::Mutex<CheckedHistories> =
        std::sync::Mutex::new(CheckedHistories::at_most(MAX_KEPT_HISTORIES));
    HISTORIES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn global_workers() -> &'static Arc<Semaphore> {
    static WORKERS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    WORKERS.get_or_init(|| Arc::new(Semaphore::new(MAX_CONCURRENT_CELL_OPS)))
}

#[doc = "`pub struct IngressBudget`"]
pub struct IngressBudget {
    permits: Arc<Semaphore>,
    capacity: usize,
}

#[doc = "`pub struct IngressPermit`"]
pub struct IngressPermit {
    _permit: OwnedSemaphorePermit,
}

impl IngressBudget {
    #[must_use]
    #[doc = "`pub fn new(max_bytes: usize) -> Self`"]
    pub fn new(max_bytes: usize) -> Self {
        let capped = max_bytes.min(usize::try_from(u32::MAX).unwrap_or(usize::MAX));
        Self {
            permits: Arc::new(Semaphore::new(capped)),
            capacity: capped,
        }
    }

    #[must_use]
    #[doc = "`pub fn try_acquire(&self, bytes: usize) -> Option<IngressPermit>`"]
    pub fn try_acquire(&self, bytes: usize) -> Option<IngressPermit> {
        let want = bytes.clamp(1, self.capacity);
        let count = u32::try_from(want).ok()?;
        let permit = Arc::clone(&self.permits)
            .try_acquire_many_owned(count)
            .ok()?;
        Some(IngressPermit { _permit: permit })
    }
}

#[must_use]
#[doc = "`pub fn global_ingress_budget() -> &'static IngressBudget`"]
pub fn global_ingress_budget() -> &'static IngressBudget {
    static BUDGET: OnceLock<IngressBudget> = OnceLock::new();
    BUDGET.get_or_init(|| IngressBudget::new(DEFAULT_GLOBAL_INGRESS_BYTES))
}

fn workers() -> Workers {
    static EXTRA: OnceLock<Arc<Semaphore>> = OnceLock::new();
    let extra = EXTRA.get_or_init(|| Arc::new(Semaphore::new(MAX_CONCURRENT_EXTRA_TURNS)));
    Workers {
        all: Arc::clone(global_workers()),
        extra: Arc::clone(extra),
    }
}

impl Kept for Slot {
    fn opened(&self) -> Option<u64> {
        self.runtime.as_deref().map(CellRuntime::installs)
    }

    fn next_turn(&self) -> Option<Duration> {
        self.runtime.as_ref()?.next_proof_turn()
    }

    fn turn(&self, waited: Duration) -> Turned {
        let Some(runtime) = self.runtime.as_ref() else {
            return Turned::Closed;
        };
        let now = runtime.advance_clock_to(crate::actor::now_ms());
        let Ok(step) = runtime.prove_next_records(waited, now) else {
            return Turned::Failed;
        };
        if step == ProofStep::Counted
            && let Some(live) = self.live.upgrade()
        {
            live.counted();
        }
        Turned::Did(step)
    }

    fn tell(&self, news: News) {
        let line = match news {
            News::Failed => "a step of the background record check failed",
            News::Ended => "the background record check has ended",
            News::EndedAfterFailures => {
                "the background record check has ended; some records may be unchecked"
            }
        };
        let Some(line) = crate::ignored_rule::at_open(true, line) else {
            return;
        };
        let actor = self.actor_id();
        if news == News::Ended {
            tracing::info!(actor, "{line}");
        } else {
            tracing::warn!(actor, "{line}");
        }
    }

    fn close(&mut self) {
        self.runtime = None;
    }
}

#[doc = "`pub struct CellThread`"]
pub struct CellThread {
    line: Line<Slot>,
    gate: Gate,
    resolver: Arc<PrincipalResolver>,
}

impl CellThread {
    #[doc = "`pub fn spawn(db: SqliteDb, handle: Handle, resolver: Arc<PrincipalResolver>) -> std::io::Result<Self>`\n\n# Errors\n\n`std::io::Result<Self>`"]
    pub fn spawn(
        db: SqliteDb,
        handle: Handle,
        resolver: Arc<PrincipalResolver>,
    ) -> std::io::Result<Self> {
        let slot = Slot {
            runtime: None,
            db,
            handle,
            live: Weak::new(),
            gate: Arc::default(),
            unasked: false,
            refusing: false,
        };
        let begun = Instant::now();
        let clock = Arc::new(move || begun.elapsed());
        Ok(Self {
            line: Line::new(slot, Semaphore::MAX_PERMITS, workers(), clock),
            gate: Gate::new(MAX_PENDING_PER_ACTOR, MAX_PENDING_PER_PERSON),
            resolver,
        })
    }

    #[must_use]
    #[doc = "`pub fn announce(&self) -> Announced`"]
    pub fn announce(&self) -> Announced {
        self.line.announce()
    }

    #[doc = "`pub async fn call<T: Send + 'static>(&self, f: impl FnOnce(&mut Slot) -> T + Send + 'static) -> Result<T, CellGone>`\n\n# Errors\n\n`Result<T, CellGone>`"]
    pub async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Slot) -> T + Send + 'static,
    ) -> Result<T, CellGone> {
        let resolver = Arc::clone(&self.resolver);
        let then = move |slot: &Slot, opening: bool| {
            let Some(runtime) = slot.runtime.as_ref().filter(|_| opening) else {
                return;
            };
            let ignored = runtime.ignored_rules().into_iter().map(|rule| {
                format!(
                    "an installed rule has no effect; correct the policy and install it again: {rule}"
                )
            });
            let unverified = resolver.accepts_unverified_callers(runtime.scope());
            let laws = runtime.laws_only_actions_decide();
            for line in ignored
                .chain(runtime.access_refusals(unverified))
                .chain(laws)
            {
                if let Some(line) = crate::ignored_rule::at_open(opening, &line) {
                    tracing::warn!("{line}");
                }
            }
        };
        self.line.call(f, then).await
    }

    pub(crate) fn enter(&self, actor: Option<&LocalActor>) -> Option<Place> {
        let signed_in = actor.filter(|actor| actor.verified);
        self.gate
            .enter(signed_in.map(|actor| actor.user_id.as_str()))
    }

    #[doc = "`pub async fn call_announced<T: Send + 'static>(&self, f: impl FnOnce(&mut Slot) -> T + Send + 'static) -> Result<T, CellGone>`\n\n# Errors\n\n`Result<T, CellGone>`"]
    pub async fn call_announced<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Slot) -> T + Send + 'static,
    ) -> Result<T, CellGone> {
        self.call_as(Some(self.announce()), f).await
    }

    pub(crate) async fn call_as<T: Send + 'static>(
        &self,
        announced: Option<Announced>,
        f: impl FnOnce(&mut Slot) -> T + Send + 'static,
    ) -> Result<T, CellGone> {
        self.call(Announced::until_served(announced, f)).await
    }

    #[doc = "`pub async fn evict_and_shrink(&self, _handed: &HandedOver)`"]
    pub async fn evict_and_shrink(&self, _handed: &HandedOver) {
        let _ignored = self
            .call_announced(move |slot| {
                let history = slot.runtime.take().and_then(|runtime| {
                    runtime.shrink_memory();
                    runtime.checked_history()
                });
                slot.engine().shrink_memory();
                slot.keep_history(history);
            })
            .await;
    }
}
