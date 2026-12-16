#![doc = " Shared bounded `DataFusion` `RuntimeEnv`, `SessionState` template, process-wide"]
#![doc = " memory admission controller, and reusable Tokio runtime bridge."]

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use datafusion::catalog::{
    CatalogProvider, CatalogProviderList, MemoryCatalogProvider, MemoryCatalogProviderList,
    MemorySchemaProvider,
};
use datafusion::execution::SessionState;
use datafusion::execution::disk_manager::{DiskManagerBuilder, DiskManagerMode};
use datafusion::execution::memory_pool::{FairSpillPool, MemoryPool, TrackConsumersPool};
use datafusion::execution::runtime_env::{RuntimeEnv, RuntimeEnvBuilder};
use datafusion::execution::session_state::SessionStateBuilder;
use datafusion::prelude::{SessionConfig, SessionContext};

#[doc = " Default process-wide memory ceiling shared by auxiliary OLAP contexts"]
#[doc = " (`TelemetryQuerySession`, `DataFusionWarehouseDriver`, and `compose`)."]
pub(crate) const DEFAULT_GLOBAL_MEMORY_BYTES: usize = 256_usize * 1024 * 1024;

const TOP_CONSUMERS: NonZeroUsize = NonZeroUsize::MIN.saturating_add(15);

#[doc = " Construct a bounded `TrackConsumersPool<FairSpillPool>` with per-consumer OOM attribution."]
#[must_use]
pub(crate) fn new_bounded_pool(memory_bytes: usize) -> Arc<dyn MemoryPool> {
    Arc::new(TrackConsumersPool::new(
        FairSpillPool::new(memory_bytes.max(1)),
        TOP_CONSUMERS,
    ))
}

#[doc = " Shared process-wide bounded memory pool for read-only OLAP contexts."]
#[must_use]
pub(crate) fn global_memory_pool() -> Arc<dyn MemoryPool> {
    static POOL: OnceLock<Arc<dyn MemoryPool>> = OnceLock::new();
    Arc::clone(POOL.get_or_init(|| new_bounded_pool(DEFAULT_GLOBAL_MEMORY_BYTES)))
}

#[doc = " Shared process-wide `RuntimeEnv` with bounded `TrackConsumersPool<FairSpillPool>`"]
#[doc = " and disk spill disabled for auxiliary read-only sessions."]
#[must_use]
pub(crate) fn global_runtime_env() -> Arc<RuntimeEnv> {
    static ENV: OnceLock<Arc<RuntimeEnv>> = OnceLock::new();
    Arc::clone(ENV.get_or_init(|| {
        let disk = DiskManagerBuilder::default().with_mode(DiskManagerMode::Disabled);
        RuntimeEnvBuilder::new()
            .with_memory_pool(global_memory_pool())
            .with_disk_manager_builder(disk)
            .build_arc()
            .unwrap_or_else(|_| Arc::new(RuntimeEnv::default()))
    }))
}

#[doc = " Atomic byte-budget controller preventing `Q × M` concurrent retained-batch overshoot"]
#[doc = " across scans and compose executions."]
#[derive(Debug)]
pub(crate) struct MemoryAdmission {
    limit: usize,
    used: AtomicUsize,
}

impl MemoryAdmission {
    #[must_use]
    pub(crate) fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit: limit.max(1),
            used: AtomicUsize::new(0),
        })
    }

    #[doc = " Process-wide admission controller shared across auxiliary OLAP executions."]
    #[must_use]
    pub(crate) fn global() -> Arc<Self> {
        static GLOBAL: OnceLock<Arc<MemoryAdmission>> = OnceLock::new();
        Arc::clone(GLOBAL.get_or_init(|| Self::new(DEFAULT_GLOBAL_MEMORY_BYTES)))
    }

    #[doc = " Attempt to reserve `bytes` under `self.limit` (and an optional tighter `cap`)."]
    pub(crate) fn try_reserve(
        self: &Arc<Self>,
        bytes: usize,
        cap: Option<usize>,
    ) -> Result<MemoryLease, ()> {
        let mut lease = MemoryLease {
            admission: Arc::clone(self),
            bytes: 0,
        };
        lease.grow(bytes, cap)?;
        Ok(lease)
    }

    fn try_add(&self, additional: usize, cap: Option<usize>) -> bool {
        if additional == 0 {
            return true;
        }
        let ceiling = cap.map_or(self.limit, |c| self.limit.min(c));
        let mut current = self.used.load(Ordering::Acquire);
        loop {
            let Some(next) = current.checked_add(additional) else {
                return false;
            };
            if next > ceiling {
                return false;
            }
            match self.used.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(observed) => current = observed,
            }
        }
    }
}

#[doc = " RAII lease releasing reserved bytes back to its [`MemoryAdmission`] on drop."]
#[derive(Debug)]
pub(crate) struct MemoryLease {
    admission: Arc<MemoryAdmission>,
    bytes: usize,
}

impl MemoryLease {
    pub(crate) fn grow(&mut self, additional: usize, cap: Option<usize>) -> Result<(), ()> {
        if self.admission.try_add(additional, cap) {
            self.bytes = self.bytes.saturating_add(additional);
            Ok(())
        } else {
            Err(())
        }
    }
}

impl Drop for MemoryLease {
    fn drop(&mut self) {
        if self.bytes > 0 {
            self.admission.used.fetch_sub(self.bytes, Ordering::AcqRel);
        }
    }
}

#[doc = " Process-wide `SessionState` template amortizing `DataFusion` built-in function registration."]
#[must_use]
pub(crate) fn session_state_template() -> &'static SessionState {
    static TEMPLATE: OnceLock<SessionState> = OnceLock::new();
    TEMPLATE.get_or_init(|| {
        let config = SessionConfig::new()
            .with_target_partitions(1)
            .with_information_schema(false);
        SessionContext::new_with_config(config).state()
    })
}

#[doc = " Fresh empty isolated catalog list derived from `template`."]
#[must_use]
pub(crate) fn fresh_catalog_list(template: &SessionState) -> Arc<dyn CatalogProviderList> {
    let opts = &template.config().options().catalog;
    let schema = Arc::new(MemorySchemaProvider::new());
    let catalog = Arc::new(MemoryCatalogProvider::new());
    let _registered = catalog.register_schema(&opts.default_schema, schema);
    let list = Arc::new(MemoryCatalogProviderList::new());
    let _catalog = list.register_catalog(opts.default_catalog.clone(), catalog);
    list
}

#[doc = " Build an ephemeral `SessionContext` cloning the cached `SessionState` template"]
#[doc = " with an isolated fresh catalog and the supplied bounded `RuntimeEnv`."]
#[must_use]
pub(crate) fn build_context(runtime: Arc<RuntimeEnv>, config: SessionConfig) -> SessionContext {
    let template = session_state_template();
    let state = SessionStateBuilder::new_from_existing(template.clone())
        .with_config(config)
        .with_runtime_env(runtime)
        .with_catalog_list(fresh_catalog_list(template))
        .build();
    SessionContext::new_with_state(state)
}

#[cfg(feature = "native")]
mod native_rt {
    use std::sync::{Mutex, OnceLock, mpsc};

    type Job = Box<dyn FnOnce(&tokio::runtime::Runtime) + Send + 'static>;

    struct WorkerPool {
        tx: Mutex<mpsc::Sender<Job>>,
    }

    impl WorkerPool {
        fn global() -> &'static Self {
            static POOL: OnceLock<WorkerPool> = OnceLock::new();
            POOL.get_or_init(|| {
                let (tx, rx) = mpsc::channel::<Job>();
                let shared_rx = std::sync::Arc::new(Mutex::new(rx));
                let workers = std::thread::available_parallelism()
                    .map_or(2, std::num::NonZeroUsize::get)
                    .clamp(2, 4);
                for idx in 0..workers {
                    let rx_clone = std::sync::Arc::clone(&shared_rx);
                    let _spawned = std::thread::Builder::new()
                        .name(format!("norn-olap-rt-{idx}"))
                        .spawn(move || {
                            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                                .enable_time()
                                .build()
                            else {
                                return;
                            };
                            loop {
                                let job = {
                                    let Ok(guard) = rx_clone.lock() else {
                                        break;
                                    };
                                    guard.recv()
                                };
                                match job {
                                    Ok(run) => run(&rt),
                                    Err(_) => break,
                                }
                            }
                        });
                }
                Self { tx: Mutex::new(tx) }
            })
        }

        fn dispatch<R: Send + 'static>(
            &self,
            f: impl FnOnce(&tokio::runtime::Runtime) -> R + Send + 'static,
        ) -> Result<R, String> {
            let (reply_tx, reply_rx) = mpsc::sync_channel::<R>(1);
            let job: Job = Box::new(move |rt| {
                let res = f(rt);
                let _sent = reply_tx.send(res);
            });
            {
                let guard = self
                    .tx
                    .lock()
                    .map_err(|_p| "OLAP runtime worker pool poisoned".to_owned())?;
                guard
                    .send(job)
                    .map_err(|_e| "OLAP runtime worker pool closed".to_owned())?;
            }
            reply_rx
                .recv()
                .map_err(|_e| "OLAP runtime worker panicked".to_owned())
        }
    }

    pub(crate) fn with_local_runtime<R>(
        f: impl FnOnce(&tokio::runtime::Runtime) -> R,
    ) -> Result<R, String> {
        thread_local! {
            static LOCAL_RT: std::cell::OnceCell<Result<tokio::runtime::Runtime, String>> =
                const { std::cell::OnceCell::new() };
        }
        LOCAL_RT.with(|cell| {
            let rt = cell
                .get_or_init(|| {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_time()
                        .build()
                        .map_err(|err| err.to_string())
                })
                .as_ref()
                .map_err(Clone::clone)?;
            Ok(f(rt))
        })
    }

    #[doc = " Execute a `'static` future on a reusable Tokio runtime without spawning"]
    #[doc = " per-query OS threads or rebuilding Tokio runtimes."]
    pub(crate) fn block_on_static<F>(future: F) -> Result<F::Output, String>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        if tokio::runtime::Handle::try_current().is_ok() {
            WorkerPool::global().dispatch(move |rt| rt.block_on(future))
        } else {
            with_local_runtime(|rt| rt.block_on(future))
        }
    }

    #[doc = " Execute a borrowed future using the thread-local cached Tokio runtime when"]
    #[doc = " outside Tokio, avoiding OS thread and runtime churn on synchronous paths."]
    pub(crate) fn block_on_borrowed<F>(future: F) -> Result<F::Output, String>
    where
        F: std::future::Future + Send,
        F::Output: Send,
    {
        if tokio::runtime::Handle::try_current().is_ok() {
            std::thread::scope(|s| {
                std::thread::Builder::new()
                    .name("norn-datafusion".to_owned())
                    .spawn_scoped(s, || with_local_runtime(|rt| rt.block_on(future)))
                    .map_err(|e| e.to_string())?
                    .join()
                    .map_err(|_p| "OLAP worker panicked".to_owned())?
            })
        } else {
            with_local_runtime(|rt| rt.block_on(future))
        }
    }
}

#[cfg(feature = "native")]
pub(crate) use native_rt::{block_on_borrowed, block_on_static};

#[cfg(not(feature = "native"))]
#[allow(
    clippy::unnecessary_wraps,
    reason = "matches the native fallible runtime bridge signature"
)]
pub(crate) fn block_on_static<F>(future: F) -> Result<F::Output, String>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    Ok(futures::executor::block_on(future))
}

#[cfg(not(feature = "native"))]
#[allow(
    clippy::unnecessary_wraps,
    reason = "matches the native fallible runtime bridge signature"
)]
pub(crate) fn block_on_borrowed<F>(future: F) -> Result<F::Output, String>
where
    F: std::future::Future + Send,
    F::Output: Send,
{
    Ok(futures::executor::block_on(future))
}
