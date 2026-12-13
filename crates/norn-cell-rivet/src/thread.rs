//! A fixed pool runs synchronous Cell calls. Each actor has one FIFO mailbox
//! on one worker, which owns its opened Cell for its entire lifetime.
//! The synchronous `SqlEngine` blocks on Rivet's async `SQLite` here,
//! outside the runtime's workers.
//!
//! A panic inside a call is contained: the call answers [`CellGone::Panicked`],
//! any open transaction rolls back as the engine unwinds, and the cell is
//! dropped so the next call reopens it from storage.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, mpsc};

use rivetkit::SqliteDb;
use tokio::runtime::Handle;
use tokio::sync::{Semaphore, oneshot};

use crate::core::CellCore;
use crate::engine::RivetEngine;
use crate::live::changes::Committed;

/// Maximum queued calls waiting for one actor's cell thread.
const MAX_PENDING_JOBS: usize = 1024;

/// What the cell thread holds between calls.
pub struct Slot {
    /// The opened cell, once a call opened it.
    pub core: Option<CellCore>,
    db: SqliteDb,
    runtime: Handle,
    checkpoint_key: Option<norn_cell::CheckpointKey>,
    pub(crate) live: Rc<RefCell<Committed>>,
    /// The conformance seams' statement hook, when this host serves them.
    #[cfg(feature = "conformance")]
    pub seams: Option<std::rc::Rc<crate::conformance::Seams>>,
}

impl Slot {
    /// A fresh engine over this actor's database: what the cell opens on.
    pub fn engine(&self) -> impl Fn() -> RivetEngine + 'static {
        let db = self.db.clone();
        let runtime = self.runtime.clone();
        let checkpoint_key = self.checkpoint_key;
        let live = Rc::clone(&self.live);
        #[cfg(feature = "conformance")]
        let seams = self.seams.clone();
        move || {
            let engine = RivetEngine::new(db.clone(), runtime.clone())
                .with_checkpoint_key(checkpoint_key)
                .track(Rc::clone(&live));
            #[cfg(feature = "conformance")]
            if let Some(seams) = &seams {
                let seams: std::rc::Rc<crate::conformance::Seams> = std::rc::Rc::clone(seams);
                let hook: std::rc::Rc<dyn crate::engine::StatementHook> = seams;
                return engine.with_hook(hook);
            }
            engine
        }
    }

    /// A `Send + Sync` opener over this actor's database for `/v1/connections/*`
    /// vault storage (without live-change tracking).
    pub fn connections_engine(
        &self,
    ) -> impl Fn() -> Result<RivetEngine, String> + Send + Sync + 'static {
        let db = self.db.clone();
        let runtime = self.runtime.clone();
        let checkpoint_key = self.checkpoint_key;
        move || Ok(RivetEngine::new(db.clone(), runtime.clone()).with_checkpoint_key(checkpoint_key))
    }
}

const WORKERS: usize = 8;

type WorkerJob<S> = Box<dyn FnOnce(&mut BTreeMap<usize, S>) + Send>;

struct Pool<S> {
    workers: Vec<mpsc::Sender<WorkerJob<S>>>,
    next: AtomicUsize,
}

impl<S: 'static> Pool<S> {
    fn new() -> std::io::Result<Self> {
        let mut workers = Vec::with_capacity(WORKERS);
        for index in 0..WORKERS {
            let (send, receive) = mpsc::channel::<WorkerJob<S>>();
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

    fn register(&self, init: impl FnOnce() -> S + Send + 'static) -> std::io::Result<Mailbox<S>> {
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
        Ok(Mailbox {
            id,
            worker,
            pending: Arc::new(Semaphore::new(MAX_PENDING_JOBS)),
        })
    }
}

struct Mailbox<S> {
    id: usize,
    worker: mpsc::Sender<WorkerJob<S>>,
    pending: Arc<Semaphore>,
}

impl<S: 'static> Mailbox<S> {
    async fn submit<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut S) -> T + Send + 'static,
        reset: impl FnOnce(&mut S) + Send + 'static,
    ) -> Result<oneshot::Receiver<Result<T, CellGone>>, CellGone> {
        let permit = Arc::clone(&self.pending)
            .acquire_owned()
            .await
            .map_err(|_stopped| CellGone::Stopped)?;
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
                        reset(slot);
                        CellGone::Panicked
                    });
                let _sent = reply.send(outcome);
            }))
            .map_err(|_stopped| CellGone::Stopped)?;
        Ok(answer)
    }
}

impl<S> Drop for Mailbox<S> {
    fn drop(&mut self) {
        let id = self.id;
        let _sent = self.worker.send(Box::new(move |slots| {
            slots.remove(&id);
        }));
    }
}

static POOL: OnceLock<std::io::Result<Pool<Slot>>> = OnceLock::new();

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

/// The handle the actor's tasks call the cell through.
#[derive(Clone)]
pub struct CellThread {
    mailbox: Arc<Mailbox<Slot>>,
}

impl std::fmt::Debug for CellThread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CellThread").finish_non_exhaustive()
    }
}

impl CellThread {
    /// Start the thread for one actor's database. `conformance` installs the
    /// conformance seams (conformance builds that serve them only).
    ///
    /// # Errors
    /// The OS refused a thread.
    #[cfg_attr(
        not(feature = "conformance"),
        allow(
            unused_variables,
            reason = "the seams exist only in conformance builds"
        )
    )]
    pub fn spawn(
        db: SqliteDb,
        runtime: Handle,
        checkpoint_key: Option<norn_cell::CheckpointKey>,
        conformance: bool,
        live_watchers: Arc<AtomicU64>,
    ) -> std::io::Result<Self> {
        let pool = POOL
            .get_or_init(Pool::new)
            .as_ref()
            .map_err(|error| std::io::Error::new(error.kind(), error.to_string()))?;
        let mailbox = pool.register(move || Slot {
            core: None,
            db,
            runtime,
            checkpoint_key,
            live: Rc::new(RefCell::new(Committed::new(live_watchers))),
            #[cfg(feature = "conformance")]
            seams: conformance.then(|| std::rc::Rc::new(crate::conformance::Seams::default())),
        })?;
        Ok(Self {
            mailbox: Arc::new(mailbox),
        })
    }

    /// Run `f` on the cell thread after every call queued before it.
    ///
    /// # Errors
    /// The call panicked, or the thread has ended.
    pub async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Slot) -> T + Send + 'static,
    ) -> Result<T, CellGone> {
        self.mailbox
            .submit(f, |slot| slot.core = None)
            .await?
            .await
            .map_err(|_stopped| CellGone::Stopped)?
    }
}

#[tokio::test]
async fn actor_jobs_keep_fifo_and_use_only_the_shared_workers() -> anyhow::Result<()> {
    let (pool, (release, blocked)) = (Pool::new()?, oneshot::channel::<()>());
    let limit = tokio::time::Instant::now()
        .checked_add(crate::fork::RPC_LIMIT)
        .ok_or_else(|| anyhow::anyhow!("deadline overflow"))?;
    let rpc = tokio::spawn(crate::fork::rpc(limit, async { Ok(blocked.await?) }));
    let (mut replies, mut workers) = (Vec::new(), std::collections::HashSet::new());
    for index in 0_u32..128 {
        let mailbox = pool.register(|| Rc::new(0_u32))?;
        for expected in 0..(index % 8).saturating_add(3) {
            let work = |seq: &mut Rc<u32>| {
                let observed = **seq;
                *seq = Rc::new(observed.saturating_add(1));
                (observed, std::thread::current().id())
            };
            replies.push((index, expected, mailbox.submit(work, |_| {}).await?));
        }
    }
    let mut assert_oracle = |mailbox, expected, (observed, worker)| {
        assert_eq!(observed, expected, "mailbox {mailbox}");
        workers.insert(worker);
    };
    for (mailbox, expected, reply) in replies {
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), reply).await???;
        assert_oracle(mailbox, expected, result);
    }
    assert!(workers.len() == WORKERS && !rpc.is_finished());
    anyhow::ensure!(release.send(()).is_ok(), "cancelled");
    rpc.await?
}
