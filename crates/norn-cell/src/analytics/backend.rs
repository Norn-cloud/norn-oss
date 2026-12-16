use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

pub use super::store_body::StoreBody;
use super::{
    EngineRefusal, EvaluateRequest, EvaluateResponse, ExportRequest, FrontierRequest,
    FrontierResponse, LandRequest, LandResponse, LineageRequest, LineageResponse, Lowered,
    MembersRequest, MembersResponse, PageRequest, PageResponse, ProfileRequest, ProfileResponse,
    SettleRequest, Source, SyncRequest, TenantId,
};
use crate::CellError;
use crate::compute::Freshness;

macro_rules! backend_types { ($($item:item)*) => {$($item)*}; }

backend_types! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub enum AnalyticalEngineId { #[serde(rename = "duckdb")] DuckDb, #[serde(rename = "datafusion")] DataFusion }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum AnalyticalFeature { VortexNative, MarkingsEnforced }
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct EngineCapabilities {
        pub exact_bitemporal: bool, pub live_sub_second: Option<std::time::Duration>,
        pub features: &'static [AnalyticalFeature], pub engine: Option<AnalyticalEngineId>,
    }
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", tag = "kind", deny_unknown_fields)]
    pub enum ReadSnapshot {
        #[serde(rename_all = "camelCase")]
        Mirror { world: String, table: String, frontier: u64, scope: String, model_pin: String, schema_pin: String },
        Dataset { table: String, load: String },
    }
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct SnapshotProvenance { pub engine: AnalyticalEngineId, pub tenant: TenantId, pub snapshot: ReadSnapshot, pub freshness: Freshness }
}

impl AnalyticalEngineId {
    pub fn from_name(name: &str) -> Result<Self, String> {
        match name {
            "duckdb" => Ok(Self::DuckDb),
            "datafusion" => Ok(Self::DataFusion),
            other => Err(format!("NORN_OLAP_ENGINE names no engine: {other}")),
        }
    }
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DuckDb => "duckdb",
            Self::DataFusion => "datafusion",
        }
    }
}

impl EngineCapabilities {
    pub const DUCKDB: Self = Self {
        exact_bitemporal: true,
        live_sub_second: None,
        features: &[],
        engine: Some(AnalyticalEngineId::DuckDb),
    };
    pub const DATAFUSION: Self = Self {
        exact_bitemporal: true,
        live_sub_second: None,
        features: &[],
        engine: Some(AnalyticalEngineId::DataFusion),
    };
    #[must_use]
    pub const fn of(engine: AnalyticalEngineId) -> Self {
        match engine {
            AnalyticalEngineId::DuckDb => Self::DUCKDB,
            AnalyticalEngineId::DataFusion => Self::DATAFUSION,
        }
    }
    #[must_use]
    pub const fn answers(self, query: &Lowered, source: &Source) -> bool {
        self.exact_bitemporal
            || !(query.as_of.is_some() || matches!(source, Source::Mirror { model: Some(_), .. }))
    }
}

impl SnapshotProvenance {
    #[doc = " QUERY-FRESH-1: verify the engine read the exact snapshot prepared by the cell."]
    pub fn verify(
        &self,
        engine: Option<AnalyticalEngineId>,
        tenant: &TenantId,
        source: &Source,
        model_pin: &str,
        schema_pin: Option<&str>,
    ) -> Result<(), CellError> {
        let read = match (&self.snapshot, source) {
            (
                ReadSnapshot::Mirror {
                    world,
                    table,
                    frontier,
                    scope,
                    model_pin: rm,
                    schema_pin: rs,
                },
                Source::Mirror {
                    world: w,
                    table: t,
                    frontier: f,
                    scope: s,
                    ..
                },
            ) => {
                (world, table, frontier, scope) == (w, t, f, s)
                    && rm == model_pin
                    && schema_pin == Some(rs.as_str())
            }
            (ReadSnapshot::Dataset { table, load }, Source::Dataset { table: t, load: l }) => {
                (table, load) == (t, l)
            }
            (ReadSnapshot::Mirror { .. }, Source::Dataset { .. })
            | (ReadSnapshot::Dataset { .. }, Source::Mirror { .. }) => false,
        };
        if read
            && engine.is_none_or(|e| e == self.engine)
            && self.tenant == *tenant
            && self.freshness == Freshness::Exact
        {
            Ok(())
        } else {
            Err(CellError::ComputeRefused("core.compute.stale_input"))
        }
    }
}

pub type EngineOutcome<T> = Result<T, EngineRefusal>;

#[allow(
    clippy::missing_errors_doc,
    reason = "all trait methods return EngineOutcome<T> on refusal"
)]
pub trait AnalyticalEngine: Send + Sync {
    fn capabilities(&self) -> EngineCapabilities;
    fn mirror_frontier(&self, request: &FrontierRequest) -> EngineOutcome<FrontierResponse>;
    fn mirror_sync(&self, request: &SyncRequest) -> EngineOutcome<FrontierResponse>;
    fn evaluate_question(&self, request: &EvaluateRequest) -> EngineOutcome<EvaluateResponse>;
    fn query_members(&self, request: &MembersRequest) -> EngineOutcome<MembersResponse>;
    fn land_dataset(
        &self,
        request: &LandRequest,
        fetch: &mut dyn FnMut(std::fs::File) -> EngineOutcome<()>,
    ) -> EngineOutcome<LandResponse>;
    fn settle_dataset(&self, request: &SettleRequest) -> EngineOutcome<LandResponse>;
    fn store_dataset(
        &self,
        body: &StoreBody,
        send: &mut dyn FnMut(&Path, &Path) -> EngineOutcome<()>,
    ) -> EngineOutcome<Box<RawValue>>;
    fn query_lineage(&self, request: &LineageRequest) -> EngineOutcome<LineageResponse>;
    fn query_page(&self, request: &PageRequest) -> EngineOutcome<PageResponse>;
    fn profile_objects(&self, request: &ProfileRequest) -> EngineOutcome<ProfileResponse>;
    fn export_dataset(&self, request: &ExportRequest) -> EngineOutcome<PathBuf>;
}
