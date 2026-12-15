mod cancellation;
mod catalog;
mod ingest;
mod laws;
mod page;
mod query;
mod storage;
mod values;

use std::collections::{BTreeMap, BTreeSet};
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
    EngineRefusal, EvaluateRequest, EvaluateResponse, ExportRequest, FrontierRequest,
    FrontierResponse, LandRequest, LandResponse, LineageRequest, LineageResponse, LoadRequest,
    LoadResponse, MembersRequest, MembersResponse, PageRequest, PageResponse, ProfileRequest,
    ProfileResponse, SettleRequest, StoreRequest, SyncRequest, TenantId,
};
use storage::Tenant;

pub use cancellation::Cancellation;
pub use ingest::{ATTEMPT_BUSY, ATTEMPT_UNKNOWN};

pub type Outcome<T> = Result<T, EngineRefusal>;

pub const ENGINE_ID: AnalyticalEngineId = AnalyticalEngineId::DataFusion;
pub const MAX_PAGE_ROWS: u32 = 200;
pub const EXPORT_RESERVED: [&str; 2] = ["id", "version"];
pub const DATASET_COLD: &str = "analytics.dataset_cold";

const STALE: &str = "core.compute.stale_input";
const UNSUPPORTED: &str = "core.compute.unsupported_engine";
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
        if matches!(
            error,
            datafusion::error::DataFusionError::ResourcesExhausted(_)
        ) {
            refusal(EXHAUSTED, error.to_string())
        } else {
            engine_error(error.to_string())
        }
    })
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub root: PathBuf,
    pub memory_limit: String,
    pub threads: u32,
}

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

pub struct Engine {
    settings: Settings,
    memory: usize,
    pool: Arc<dyn MemoryPool>,
    tenants: Mutex<BTreeMap<TenantId, Arc<TenantSlot>>>,
    attempts: Mutex<ingest::Attempts>,
    attempt_ttl: std::time::Duration,
}

#[derive(Default)]
struct TenantSlot(Mutex<Option<Arc<Mutex<Tenant>>>>);

impl Engine {
    pub fn new(settings: Settings) -> std::io::Result<Self> {
        std::fs::create_dir_all(settings.root.join("tmp"))?;
        let memory = parse_memory(&settings.memory_limit)?;
        Ok(Self {
            pool: Arc::new(FairSpillPool::new(memory)),
            memory,
            settings,
            tenants: Mutex::new(BTreeMap::new()),
            attempts: Mutex::new(BTreeMap::new()),
            attempt_ttl: ingest::ATTEMPT_TTL,
        })
    }

    pub fn scratch(&self, tenant: &TenantId) -> std::io::Result<PathBuf> {
        let path = self.settings.root.join("tmp").join(tenant.as_str());
        std::fs::create_dir_all(&path)?;
        Ok(path)
    }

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
        let mut guard = slot.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(open) = guard.as_ref() {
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
            verified: Mutex::new(BTreeSet::new()),
        }));
        *guard = Some(Arc::clone(&open));
        Ok(open)
    }

    fn with<T>(&self, tenant: &TenantId, f: impl FnOnce(&mut Tenant) -> Outcome<T>) -> Outcome<T> {
        cancellation::check()?;
        let open = self.tenant(tenant)?;
        let mut held = open.lock().unwrap_or_else(PoisonError::into_inner);
        cancellation::check()?;
        f(&mut held)
    }

    fn attempts(&self) -> MutexGuard<'_, ingest::Attempts> {
        self.attempts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn scan(
        &self,
        tenant: &Tenant,
        files: &[PathBuf],
        filter: Option<Expr>,
    ) -> Outcome<Vec<RecordBatch>> {
        self.scan_cols(tenant, files, filter, None)
    }

    fn scan_cols(
        &self,
        tenant: &Tenant,
        files: &[PathBuf],
        filter: Option<Expr>,
        columns: Option<Vec<String>>,
    ) -> Outcome<Vec<RecordBatch>> {
        let threads = usize::try_from(self.settings.threads.max(1)).unwrap_or(1);
        storage::scan_parquet(tenant, threads, self.memory, files, filter, columns)
    }

    pub fn frontier(&self, request: &FrontierRequest) -> Outcome<FrontierResponse> {
        self.with(&request.tenant, |t| storage::frontier(t, request))
    }
    pub fn sync(&self, request: &SyncRequest) -> Outcome<FrontierResponse> {
        self.with(&request.tenant, |t| storage::sync(self, t, request))
    }
    pub fn evaluate(&self, request: &EvaluateRequest) -> Outcome<EvaluateResponse> {
        self.with(&request.tenant, |t| query::evaluate(self, t, request))
    }
    pub fn members(&self, request: &MembersRequest) -> Outcome<MembersResponse> {
        self.with(&request.tenant, |t| query::members(self, t, request))
    }
    pub fn load(&self, request: &LoadRequest, file: &Path) -> Outcome<LoadResponse> {
        self.with(&request.tenant, |t| ingest::load(self, t, request, file))
    }
    pub fn land(
        &self,
        request: &LandRequest,
        fetch: impl FnOnce(std::fs::File) -> Outcome<()>,
    ) -> Outcome<LandResponse> {
        ingest::land(self, request, fetch)
    }
    pub fn settle(&self, request: &SettleRequest) -> Outcome<LandResponse> {
        ingest::settle(self, request)
    }
    pub fn store(
        &self,
        request: &StoreRequest,
        send: impl FnOnce(&Path, &Path) -> Outcome<()>,
    ) -> Outcome<LandResponse> {
        ingest::store(self, request, send).map(|s| s.answer)
    }
    pub fn store_json(
        &self,
        body: &StoreBody,
        send: impl FnOnce(&Path, &Path) -> Outcome<()>,
    ) -> Outcome<Box<RawValue>> {
        ingest::store_json(self, body, send)
    }
    pub fn lineage(&self, request: &LineageRequest) -> Outcome<LineageResponse> {
        self.with(&request.tenant, |t| ingest::lineage(self, t, request))
    }
    pub fn page(&self, request: &PageRequest) -> Outcome<PageResponse> {
        self.with(&request.tenant, |t| page::page(self, t, request))
    }
    pub fn profile(&self, request: &ProfileRequest) -> Outcome<ProfileResponse> {
        self.with(&request.tenant, |t| query::profile(self, t, request))
    }
    pub fn export(&self, request: &ExportRequest) -> Outcome<PathBuf> {
        let scratch = self
            .scratch(&request.tenant)
            .map_err(|e| engine_error(e.to_string()))?;
        self.with(&request.tenant, |t| {
            page::export(self, t, request, &scratch)
        })
    }
}

impl norn_cell::analytics::AnalyticalEngine for Engine {
    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities::DATAFUSION
    }
    fn mirror_frontier(&self, r: &FrontierRequest) -> Outcome<FrontierResponse> {
        self.frontier(r)
    }
    fn mirror_sync(&self, r: &SyncRequest) -> Outcome<FrontierResponse> {
        self.sync(r)
    }
    fn evaluate_question(&self, r: &EvaluateRequest) -> Outcome<EvaluateResponse> {
        self.evaluate(r)
    }
    fn query_members(&self, r: &MembersRequest) -> Outcome<MembersResponse> {
        self.members(r)
    }
    fn land_dataset(
        &self,
        r: &LandRequest,
        f: &mut dyn FnMut(std::fs::File) -> Outcome<()>,
    ) -> Outcome<LandResponse> {
        self.land(r, f)
    }
    fn settle_dataset(&self, r: &SettleRequest) -> Outcome<LandResponse> {
        self.settle(r)
    }
    fn store_dataset(
        &self,
        b: &StoreBody,
        s: &mut dyn FnMut(&Path, &Path) -> Outcome<()>,
    ) -> Outcome<Box<RawValue>> {
        self.store_json(b, s)
    }
    fn query_lineage(&self, r: &LineageRequest) -> Outcome<LineageResponse> {
        self.lineage(r)
    }
    fn query_page(&self, r: &PageRequest) -> Outcome<PageResponse> {
        self.page(r)
    }
    fn profile_objects(&self, r: &ProfileRequest) -> Outcome<ProfileResponse> {
        self.profile(r)
    }
    fn export_dataset(&self, r: &ExportRequest) -> Outcome<PathBuf> {
        self.export(r)
    }
}

#[cfg(test)]
mod tests {
    use super::parse_memory;

    #[test]
    fn parses_memory_limits() {
        assert_eq!(parse_memory("64MB").ok(), Some(64 << 20));
        assert_eq!(parse_memory("2GB").ok(), Some(2 << 30));
        assert!(parse_memory("0MB").is_err());
        assert!(parse_memory("bad").is_err());
    }
}
