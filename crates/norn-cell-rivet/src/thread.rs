//! Rivet cell thread slot hosted on [`norn_host::thread::CellPool`].

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, OnceLock};

pub use norn_host::thread::CellGone;
use norn_host::thread::{CellMailbox, CellPool, DEFAULT_WORKERS};
use rivetkit::SqliteDb;
use tokio::runtime::Handle;

use crate::core::CellCore;
use crate::engine::RivetEngine;
use crate::live::changes::Committed;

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

static POOL: OnceLock<std::io::Result<CellPool<Slot>>> = OnceLock::new();

/// The handle the actor's tasks call the cell through.
#[derive(Clone)]
pub struct CellThread {
    mailbox: CellMailbox<Slot>,
}

impl std::fmt::Debug for CellThread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CellThread").finish_non_exhaustive()
    }
}

impl CellThread {
    /// Start the thread slot for one actor's database.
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
            .get_or_init(|| CellPool::new(DEFAULT_WORKERS, "norn-cell"))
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
        Ok(Self { mailbox })
    }

    /// Run `f` on the cell thread after every call queued before it.
    ///
    /// # Errors
    /// The call panicked, or the thread has ended.
    pub async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Slot) -> T + Send + 'static,
    ) -> Result<T, CellGone> {
        self.mailbox.call(f, |slot| slot.core = None).await
    }
}
