use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, PoisonError, Weak};
use std::time::Duration;

use norn_api::CellRuntime;
use norn_api::http_server::PrincipalResolver;
use norn_cell::ProofStep;
use norn_cell::engine::SqlEngine as _;
use rivetkit::SqliteDb;
use tokio::runtime::Handle;
use tokio::sync::{Mutex, Notify, OwnedSemaphorePermit, Semaphore};

use crate::config::{DEFAULT_GLOBAL_INGRESS_BYTES, MAX_CONCURRENT_CELL_OPS, MAX_PENDING_PER_ACTOR};
use crate::engine::RivetEngine;

#[doc = "`pub struct Slot`"]
pub struct Slot {
    #[doc = "`pub runtime: Option<CellRuntime<RivetEngine>>`"]
    pub runtime: Option<CellRuntime<RivetEngine>>,
    db: SqliteDb,
    handle: Handle,
    checkpoint_key: Option<norn_cell::CheckpointKey>,
}

impl Slot {
    #[must_use]
    #[doc = "`pub fn open_engine(&self) -> RivetEngine`"]
    pub fn open_engine(&self) -> RivetEngine {
        RivetEngine::new(self.db.clone(), self.handle.clone())
            .with_checkpoint_key(self.checkpoint_key)
    }
}

type LocalSlots = BTreeMap<String, Weak<Mutex<Slot>>>;

fn local_slots() -> &'static std::sync::Mutex<LocalSlots> {
    static SLOTS: OnceLock<std::sync::Mutex<LocalSlots>> = OnceLock::new();
    SLOTS.get_or_init(std::sync::Mutex::default)
}

pub(crate) async fn lock_for_publication(
    scope: &norn_api::scope::CellScope,
    check: impl FnOnce(&CellRuntime<RivetEngine>) -> bool + Send + 'static,
) -> Option<tokio::sync::OwnedMutexGuard<Slot>> {
    let slot = local_slots()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&scope.key())
        .and_then(Weak::upgrade)?;
    let guard = slot.lock_owned().await;
    if guard.runtime.as_ref()?.scope() != scope {
        return None;
    }
    let permit = Arc::clone(global_workers()).acquire_owned().await.ok()?;
    tokio::task::spawn_blocking(move || {
        let _worker = permit;
        let runtime = guard.runtime.as_ref()?;
        let _advanced = runtime.advance_clock_to(crate::actor::now_ms());
        check(runtime).then_some(guard)
    })
    .await
    .ok()
    .flatten()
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc = "`pub enum CellGone`"]
pub enum CellGone {
    #[doc = "`Panicked`"]
    Panicked,
    #[doc = "`Stopped`"]
    Stopped,
}

impl std::fmt::Display for CellGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Panicked => f.write_str("cell call panicked"),
            Self::Stopped => f.write_str("cell worker stopped"),
        }
    }
}

impl std::error::Error for CellGone {}

const PROVE_PACE: Duration = Duration::from_secs(1);
const PROVE_REST: Duration = Duration::from_secs(3_600);

struct Proving(Arc<AtomicBool>);

impl Drop for Proving {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

async fn prove_records(owner: Weak<Mutex<Slot>>, proving: Proving, wake: Arc<Notify>) {
    let _proving = proving;
    loop {
        let Some(slot) = owner.upgrade() else {
            return;
        };
        let slot = slot.lock_owned().await;
        let Ok(permit) = Arc::clone(global_workers()).acquire_owned().await else {
            return;
        };
        let step = tokio::task::spawn_blocking(move || {
            let _worker = permit;
            let runtime = slot.runtime.as_ref()?;
            let _advanced = runtime.advance_clock_to(crate::actor::now_ms());
            Some(runtime.prove_next_records().unwrap_or(ProofStep::Paced))
        })
        .await;
        let pause = match step {
            Ok(Some(ProofStep::More | ProofStep::Counted)) => {
                tokio::task::yield_now().await;
                continue;
            }
            Ok(Some(ProofStep::Paced)) => PROVE_PACE,
            Ok(Some(ProofStep::Rested)) => PROVE_REST,
            Ok(None) | Err(_) => return,
        };
        let _woken = tokio::time::timeout(pause, wake.notified()).await;
    }
}

#[doc = "`pub struct CellThread`"]
pub struct CellThread {
    slot: Arc<Mutex<Slot>>,
    pending: Arc<Semaphore>,
    proving: Arc<AtomicBool>,
    prove: Arc<Notify>,
    resolver: Arc<PrincipalResolver>,
}

impl CellThread {
    #[doc = "`pub fn spawn(db: SqliteDb, handle: Handle, checkpoint_key: Option<norn_cell::CheckpointKey>, resolver: Arc<PrincipalResolver>) -> std::io::Result<Self>`\n\n# Errors\n\n`std::io::Result<Self>`"]
    pub fn spawn(
        db: SqliteDb,
        handle: Handle,
        checkpoint_key: Option<norn_cell::CheckpointKey>,
        resolver: Arc<PrincipalResolver>,
    ) -> std::io::Result<Self> {
        Ok(Self {
            slot: Arc::new(Mutex::new(Slot {
                runtime: None,
                db,
                handle,
                checkpoint_key,
            })),
            pending: Arc::new(Semaphore::new(MAX_PENDING_PER_ACTOR)),
            proving: Arc::default(),
            prove: Arc::default(),
            resolver,
        })
    }

    #[doc = "`pub async fn call<T: Send + 'static>(&self, f: impl FnOnce(&mut Slot) -> T + Send + 'static) -> Result<T, CellGone>`\n\n# Errors\n\n`Result<T, CellGone>`"]
    pub async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Slot) -> T + Send + 'static,
    ) -> Result<T, CellGone> {
        let _pending_permit = Arc::clone(&self.pending)
            .acquire_owned()
            .await
            .map_err(|_closed| CellGone::Stopped)?;
        let mut slot = Arc::clone(&self.slot).lock_owned().await;
        let _worker_permit = Arc::clone(global_workers())
            .acquire_owned()
            .await
            .map_err(|_closed| CellGone::Stopped)?;
        let owner = Arc::downgrade(&self.slot);
        let prover = (
            Arc::downgrade(&self.slot),
            Arc::clone(&self.proving),
            Arc::clone(&self.prove),
        );
        let resolver = Arc::clone(&self.resolver);
        tokio::task::spawn_blocking(move || {
            let opening = slot.runtime.is_none();
            let result =
                std::panic::catch_unwind(AssertUnwindSafe(|| f(&mut slot))).map_err(|_panic| {
                    slot.runtime = None;
                    CellGone::Panicked
                });
            if opening && let Some(runtime) = &slot.runtime {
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
            }
            if slot
                .runtime
                .as_ref()
                .is_some_and(norn_api::CellRuntime::has_unproven_records)
            {
                let (slot, proving, wake) = prover;
                if proving.swap(true, Ordering::AcqRel) {
                    wake.notify_one();
                } else {
                    tokio::spawn(prove_records(slot, Proving(proving), wake));
                }
            }
            result
        })
        .await
        .map_err(|_join| CellGone::Stopped)?
    }

    #[doc = "`pub async fn evict_and_shrink(&self)`"]
    pub async fn evict_and_shrink(&self) {
        let owner = Arc::downgrade(&self.slot);
        let _ignored = self
            .call(move |slot| {
                if let Some(runtime) = slot.runtime.take() {
                    let mut slots = local_slots().lock().unwrap_or_else(PoisonError::into_inner);
                    let key = runtime.scope().key();
                    if slots.get(&key).is_some_and(|weak| weak.ptr_eq(&owner)) {
                        slots.remove(&key);
                    }
                    drop(slots);
                    runtime.shrink_memory();
                    drop(runtime);
                }
                let engine = slot.open_engine();
                engine.shrink_memory();
            })
            .await;
    }
}
