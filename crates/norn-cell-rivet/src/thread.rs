use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use norn_api::CellRuntime;
use norn_api::http_server::PrincipalResolver;
#[doc = "`pub use norn_api::store_share::CellGone`"]
pub use norn_api::store_share::CellGone;
use norn_api::store_share::{Announced, Held, Kept, Line, Workers, lock_and_check};
use norn_cell::engine::SqlEngine as _;
use norn_cell::{CheckedHistories, CheckedHistory, ProofStep};
use rivetkit::SqliteDb;
use tokio::runtime::Handle;
use tokio::sync::{Mutex, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};

use crate::alarm::HandedOver;
use crate::config::{DEFAULT_GLOBAL_INGRESS_BYTES, MAX_CONCURRENT_CELL_OPS, MAX_PENDING_PER_ACTOR};
use crate::engine::RivetEngine;

const MAX_CONCURRENT_EXTRA_TURNS: usize = MAX_CONCURRENT_CELL_OPS / 4;
const MAX_KEPT_HISTORIES: usize = 4_096;

#[doc = "`pub struct Slot`"]
pub struct Slot {
    #[doc = "`pub runtime: Option<CellRuntime<RivetEngine>>`"]
    pub runtime: Option<CellRuntime<RivetEngine>>,
    db: SqliteDb,
    handle: Handle,
}

impl Slot {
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

type LocalSlots = BTreeMap<String, Weak<Mutex<Held<Slot>>>>;

fn local_slots() -> &'static std::sync::Mutex<LocalSlots> {
    static SLOTS: OnceLock<std::sync::Mutex<LocalSlots>> = OnceLock::new();
    SLOTS.get_or_init(std::sync::Mutex::default)
}

pub(crate) async fn lock_for_publication(
    scope: &norn_api::scope::CellScope,
    check: impl FnOnce(&CellRuntime<RivetEngine>) -> bool + Send + 'static,
) -> Option<OwnedMutexGuard<Held<Slot>>> {
    let slot = local_slots()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&scope.key())
        .and_then(Weak::upgrade)?;
    let known = |slot: &Slot| {
        let runtime = slot.runtime.as_ref();
        runtime.is_some_and(|runtime| runtime.scope() == scope)
    };
    let check = move |slot: &Slot| {
        slot.runtime.as_ref().is_some_and(|runtime| {
            let _advanced = runtime.advance_clock_to(crate::actor::now_ms());
            check(runtime)
        })
    };
    lock_and_check(slot, Arc::clone(global_workers()), known, check).await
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
        self.runtime.as_ref().map(CellRuntime::installs)
    }

    fn next_turn(&self) -> Option<Duration> {
        self.runtime.as_ref()?.next_proof_turn()
    }

    fn turn(&self, waited: Duration) -> Option<ProofStep> {
        let runtime = self.runtime.as_ref()?;
        let _advanced = runtime.advance_clock_to(crate::actor::now_ms());
        Some(
            runtime
                .prove_next_records(waited)
                .unwrap_or(ProofStep::Paced),
        )
    }

    fn close(&mut self) {
        self.runtime = None;
    }
}

#[doc = "`pub struct CellThread`"]
pub struct CellThread {
    line: Line<Slot>,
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
        };
        let begun = Instant::now();
        let clock = Arc::new(move || begun.elapsed());
        Ok(Self {
            line: Line::new(slot, MAX_PENDING_PER_ACTOR, workers(), clock),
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
        let owner = self.line.owner();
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
            local_slots()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(runtime.scope().key(), owner);
        };
        self.line.call(f, then).await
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
        let owner = self.line.owner();
        let _ignored = self
            .call_announced(move |slot| {
                let history = slot.runtime.take().and_then(|runtime| {
                    let mut slots = local_slots().lock().unwrap_or_else(PoisonError::into_inner);
                    let key = runtime.scope().key();
                    if slots.get(&key).is_some_and(|weak| weak.ptr_eq(&owner)) {
                        slots.remove(&key);
                    }
                    drop(slots);
                    runtime.shrink_memory();
                    runtime.checked_history()
                });
                slot.engine().shrink_memory();
                slot.keep_history(history);
            })
            .await;
    }
}
