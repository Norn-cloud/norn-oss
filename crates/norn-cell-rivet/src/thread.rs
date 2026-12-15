//! Dedicated FIFO worker pool owning each actor's [`CellRuntime<RivetEngine>`].

use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, mpsc};

use norn_api::CellRuntime;
use rivetkit::SqliteDb;
use tokio::runtime::Handle;
use tokio::sync::{Semaphore, oneshot};

use crate::engine::RivetEngine;

const WORKERS: usize = 8;
const MAX_PENDING_JOBS: usize = 1024;

/// Per-actor state owned on the cell worker thread.
pub struct Slot {
    /// Opened cell runtime, lazily initialized on first scoped request.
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

type WorkerJob = Box<dyn FnOnce(&mut BTreeMap<usize, Slot>) + Send>;

struct Pool {
    workers: Vec<mpsc::Sender<WorkerJob>>,
    next: AtomicUsize,
}

impl Pool {
    fn new() -> std::io::Result<Self> {
        let mut workers = Vec::with_capacity(WORKERS);
        for index in 0..WORKERS {
            let (send, receive) = mpsc::channel::<WorkerJob>();
            std::thread::Builder::new()
                .name(format!("norn-cell-{index}"))
                .spawn(move || {
                    let mut slots = BTreeMap::new();
                    for job in receive {
                        job(&mut slots);
                    }
                })?;
            workers.push(send);
        }
        Ok(Self {
            workers,
            next: AtomicUsize::new(0),
        })
    }

    fn register(
        &self,
        init: impl FnOnce() -> Slot + Send + 'static,
    ) -> std::io::Result<CellThread> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let worker = self
            .workers
            .get(id % WORKERS)
            .ok_or_else(|| std::io::Error::other("missing Cell worker"))?
            .clone();
        worker
            .send(Box::new(move |slots| {
                slots.insert(id, init());
            }))
            .map_err(|_stopped| std::io::Error::other("the Cell worker stopped"))?;
        Ok(CellThread {
            id,
            worker,
            pending: Arc::new(Semaphore::new(MAX_PENDING_JOBS)),
        })
    }
}

static POOL: OnceLock<std::io::Result<Pool>> = OnceLock::new();

/// Why a cell call did not answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellGone {
    /// The call panicked; the runtime slot was reset.
    Panicked,
    /// The worker thread stopped.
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

/// Actor handle to one FIFO slot on the cell worker pool.
pub struct CellThread {
    id: usize,
    worker: mpsc::Sender<WorkerJob>,
    pending: Arc<Semaphore>,
}

impl CellThread {
    /// Register a new cell slot on the shared worker pool.
    ///
    /// # Errors
    /// Fails if the worker pool cannot spawn threads.
    pub fn spawn(
        db: SqliteDb,
        handle: Handle,
        checkpoint_key: Option<norn_cell::CheckpointKey>,
    ) -> std::io::Result<Self> {
        let pool = POOL
            .get_or_init(Pool::new)
            .as_ref()
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        pool.register(move || Slot {
            runtime: None,
            db,
            handle,
            checkpoint_key,
        })
    }

    /// Execute `f` synchronously on this actor's dedicated worker slot.
    ///
    /// # Errors
    /// Returns [`CellGone`] if the worker stopped or panicked.
    pub async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Slot) -> T + Send + 'static,
    ) -> Result<T, CellGone> {
        let permit = Arc::clone(&self.pending)
            .acquire_owned()
            .await
            .map_err(|_closed| CellGone::Stopped)?;
        let (reply, answer) = oneshot::channel();
        let id = self.id;
        self.worker
            .send(Box::new(move |slots| {
                drop(permit);
                let Some(slot) = slots.get_mut(&id) else {
                    return;
                };
                let outcome =
                    std::panic::catch_unwind(AssertUnwindSafe(|| f(slot))).map_err(|_panic| {
                        slot.runtime = None;
                        CellGone::Panicked
                    });
                let _sent = reply.send(outcome);
            }))
            .map_err(|_stopped| CellGone::Stopped)?;
        answer.await.map_err(|_dropped| CellGone::Stopped)?
    }
}

impl Drop for CellThread {
    fn drop(&mut self) {
        let id = self.id;
        let _sent = self.worker.send(Box::new(move |slots| {
            slots.remove(&id);
        }));
    }
}
