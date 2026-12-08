mod aggregate;
mod attempts;
mod cancellation;
mod catalog;
mod columnar;
mod compact;
mod csv;
mod dataset;
mod files;
mod landing;
mod laws;
mod merge;
mod mirror;
mod page;
mod page_source;
mod pages;
mod parquet_text;
mod profile;
mod query;
mod residue;
mod scan;
mod staging;
mod typing;
mod values;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use datafusion::arrow::record_batch::RecordBatch;
use datafusion::execution::disk_manager::{DiskManagerBuilder, DiskManagerMode};
use datafusion::execution::memory_pool::{FairSpillPool, MemoryPool};
use datafusion::execution::runtime_env::RuntimeEnvBuilder;
use datafusion::logical_expr::Expr;
use serde_json::value::RawValue;

use catalog::Catalog;
use norn_cell::analytics::backend::{AnalyticalEngineId, EngineCapabilities, StoreBody};
use norn_cell::analytics::{
    ColumnarFormat, EngineRefusal, EvaluateRequest, EvaluateResponse, ExportRequest,
    FrontierRequest, FrontierResponse, LandRequest, LandResponse, LineageRequest, LineageResponse,
    LoadRequest, LoadResponse, MembersRequest, MembersResponse, PageRequest, PageResponse,
    ProfileRequest, ProfileResponse, SettleRequest, StoreRequest, SyncRequest, TenantId,
};
use scan::Tenant;

pub use attempts::{ATTEMPT_BUSY, ATTEMPT_UNKNOWN};
pub use cancellation::Cancellation;
pub(crate) use catalog::sha256_file as file_digest;

/// An engine outcome: a typed refusal the cell maps to its own answer.
pub type Outcome<T> = Result<T, EngineRefusal>;

/// This engine's identity, as its answers' provenance names it.
pub const ENGINE_ID: AnalyticalEngineId = AnalyticalEngineId::DataFusion;
/// The most rows one records page returns.
pub const MAX_PAGE_ROWS: u32 = 200;
/// The columns every exported row carries itself.
pub const EXPORT_RESERVED: [&str; 2] = ["id", "version"];
/// A refusal of a read whose dataset this engine cannot rebuild.
pub const DATASET_COLD: &str = "analytics.dataset_cold";

const STALE: &str = "core.compute.stale_input";
const UNSUPPORTED: &str = "core.compute.unsupported_engine";
/// A scan that would decode more than its share of memory.
const EXHAUSTED: &str = "analytics.resource_exhausted";

fn refusal(code: &str, detail: impl Into<String>) -> EngineRefusal {
    EngineRefusal {
        code: code.to_owned(),
        detail: detail.into(),
    }
}

fn engine_error(detail: impl Into<String>) -> EngineRefusal {
    refusal("analytics.engine", detail)
}

fn df<T>(value: datafusion::error::Result<T>) -> Outcome<T> {
    value.map_err(|error| {
        let exhausted = matches!(
            error,
            datafusion::error::DataFusionError::ResourcesExhausted(_)
        );
        if exhausted {
            refusal(EXHAUSTED, error.to_string())
        } else {
            engine_error(error.to_string())
        }
    })
}

/// Engine settings: where tenant files live and what the engine may use.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The directory holding one directory per tenant (`t/<tenant>/`) and,
    /// under `tmp/`, one scratch directory per tenant.
    pub root: PathBuf,
    /// The memory bound, for example `512MB`: the memory pool every scan
    /// shares, and each scan's decoded-bytes cap.
    pub memory_limit: String,
    /// Worker threads.
    pub threads: u32,
}

/// `512MB`, `1GiB`, `65536KB` or a bare byte count, in bytes.
fn parse_memory(limit: &str) -> std::io::Result<usize> {
    let limit = limit.trim();
    let split = limit
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(limit.len());
    let (digits, unit) = limit.split_at(split);
    let shift = match unit.trim().to_ascii_uppercase().as_str() {
        "" | "B" => 0_u32,
        "KB" | "KIB" | "K" => 10,
        "MB" | "MIB" | "M" => 20,
        "GB" | "GIB" | "G" => 30,
        _other => return Err(std::io::Error::other("an unreadable memory limit")),
    };
    digits
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_mul(1_usize.checked_shl(shift)?))
        .filter(|bytes| *bytes > 0)
        .ok_or_else(|| std::io::Error::other("an unreadable memory limit"))
}

/// The engine: lazily opened tenants, each used by one operation at a time.
pub struct Engine {
    settings: Settings,
    memory: usize,
    pool: Arc<dyn MemoryPool>,
    tenants: Mutex<BTreeMap<TenantId, Arc<TenantSlot>>>,
    attempts: Mutex<attempts::Attempts>,
    attempt_ttl: std::time::Duration,
}

#[derive(Default)]
struct TenantSlot(Mutex<Option<Arc<Mutex<Tenant>>>>);

impl Engine {
    /// An engine over `settings.root`, creating it and its `tmp/` directory.
    ///
    /// # Errors
    /// The directories or the runtime cannot be created, or the memory
    /// limit is unreadable.
    pub fn new(settings: Settings) -> std::io::Result<Self> {
        std::fs::create_dir_all(settings.root.join("tmp"))?;
        let memory = parse_memory(&settings.memory_limit)?;
        Ok(Self {
            pool: Arc::new(FairSpillPool::new(memory)),
            memory,
            settings,
            tenants: Mutex::new(BTreeMap::new()),
            attempts: Mutex::new(BTreeMap::new()),
            attempt_ttl: attempts::ATTEMPT_TTL,
        })
    }

    /// The scratch directory of `tenant` alone (`tmp/<tenant>/`), created
    /// if absent: its loads' downloads and its exports.
    ///
    /// # Errors
    /// The directory cannot be created.
    pub fn scratch(&self, tenant: &TenantId) -> std::io::Result<PathBuf> {
        let path = self.settings.root.join("tmp").join(tenant.as_str());
        std::fs::create_dir_all(&path)?;
        Ok(path)
    }

    /// MANIFEST-02: the tenant's private directory, `<root>/t/<tenant>`.
    fn private(&self, tenant: &TenantId) -> Outcome<PathBuf> {
        let dir = self.settings.root.join("t").join(tenant.as_str());
        for sub in ["scratch", "objects", "spill", "staging"] {
            catalog::private_dir(&dir.join(sub))?;
        }
        catalog::private_dir(&dir)?;
        Ok(dir)
    }

    fn tenant(&self, tenant: &TenantId) -> Outcome<Arc<Mutex<Tenant>>> {
        let slot = {
            let mut tenants = self.tenants.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(tenants.entry(tenant.clone()).or_default())
        };
        let mut tenant_slot = slot.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(open) = tenant_slot.as_ref() {
            return Ok(Arc::clone(open));
        }
        let dir = self.private(tenant)?;
        let catalog = Catalog::open(&dir.join(catalog::FILE_NAME))?;
        let disk = DiskManagerBuilder::default()
            .with_mode(DiskManagerMode::Directories(vec![dir.join("spill")]))
            .with_max_temp_directory_size(u64::try_from(self.memory).unwrap_or(u64::MAX));
        let runtime = df(RuntimeEnvBuilder::new()
            .with_memory_pool(Arc::clone(&self.pool))
            .with_disk_manager_builder(disk)
            .build_arc())?;
        let open = Arc::new(Mutex::new(Tenant {
            dir,
            catalog,
            runtime,
            verified: Mutex::new(std::collections::BTreeSet::new()),
        }));
        *tenant_slot = Some(Arc::clone(&open));
        Ok(open)
    }

    /// Run `f` with `tenant` held: one operation at a time per tenant.
    fn with<T>(&self, tenant: &TenantId, f: impl FnOnce(&mut Tenant) -> Outcome<T>) -> Outcome<T> {
        cancellation::check()?;
        let open = self.tenant(tenant)?;
        let mut held = open.lock().unwrap_or_else(PoisonError::into_inner);
        cancellation::check()?;
        f(&mut held)
    }

    fn attempts(&self) -> MutexGuard<'_, attempts::Attempts> {
        self.attempts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Run `plan`, handing each batch to `each` within this engine's
    /// memory bound and the scan deadline.
    fn stream(
        &self,
        tenant: &Tenant,
        plan: scan::Plan,
        each: &mut (dyn FnMut(&RecordBatch) -> Outcome<()> + Send),
    ) -> Outcome<()> {
        let threads = usize::try_from(self.settings.threads.max(1)).unwrap_or(1);
        scan::stream(tenant, threads, self.memory, plan, each)
    }

    /// Every batch of `plan`, kept within this engine's memory bound.
    fn collect(&self, tenant: &Tenant, plan: scan::Plan) -> Outcome<Vec<RecordBatch>> {
        let mut batches = Vec::new();
        self.stream(tenant, plan, &mut |batch| {
            batches.push(batch.clone());
            Ok(())
        })?;
        Ok(batches)
    }

    /// Scan exactly `files` with an optional typed filter, kept whole.
    fn scan(
        &self,
        tenant: &Tenant,
        files: &[PathBuf],
        filter: Option<Expr>,
    ) -> Outcome<Vec<RecordBatch>> {
        self.collect(
            tenant,
            scan::Plan::Scan {
                files: files.to_vec(),
                filter,
                columns: None,
                order: Vec::new(),
            },
        )
    }

    /// ANALYTICS-FRONTIER-1: the mirror's frontier for a world; a changed
    /// model, schema or link set resets the mirror first.
    ///
    /// # Errors
    /// An engine failure.
    pub fn frontier(&self, request: &FrontierRequest) -> Outcome<FrontierResponse> {
        self.with(&request.tenant, |tenant| mirror::frontier(tenant, request))
    }

    /// Apply one contiguous sync batch: its segments are installed, then
    /// published by one catalog commit with the new frontier.
    ///
    /// # Errors
    /// `analytics.frontier_moved`, a batch of another mirror generation
    /// (`core.compute.stale_input`), or an unknown table.
    pub fn sync(&self, request: &SyncRequest) -> Outcome<FrontierResponse> {
        self.with(&request.tenant, |tenant| {
            mirror::sync(self, tenant, request)
        })
    }

    /// QUERY-ENGINE-1: evaluate a lowered question exactly.
    ///
    /// # Errors
    /// The Core 03 refusals the exact engine would give, a frontier the
    /// mirror has not reached, or a stale source.
    pub fn evaluate(&self, request: &EvaluateRequest) -> Outcome<EvaluateResponse> {
        self.with(&request.tenant, |tenant| {
            aggregate::evaluate(self, tenant, request)
        })
    }

    /// Page one bucket's members in identity order, over the generation the
    /// question was prepared at.
    ///
    /// # Errors
    /// As [`Self::evaluate`].
    pub fn members(&self, request: &MembersRequest) -> Outcome<MembersResponse> {
        self.with(&request.tenant, |tenant| {
            aggregate::members(self, tenant, request)
        })
    }

    /// BULK-LOAD-1: load `file` (already downloaded) as the dataset's only load.
    ///
    /// # Errors
    /// `bulk.digest_mismatch`, an unreadable file, or an engine failure.
    pub fn load(&self, request: &LoadRequest, file: &Path) -> Outcome<LoadResponse> {
        self.load_with_format(request, file, ColumnarFormat::Parquet)
    }

    /// Load a dataset into the selected columnar format.
    ///
    /// # Errors
    /// As [`Self::load`], or a format encoding failure.
    pub fn load_with_format(
        &self,
        request: &LoadRequest,
        file: &Path,
        format: ColumnarFormat,
    ) -> Outcome<LoadResponse> {
        self.with(&request.tenant, |tenant| {
            dataset::load(self, tenant, request, file, format)
        })
    }

    /// MANIFEST-LAND-1 / MANIFEST-LAWS-1: land `request` in a fresh attempt.
    ///
    /// # Errors
    /// As the `DuckDB` engine's landing.
    pub fn land(
        &self,
        request: &LandRequest,
        fetch: impl FnOnce(std::fs::File) -> Outcome<()>,
    ) -> Outcome<LandResponse> {
        self.land_with_format(request, ColumnarFormat::Parquet, fetch)
    }

    /// Land a dataset in the given format. Settle and store retain this
    /// attempt's format, which callers use when constructing the manifest.
    ///
    /// # Errors
    /// As [`Self::land`], or a format encoding failure.
    pub fn land_with_format(
        &self,
        request: &LandRequest,
        format: ColumnarFormat,
        fetch: impl FnOnce(std::fs::File) -> Outcome<()>,
    ) -> Outcome<LandResponse> {
        landing::land(self, request, format, fetch)
    }

    /// MANIFEST-LAWS-1: settle a page of an attempt's residue rows.
    ///
    /// # Errors
    /// A stale, busy or unknown attempt, or an invalid finding.
    pub fn settle(&self, request: &SettleRequest) -> Outcome<LandResponse> {
        landing::settle(self, request)
    }

    /// MANIFEST-CACHE-1: keep an attempt's written files as its cache identity.
    ///
    /// # Errors
    /// A stale, busy or unknown attempt, a digest mismatch, or a refused send.
    pub fn store(
        &self,
        request: &StoreRequest,
        send: impl FnOnce(&Path, &Path) -> Outcome<()>,
    ) -> Outcome<LandResponse> {
        landing::store(self, request, send).map(|stored| stored.answer)
    }

    /// Store a call's landed files or return the exact recorded JSON body.
    ///
    /// # Errors
    /// As [`Self::store`], or a legacy body with no legacy receipt.
    pub fn store_json(
        &self,
        body: &StoreBody,
        send: impl FnOnce(&Path, &Path) -> Outcome<()>,
    ) -> Outcome<Box<RawValue>> {
        landing::store_json(self, body, send)
    }

    /// MANIFEST-LINEAGE-1: what the landing holds for one source row.
    ///
    /// # Errors
    /// A cold dataset, a stale load, or an engine failure.
    pub fn lineage(&self, request: &LineageRequest) -> Outcome<LineageResponse> {
        self.with(&request.tenant, |tenant| {
            dataset::lineage(self, tenant, request)
        })
    }

    /// One records page of a source.
    ///
    /// # Errors
    /// An unknown column, a comparison its kind does not take, or a stale source.
    pub fn page(&self, request: &PageRequest) -> Outcome<PageResponse> {
        self.with(&request.tenant, |tenant| page::page(self, tenant, request))
    }

    /// Exact column profiles of a source.
    ///
    /// # Errors
    /// An unknown column or a stale source.
    pub fn profile(&self, request: &ProfileRequest) -> Outcome<ProfileResponse> {
        self.with(&request.tenant, |tenant| {
            profile::profile(self, tenant, request)
        })
    }

    /// Export columns of every row of a source into a scratch file.
    ///
    /// # Errors
    /// An unknown column or a stale source.
    pub fn export(&self, request: &ExportRequest) -> Outcome<PathBuf> {
        let scratch = self
            .scratch(&request.tenant)
            .map_err(|error| engine_error(error.to_string()))?;
        self.with(&request.tenant, |tenant| {
            page::export(self, tenant, request, &scratch)
        })
    }
}

impl norn_cell::analytics::AnalyticalEngine for Engine {
    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities::DATAFUSION
    }
    fn mirror_frontier(&self, request: &FrontierRequest) -> Outcome<FrontierResponse> {
        self.frontier(request)
    }
    fn mirror_sync(&self, request: &SyncRequest) -> Outcome<FrontierResponse> {
        self.sync(request)
    }
    fn evaluate_question(&self, request: &EvaluateRequest) -> Outcome<EvaluateResponse> {
        self.evaluate(request)
    }
    fn query_members(&self, request: &MembersRequest) -> Outcome<MembersResponse> {
        self.members(request)
    }
    fn land_dataset(
        &self,
        request: &LandRequest,
        fetch: &mut dyn FnMut(std::fs::File) -> Outcome<()>,
    ) -> Outcome<LandResponse> {
        self.land(request, fetch)
    }
    fn settle_dataset(&self, request: &SettleRequest) -> Outcome<LandResponse> {
        self.settle(request)
    }
    fn store_dataset(
        &self,
        body: &StoreBody,
        send: &mut dyn FnMut(&Path, &Path) -> Outcome<()>,
    ) -> Outcome<Box<RawValue>> {
        self.store_json(body, send)
    }
    fn query_lineage(&self, request: &LineageRequest) -> Outcome<LineageResponse> {
        self.lineage(request)
    }
    fn query_page(&self, request: &PageRequest) -> Outcome<PageResponse> {
        self.page(request)
    }
    fn profile_objects(&self, request: &ProfileRequest) -> Outcome<ProfileResponse> {
        self.profile(request)
    }
    fn export_dataset(&self, request: &ExportRequest) -> Outcome<PathBuf> {
        self.export(request)
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
#[cfg(test)]
#[path = "tests_bounds.rs"]
mod tests_bounds;
#[cfg(test)]
#[path = "tests_compact.rs"]
mod tests_compact;
#[cfg(all(test, feature = "native"))]
mod tests_vortex;
