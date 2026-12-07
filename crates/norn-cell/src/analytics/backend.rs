use std::path::{Path, PathBuf};

use norn_checker::metric::compute::UNSUPPORTED_ENGINE;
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
use crate::compute::{Engine as ComputeEngine, Freshness, refused};

/// An engine operation's answer or its refusal.
pub type EngineOutcome<T> = Result<T, EngineRefusal>;

/// The analytical engine that read a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnalyticalEngineId {
    /// `DuckDB`.
    #[serde(rename = "duckdb")]
    DuckDb,
    /// `DataFusion`.
    #[serde(rename = "datafusion")]
    DataFusion,
}

impl AnalyticalEngineId {
    /// The engine a deployment names (`NORN_OLAP_ENGINE`): `duckdb` or
    /// `datafusion`, nothing else.
    ///
    /// # Errors
    /// Any other name.
    pub fn from_name(name: &str) -> Result<Self, String> {
        match name {
            "duckdb" => Ok(Self::DuckDb),
            "datafusion" => Ok(Self::DataFusion),
            other => Err(format!("NORN_OLAP_ENGINE names no engine: {other}")),
        }
    }

    /// The wire name, as an answer envelope reports it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DuckDb => "duckdb",
            Self::DataFusion => "datafusion",
        }
    }
}

impl From<AnalyticalEngineId> for ComputeEngine {
    fn from(id: AnalyticalEngineId) -> Self {
        match id {
            AnalyticalEngineId::DuckDb => Self::Duckdb,
            AnalyticalEngineId::DataFusion => Self::DataFusion,
        }
    }
}

/// Additional engine features beyond the snapshot guarantees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalyticalFeature {
    /// The engine reads the upstream Vortex file format natively.
    VortexNative,
    /// The engine independently enforces reader marking grants.
    MarkingsEnforced,
}

/// What an engine answers exactly. A read that needs a capability the
/// engine lacks is refused before it is sent (`core.compute.unsupported_engine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AnalyticalCapabilities {
    /// Reads as of a valid time or knowledge cutoff (`exact_bitemporal`).
    pub exact_bitemporal: bool,
    /// Maximum lag promised for sub-second live reads, when guaranteed.
    pub live_sub_second: Option<std::time::Duration>,
    /// Features the engine provides in addition to its snapshot guarantees.
    pub features: &'static [AnalyticalFeature],
    /// The engine the deployment selected at startup; an answer naming any
    /// other engine is refused (`None`: not pinned).
    pub engine: Option<AnalyticalEngineId>,
}

/// Capability descriptor used by the analytics dispatch API.
pub type EngineCapabilities = AnalyticalCapabilities;

impl AnalyticalCapabilities {
    /// `DuckDB`'s.
    pub const DUCKDB: Self = Self {
        exact_bitemporal: true,
        live_sub_second: None,
        features: &[],
        engine: Some(AnalyticalEngineId::DuckDb),
    };

    /// `DataFusion`'s: exact at a valid time and at a knowledge
    /// cutoff, as both bitemporal suites verify on it.
    pub const DATAFUSION: Self = Self {
        exact_bitemporal: true,
        live_sub_second: None,
        features: &[],
        engine: Some(AnalyticalEngineId::DataFusion),
    };

    /// The capabilities of the engine a deployment selected.
    #[must_use]
    pub const fn of(engine: AnalyticalEngineId) -> Self {
        match engine {
            AnalyticalEngineId::DuckDb => Self::DUCKDB,
            AnalyticalEngineId::DataFusion => Self::DATAFUSION,
        }
    }

    /// Whether this engine reads upstream Vortex files natively.
    #[must_use]
    pub fn vortex_native(&self) -> bool {
        self.features.contains(&AnalyticalFeature::VortexNative)
    }

    /// Whether this engine independently enforces reader marking grants.
    #[must_use]
    pub fn markings_enforced(&self) -> bool {
        self.features.contains(&AnalyticalFeature::MarkingsEnforced)
    }

    /// Whether this engine answers `query` over `source` exactly.
    #[must_use]
    pub const fn answers(self, query: &Lowered, source: &Source) -> bool {
        let historical =
            query.as_of.is_some() || matches!(source, Source::Mirror { model: Some(_), .. });
        self.exact_bitemporal || !historical
    }
}

/// The snapshot an engine read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", deny_unknown_fields)]
pub enum ReadSnapshot {
    /// The governed-fact mirror at a commit frontier.
    #[serde(rename_all = "camelCase")]
    Mirror {
        /// The execution world.
        world: String,
        /// The root type's table.
        table: String,
        /// The commit frontier.
        frontier: u64,
        /// The cell scope every row was checked against.
        scope: String,
        /// The cell model the mirror was synced under.
        model_pin: String,
        /// The table schema the mirror holds.
        schema_pin: String,
    },
    /// A loaded dataset at its cache identity.
    Dataset {
        /// The object type's table.
        table: String,
        /// The load's cache identity.
        load: String,
    },
}

/// Which engine answered, over which snapshot, how fresh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotProvenance {
    /// The engine.
    pub engine: AnalyticalEngineId,
    /// The tenant database it opened.
    pub tenant: TenantId,
    /// The snapshot it read.
    pub snapshot: ReadSnapshot,
    /// How fresh that snapshot was when read.
    pub freshness: Freshness,
}

impl SnapshotProvenance {
    /// Commit lag measured against a known frontier of the same mirror world.
    /// An immutable dataset has a load identity instead of a commit lag.
    #[must_use]
    pub fn commit_lag(&self, world: &str, authoritative_frontier: u64) -> Option<u64> {
        match &self.snapshot {
            ReadSnapshot::Mirror {
                world: read_world,
                frontier,
                ..
            } if read_world == world => authoritative_frontier.checked_sub(*frontier),
            ReadSnapshot::Mirror { .. } | ReadSnapshot::Dataset { .. } => None,
        }
    }

    /// QUERY-FRESH-1: the engine read exactly the snapshot the cell prepared:
    /// its tenant, source (world, table, frontier and scope, or dataset load),
    /// the cell's current model and, for the mirror, the table schema; and
    /// it is the engine the deployment selected, when one is pinned.
    ///
    /// # Errors
    /// `core.compute.stale_input` on any difference or a non-exact read.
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
                    model_pin: read_model,
                    schema_pin: read_schema,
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
                    && read_model == model_pin
                    && schema_pin == Some(read_schema.as_str())
            }
            (ReadSnapshot::Dataset { table, load }, Source::Dataset { table: t, load: l }) => {
                (table, load) == (t, l)
            }
            (ReadSnapshot::Mirror { .. }, Source::Dataset { .. })
            | (ReadSnapshot::Dataset { .. }, Source::Mirror { .. }) => false,
        };
        if read
            && engine.is_none_or(|engine| engine == self.engine)
            && self.tenant == *tenant
            && self.freshness == Freshness::Exact
        {
            Ok(())
        } else {
            Err(refused("core.compute.stale_input"))
        }
    }
}

fn unsupported() -> EngineRefusal {
    EngineRefusal {
        code: UNSUPPORTED_ENGINE.to_owned(),
        detail: "the analytics engine does not answer this read exactly".to_owned(),
    }
}

/// Evaluate `request` on `engine` only if it answers it exactly.
///
/// # Errors
/// `core.compute.unsupported_engine`, or the engine's refusal.
pub fn dispatch_evaluate(
    engine: &dyn AnalyticalEngine,
    request: &EvaluateRequest,
) -> EngineOutcome<EvaluateResponse> {
    if !engine
        .capabilities()
        .answers(&request.query, &request.source)
    {
        return Err(unsupported());
    }
    engine.evaluate_question(request)
}

/// Page `request`'s members on `engine` only if it answers them exactly
/// (`exact_bitemporal`). Unlike an evaluate or profile answer, a page carries
/// no provenance or freshness for the cell to check.
///
/// # Errors
/// As [`dispatch_evaluate`].
pub fn dispatch_members(
    engine: &dyn AnalyticalEngine,
    request: &MembersRequest,
) -> EngineOutcome<MembersResponse> {
    if !engine
        .capabilities()
        .answers(&request.query, &request.source)
    {
        return Err(unsupported());
    }
    engine.query_members(request)
}

/// The typed operations the tenant analytics sidecar serves. No
/// operation carries SQL, a table path or a column expression.
pub trait AnalyticalEngine: Send + Sync {
    /// What this engine answers exactly.
    fn capabilities(&self) -> AnalyticalCapabilities;
    /// The mirror's frontier for a world; a changed model, schema or link
    /// set resets the mirror.
    ///
    /// # Errors
    /// An engine refusal.
    fn mirror_frontier(&self, request: &FrontierRequest) -> EngineOutcome<FrontierResponse>;
    /// Apply one contiguous batch of commits to the mirror.
    ///
    /// # Errors
    /// `analytics.frontier_moved`, or an engine refusal.
    fn mirror_sync(&self, request: &SyncRequest) -> EngineOutcome<FrontierResponse>;
    /// Answer a lowered question, naming the snapshot read; the cell accepts
    /// it only as an exact read (`Freshness::Exact`) of what it prepared.
    ///
    /// # Errors
    /// A Core 03 refusal, a stale source, or an engine refusal.
    fn evaluate_question(&self, request: &EvaluateRequest) -> EngineOutcome<EvaluateResponse>;
    /// Page one bucket's members in identity order.
    ///
    /// # Errors
    /// As [`Self::evaluate_question`].
    fn query_members(&self, request: &MembersRequest) -> EngineOutcome<MembersResponse>;
    /// MANIFEST-LAND-1: land a dataset upload in an attempt the engine mints;
    /// `fetch` downloads the source into the attempt's file.
    ///
    /// # Errors
    /// A `bulk.*` refusal, or an engine refusal.
    fn land_dataset(
        &self,
        request: &LandRequest,
        fetch: &mut dyn FnMut(std::fs::File) -> EngineOutcome<()>,
    ) -> EngineOutcome<LandResponse>;
    /// MANIFEST-LAWS-1: settle a page of an attempt's residue rows.
    ///
    /// # Errors
    /// A stale, busy or unknown attempt, or an engine refusal.
    fn settle_dataset(&self, request: &SettleRequest) -> EngineOutcome<LandResponse>;
    /// MANIFEST-LAND-1: store an attempt's landed files through `send`; a
    /// replay answers the recorded bytes.
    ///
    /// # Errors
    /// A stale, busy or unknown attempt, a digest mismatch, or a refused send.
    fn store_dataset(
        &self,
        body: &StoreBody,
        send: &mut dyn FnMut(&Path, &Path) -> EngineOutcome<()>,
    ) -> EngineOutcome<Box<RawValue>>;
    /// Trace one dataset source row's admission.
    ///
    /// # Errors
    /// A cold dataset, a stale load, or an engine refusal.
    fn query_lineage(&self, request: &LineageRequest) -> EngineOutcome<LineageResponse>;
    /// One filtered, sorted page of a source's rows.
    ///
    /// # Errors
    /// An unknown column, a comparison its kind does not take, or a stale source.
    fn query_page(&self, request: &PageRequest) -> EngineOutcome<PageResponse>;
    /// Exact column profiles of a source, naming the snapshot read; the cell
    /// accepts them only as an exact read (`Freshness::Exact`).
    ///
    /// # Errors
    /// An unknown column or a stale source.
    fn profile_objects(&self, request: &ProfileRequest) -> EngineOutcome<ProfileResponse>;
    /// Export a source's rows into a tenant scratch file.
    ///
    /// # Errors
    /// An unknown column or a stale source.
    fn export_dataset(&self, request: &ExportRequest) -> EngineOutcome<PathBuf>;
}

#[cfg(all(feature = "duckdb", feature = "native"))]
impl AnalyticalEngine for super::engine::Engine {
    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities::DUCKDB
    }
    fn mirror_frontier(&self, request: &FrontierRequest) -> EngineOutcome<FrontierResponse> {
        self.frontier(request)
    }
    fn mirror_sync(&self, request: &SyncRequest) -> EngineOutcome<FrontierResponse> {
        self.sync(request)
    }
    fn evaluate_question(&self, request: &EvaluateRequest) -> EngineOutcome<EvaluateResponse> {
        self.evaluate(request)
    }
    fn query_members(&self, request: &MembersRequest) -> EngineOutcome<MembersResponse> {
        self.members(request)
    }
    fn land_dataset(
        &self,
        request: &LandRequest,
        fetch: &mut dyn FnMut(std::fs::File) -> EngineOutcome<()>,
    ) -> EngineOutcome<LandResponse> {
        self.land(request, fetch)
    }
    fn settle_dataset(&self, request: &SettleRequest) -> EngineOutcome<LandResponse> {
        self.settle(request)
    }
    fn store_dataset(
        &self,
        body: &StoreBody,
        send: &mut dyn FnMut(&Path, &Path) -> EngineOutcome<()>,
    ) -> EngineOutcome<Box<RawValue>> {
        self.store_json(body, send)
    }
    fn query_lineage(&self, request: &LineageRequest) -> EngineOutcome<LineageResponse> {
        self.lineage(request)
    }
    fn query_page(&self, request: &PageRequest) -> EngineOutcome<PageResponse> {
        self.page(request)
    }
    fn profile_objects(&self, request: &ProfileRequest) -> EngineOutcome<ProfileResponse> {
        self.profile(request)
    }
    fn export_dataset(&self, request: &ExportRequest) -> EngineOutcome<PathBuf> {
        self.export(request)
    }
}

#[cfg(all(test, feature = "native"))]
#[path = "backend_tests.rs"]
mod tests;
