//! Per-actor FIFO cell execution slot over bounded `spawn_blocking` workers
//! plus global byte-weighted HTTP ingress admission control.
//!
//! Replacing the previous 8 static OS threads (`id % 8`) eliminates cross-actor
//! head-of-line blocking and unlocks `sqlite-embedded`'s 256-thread worker pool
//! while keeping every actor's own operations strictly serialized via its
//! per-actor [`tokio::sync::Mutex<Slot>`].

use std::panic::AssertUnwindSafe;
use std::sync::{Arc, OnceLock};

use norn_api::CellRuntime;
use norn_cell::engine::SqlEngine as _;
use rivetkit::SqliteDb;
use tokio::runtime::Handle;
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};

use crate::config::{DEFAULT_GLOBAL_INGRESS_BYTES, MAX_CONCURRENT_CELL_OPS, MAX_PENDING_PER_ACTOR};
use crate::engine::RivetEngine;

/// Per-actor state serialized by the actor's async FIFO mutex.
pub struct Slot {
    /// Opened cell runtime, lazily initialized on first scoped request and
    /// evicted on [`CellThread::evict_and_shrink`] (`Actor::on_sleep`).
    pub runtime: Option<CellRuntime<RivetEngine>>,
    db: SqliteDb,
    handle: Handle,
    checkpoint_key: Option<norn_cell::CheckpointKey>,
}

impl Slot {
    /// Open a fresh [`RivetEngine`] over this actor's SQLite database.
    #[must_use]
    pub fn open_engine(&self) -> RivetEngine {
        RivetEngine::new(self.db.clone(), self.handle.clone())
            .with_checkpoint_key(self.checkpoint_key)
    }
}

fn global_workers() -> &'static Arc<Semaphore> {
    static WORKERS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    WORKERS.get_or_init(|| Arc::new(Semaphore::new(MAX_CONCURRENT_CELL_OPS)))
}

/// Process-wide byte-weighted HTTP ingress budget guarding total buffered
/// request body bytes across all concurrent actors on one runner.
pub struct IngressBudget {
    permits: Arc<Semaphore>,
    capacity: usize,
}

/// Held reservation against [`IngressBudget`]; releases its byte permits on drop.
pub struct IngressPermit {
    _permit: OwnedSemaphorePermit,
}

impl IngressBudget {
    /// Create a byte budget capped at `max_bytes`.
    #[must_use]
    pub fn new(max_bytes: usize) -> Self {
        let capped = max_bytes.min(usize::try_from(u32::MAX).unwrap_or(usize::MAX));
        Self {
            permits: Arc::new(Semaphore::new(capped)),
            capacity: capped,
        }
    }

    /// Reserve `bytes` (minimum 1) without blocking, returning `None` when the
    /// runner's global ingress byte budget is saturated.
    #[must_use]
    pub fn try_acquire(&self, bytes: usize) -> Option<IngressPermit> {
        let want = bytes.clamp(1, self.capacity);
        let count = u32::try_from(want).ok()?;
        let permit = Arc::clone(&self.permits)
            .try_acquire_many_owned(count)
            .ok()?;
        Some(IngressPermit { _permit: permit })
    }
}

/// Process-wide singleton HTTP ingress byte budget.
#[must_use]
pub fn global_ingress_budget() -> &'static IngressBudget {
    static BUDGET: OnceLock<IngressBudget> = OnceLock::new();
    BUDGET.get_or_init(|| IngressBudget::new(DEFAULT_GLOBAL_INGRESS_BYTES))
}

/// Why a cell call did not answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellGone {
    /// The call panicked; the runtime slot was reset.
    Panicked,
    /// The worker task stopped or was cancelled.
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

/// Per-actor handle serializing synchronous [`CellRuntime<RivetEngine>`] work
/// onto Tokio's bounded blocking thread pool.
pub struct CellThread {
    slot: Arc<Mutex<Slot>>,
    pending: Arc<Semaphore>,
}

impl CellThread {
    /// Create a new per-actor cell slot.
    ///
    /// # Errors
    /// Infallible in the current implementation; keeps [`std::io::Result`] for
    /// API compatibility.
    pub fn spawn(
        db: SqliteDb,
        handle: Handle,
        checkpoint_key: Option<norn_cell::CheckpointKey>,
    ) -> std::io::Result<Self> {
        Ok(Self {
            slot: Arc::new(Mutex::new(Slot {
                runtime: None,
                db,
                handle,
                checkpoint_key,
            })),
            pending: Arc::new(Semaphore::new(MAX_PENDING_PER_ACTOR)),
        })
    }

    /// Execute `f` synchronously on Tokio's blocking pool while holding this
    /// actor's FIFO slot mutex and one global concurrency permit.
    ///
    /// # Errors
    /// Returns [`CellGone`] if the task stopped or panicked.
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
        tokio::task::spawn_blocking(move || {
            std::panic::catch_unwind(AssertUnwindSafe(|| f(&mut slot))).map_err(|_panic| {
                slot.runtime = None;
                CellGone::Panicked
            })
        })
        .await
        .map_err(|_join| CellGone::Stopped)?
    }

    /// Evict this actor's resident [`CellRuntime`] and invoke
    /// `PRAGMA shrink_memory` on its SQLite handle (called on `Actor::on_sleep`).
    pub async fn evict_and_shrink(&self) {
        let _ignored = self
            .call(|slot| {
                if let Some(runtime) = slot.runtime.take() {
                    runtime.shrink_memory();
                    drop(runtime);
                }
                let engine = slot.open_engine();
                engine.shrink_memory();
            })
            .await;
    }
}
