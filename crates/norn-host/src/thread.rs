//! Bounded FIFO worker pool for synchronous per-actor cell threads.
//!
//! Each actor receives one FIFO [`CellMailbox<S>`] pinned to a single OS worker
//! thread so synchronous [`norn_cell::engine::SqlEngine`] calls run off async
//! runtime workers without cross-thread movement. Panics are contained: the
//! caller receives [`CellGone::Panicked`], any open transaction rolls back as
//! the stack unwinds, and `reset` clears the slot so the next call reopens.

use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

use tokio::sync::{Semaphore, oneshot};

/// Maximum queued calls waiting for one actor's cell thread.
pub const MAX_PENDING_JOBS: usize = 1024;
/// Default number of OS worker threads in a [`CellPool`].
pub const DEFAULT_WORKERS: usize = 8;

type WorkerJob<S> = Box<dyn FnOnce(&mut BTreeMap<usize, S>) + Send>;

/// Why a cell call did not answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellGone {
    /// The call panicked; the cell reopens on the next call.
    Panicked,
    /// The thread has ended (the actor is stopping).
    Stopped,
}

impl std::fmt::Display for CellGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Panicked => "the cell call panicked",
            Self::Stopped => "the cell has stopped",
        })
    }
}

impl std::error::Error for CellGone {}

/// Fixed-size pool of OS worker threads hosting synchronous actor slots.
pub struct CellPool<S> {
    workers: Vec<mpsc::Sender<WorkerJob<S>>>,
    next: AtomicUsize,
}

impl<S> std::fmt::Debug for CellPool<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CellPool")
            .field("workers", &self.workers.len())
            .finish_non_exhaustive()
    }
}

impl<S: 'static> CellPool<S> {
    /// Spawn a worker pool with `worker_count` OS threads named `{prefix}-{index}`.
    ///
    /// # Errors
    /// Returns an I/O error if the OS refuses to spawn a worker thread.
    pub fn new(worker_count: usize, prefix: &str) -> std::io::Result<Self> {
        let count = worker_count.max(1);
        let mut workers = Vec::with_capacity(count);
        for index in 0..count {
            let (send, receive) = mpsc::channel::<WorkerJob<S>>();
            std::thread::Builder::new()
                .name(format!("{prefix}-{index}"))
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

    /// Register a new actor slot initialized on its assigned worker thread.
    ///
    /// # Errors
    /// Returns an I/O error if the assigned worker thread has stopped.
    pub fn register(
        &self,
        init: impl FnOnce() -> S + Send + 'static,
    ) -> std::io::Result<CellMailbox<S>> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let worker_count = self.workers.len().max(1);
        let worker_idx = id.checked_rem(worker_count).unwrap_or(0);
        let worker = self
            .workers
            .get(worker_idx)
            .ok_or_else(|| std::io::Error::other("missing Cell worker"))?
            .clone();
        worker
            .send(Box::new(move |slots| {
                slots.insert(id, init());
            }))
            .map_err(|_stopped| std::io::Error::other("the Cell worker stopped"))?;
        Ok(CellMailbox {
            inner: Arc::new(MailboxInner {
                id,
                worker,
                pending: Arc::new(Semaphore::new(MAX_PENDING_JOBS)),
            }),
        })
    }
}

struct MailboxInner<S> {
    id: usize,
    worker: mpsc::Sender<WorkerJob<S>>,
    pending: Arc<Semaphore>,
}

impl<S> Drop for MailboxInner<S> {
    fn drop(&mut self) {
        let id = self.id;
        let _sent = self.worker.send(Box::new(move |slots| {
            slots.remove(&id);
        }));
    }
}

/// Cloneable FIFO handle to one actor's slot on its assigned worker thread.
pub struct CellMailbox<S> {
    inner: Arc<MailboxInner<S>>,
}

impl<S> Clone for CellMailbox<S> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S> std::fmt::Debug for CellMailbox<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CellMailbox")
            .field("id", &self.inner.id)
            .finish_non_exhaustive()
    }
}

impl<S: 'static> CellMailbox<S> {
    /// Run `f` on the slot's worker thread after all earlier queued calls.
    /// If `f` unwinds, `reset` clears the slot and [`CellGone::Panicked`] is returned.
    ///
    /// # Errors
    /// Returns [`CellGone::Panicked`] on unwind or [`CellGone::Stopped`] if the worker exited.
    pub async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut S) -> T + Send + 'static,
        reset: impl FnOnce(&mut S) + Send + 'static,
    ) -> Result<T, CellGone> {
        let permit = Arc::clone(&self.inner.pending)
            .acquire_owned()
            .await
            .map_err(|_stopped| CellGone::Stopped)?;
        let (reply, answer) = oneshot::channel();
        let id = self.inner.id;
        self.inner
            .worker
            .send(Box::new(move |slots| {
                drop(permit);
                let Some(slot) = slots.get_mut(&id) else {
                    return;
                };
                let outcome =
                    std::panic::catch_unwind(AssertUnwindSafe(|| f(slot))).map_err(|_panic| {
                        reset(slot);
                        CellGone::Panicked
                    });
                let _sent = reply.send(outcome);
            }))
            .map_err(|_stopped| CellGone::Stopped)?;
        answer.await.map_err(|_stopped| CellGone::Stopped)?
    }
}
