//! The host's pinned configuration, read once from the environment. The same
//! variables as the Durable Object host's Worker (`apps/norn-cell-do`), so a
//! stage configures both the same way; nothing here is taken from a request.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use norn_api::authz::ReadCapability;
use norn_api::principal::{RoleTable, STUDIO_ROLES};
use norn_api::scope::CellScope;
use norn_cell::engine_release::{EngineVersion, STORAGE_VERSION, UPGRADES_FROM};
use norn_cell_do::policy::{DEMO_GRANTS, GrantTable};

/// Cell Zero's own organization id (`registry/packs/cloud/actions.ts`).
pub const CELL_ZERO_ORG: &str = "norn_cloud";

/// Norn Cloud's control-plane ("Cell Zero") roles (`cloud.access.policy`).
///
/// - `cloud.viewer`: read-only access (users or service keys).
/// - `cloud.operator`: reads plus cell request and drain (users or service keys).
/// - `cloud.reconciler`: reads plus provisioning transitions and quota recount
///   (service keys or users).
/// - `cloud.admin`: organizations, quotas, API keys, definition writes and cell
///   provisioning (human users only; never a service key).
pub const CELL_ZERO_ROLES: RoleTable = RoleTable {
    version: "cell-zero-roles/1",
    entries: &[
        ("cloud.viewer", &["cloud.viewer"], true),
        ("cloud.operator", &["cloud.operator"], true),
        ("cloud.reconciler", &["cloud.reconciler"], true),
        ("cloud.admin", &["cloud.admin"], false),
    ],
};

/// Cell Zero's host read, definition-write, and provisioning grant table over
/// [`CELL_ZERO_ROLES`].
///
/// Every declared `cloud.*` role holds `Population` and `Values` capabilities
/// so the cloud pack's declared `norn.read` rules (`cloud.access.policy`:
/// `read_orgs`, `read_cells`, `read_keys`) govern reads of `cloud.Organization`,
/// `cloud.CellInstance`, and `cloud.ApiKey`, and so `cloud.operator`,
/// `cloud.reconciler`, and `cloud.admin` can perform fenced slice/aggregate
/// reads inside their governed actions. Only `cloud.admin` holds `Sources`,
/// definition-write, and cell-provisioning authority. Non-cloud roles hold
/// nothing and fail closed.
pub const CELL_ZERO_GRANTS: GrantTable = GrantTable {
    version: "norn-cell-zero-grants/1",
    entries: &[
        (
            "cloud.viewer",
            &[ReadCapability::Population, ReadCapability::Values],
        ),
        (
            "cloud.operator",
            &[ReadCapability::Population, ReadCapability::Values],
        ),
        (
            "cloud.reconciler",
            &[ReadCapability::Population, ReadCapability::Values],
        ),
        (
            "cloud.admin",
            &[
                ReadCapability::Population,
                ReadCapability::Values,
                ReadCapability::Sources,
            ],
        ),
    ],
    definition_writers: &["cloud.admin"],
    provisioners: &["cloud.admin"],
};

/// The host's identity and grant profile, pinned by `NORN_HOST_PROFILE`
/// (never chosen by a request).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HostProfile {
    /// Standard multi-tenant Studio host ([`STUDIO_ROLES`], [`DEMO_GRANTS`]).
    #[default]
    Standard,
    /// Norn Cloud's control plane ("Cell Zero"): serves only [`CELL_ZERO_ORG`],
    /// maps verified JWT tokens through [`CELL_ZERO_ROLES`], and grants access
    /// through [`CELL_ZERO_GRANTS`] alongside the cloud pack's declared
    /// `norn.read` policy.
    CellZero,
}

impl HostProfile {
    /// Parse a `NORN_HOST_PROFILE` environment value. Returns `None` for any
    /// unrecognized value so the host fails closed.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "standard" => Some(Self::Standard),
            "cell_zero" | "cell-zero" => Some(Self::CellZero),
            _ => None,
        }
    }

    /// The declared token role table for this profile.
    #[must_use]
    pub const fn role_table(self) -> &'static RoleTable {
        match self {
            Self::Standard => &STUDIO_ROLES,
            Self::CellZero => &CELL_ZERO_ROLES,
        }
    }

    /// The declared host grant table for this profile.
    #[must_use]
    pub const fn grant_table(self) -> &'static GrantTable {
        match self {
            Self::Standard => &DEMO_GRANTS,
            Self::CellZero => &CELL_ZERO_GRANTS,
        }
    }

    /// Whether this profile serves cells of `scope`.
    #[must_use]
    pub fn admits_scope(self, scope: &CellScope) -> bool {
        match self {
            Self::Standard => true,
            Self::CellZero => scope.org_id == CELL_ZERO_ORG,
        }
    }
}

/// Stages a `fixtures` build may serve.
pub const FIXTURE_STAGES: &[&str] = &["smoke", "test"];
/// Environments a tenant cell may exist in when `NORN_TENANT_ENVIRONMENTS`
/// is unset.
const DEFAULT_ENVIRONMENTS: &str = "dev,prod";
/// SYNC-YIELD-2: the default sync step budget.
const STEP_BUDGET_MS: u64 = 1500;
/// Default memory cap for the embedded `DataFusion` engine when `NORN_OLAP_MEMORY_LIMIT` is unset.
pub const DEFAULT_OLAP_MEMORY_LIMIT: &str = "512MB";
/// Default worker thread budget for the embedded `DataFusion` engine when `NORN_OLAP_THREADS` is unset.
pub const DEFAULT_OLAP_THREADS: u32 = 2;
/// Maximum worker thread budget for the embedded `DataFusion` engine.
pub const MAX_OLAP_THREADS: u32 = 32;

/// The `RivetKit` release this host is built against: `rivetkit` and
/// `rivetkit-core` in this workspace's `Cargo.lock`, which a unit test
/// checks. `RivetKit` may commit its own `SQLite` schema migrations before
/// `on_start` admits the cell, so a `RivetKit` change ships only with a Norn
/// storage version bump.
pub const RIVETKIT_VERSION: &str = "3.1.1";

/// One `RivetKit` release of the release channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RivetkitRelease {
    /// The `RivetKit` version.
    pub rivetkit: &'static str,
    /// The first Norn storage version written under it. Every cell stamped
    /// at or above it, and below the next release's, was written by this
    /// `RivetKit`.
    pub from_storage: u32,
}

/// The allowed-upgrade list: every `RivetKit` release whose cells this host
/// opens, oldest first. The last is [`RIVETKIT_VERSION`], and each starts at
/// a storage version above the one before it, so a cell written under a
/// newer `RivetKit` carries a newer storage version and is refused
/// (`core.engine.downgrade`). Dropping the oldest entries retires their
/// releases: [`ADMISSION_FLOOR`] rises past their storage versions, so the
/// host refuses their cells (`core.engine.upgrade_unsupported`).
/// `norn-gate rivetkit-channel --require-lock` keeps the list
/// append-only against the pull request's base and requires the entry of a
/// new release at a storage version above the base's.
pub const RIVETKIT_CHANNEL: &[RivetkitRelease] = &[RivetkitRelease {
    rivetkit: "3.1.1",
    from_storage: 4,
}];

/// The oldest storage version a cell on this host may carry: the lowest
/// `from_storage` of the retained [`RIVETKIT_CHANNEL`]. A cell stamped below
/// it was written under a retired `RivetKit` release (or none), whose
/// `SQLite` schema this `RivetKit` may already have migrated at startup.
pub const ADMISSION_FLOOR: u32 = admission_floor(RIVETKIT_CHANNEL);

/// The window the Rivet host admits cells in: this engine's storage
/// version, and the higher of its own upgrade floor and [`ADMISSION_FLOOR`].
pub const RIVET_ENGINE: EngineVersion = EngineVersion {
    storage: STORAGE_VERSION,
    upgrades_from: if ADMISSION_FLOOR > UPGRADES_FROM {
        ADMISSION_FLOOR
    } else {
        UPGRADES_FROM
    },
};

/// The lowest `from_storage` of `channel`; an empty channel admits nothing.
pub(crate) const fn admission_floor(channel: &[RivetkitRelease]) -> u32 {
    let mut floor = u32::MAX;
    let mut rest = channel;
    while let Some((release, tail)) = rest.split_first() {
        if release.from_storage < floor {
            floor = release.from_storage;
        }
        rest = tail;
    }
    floor
}

/// Whether the configured profile could be resolved.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum ProfileAdmission {
    /// A valid profile was configured or the default applies.
    #[default]
    Valid,
    /// The environment requested an invalid profile.
    Invalid,
}

impl From<bool> for ProfileAdmission {
    fn from(invalid: bool) -> Self {
        if invalid { Self::Invalid } else { Self::Valid }
    }
}

/// Everything the host reads from its environment.
#[derive(Clone, Default)]
pub struct HostConfig {
    /// `NORN_HOST_PROFILE`: the host's identity and grant profile
    /// (`standard` by default, or `cell_zero` / `cell-zero` for Cell Zero).
    pub profile: HostProfile,
    /// Set when `NORN_HOST_PROFILE` carried an unrecognized value: the gate
    /// and cell open fail closed instead of falling back to `standard`.
    pub profile_admission: ProfileAdmission,
    /// Token issuer and its pinned keys.
    pub authentication: HostAuthentication,
    /// Secrets used for lineage, checkpoint, and session capability authentication.
    pub storage_secrets: StorageSecrets,
    /// Pluggable telemetry sink configuration (PostHog-compatible and/or Norn analytics).
    pub telemetry: TelemetryConfig,
    /// `NORN_SOURCES`: the cell's source connections (JSON array).
    pub sources: String,
    /// The variables the connections read (`NORN_SECRET_*`, `NORN_S3_*`,
    /// `NORN_SOURCE_ALLOWED_HOSTS`), as one JSON object.
    pub connect_vars: String,
    /// Deployment analytics endpoint, signing key, and engine selection.
    pub external_olap: ExternalOlap,
    /// Storage and resource settings for embedded analytics.
    pub embedded_olap_settings: EmbeddedOlap,
    /// `NORN_STAGE`.
    pub stage: Option<String>,
    /// `NORN_TENANT_ENVIRONMENTS`.
    pub environments: Vec<String>,
    /// `ALLOWED_ORIGINS`.
    pub allowed_origins: Vec<String>,
    /// `NORN_SYNC_STEP_MS`, clamped to 250 ms .. 30 s.
    pub sync_step_ms: u64,
    /// `NORN_WEB_FETCH_DOMAINS`: each cell's `norn_web_fetch` allowlist.
    pub web_fetch: norn_api::web_fetch::WebFetchDomains,
    /// The conformance seams are served: a `conformance` build with
    /// `NORN_STAGE=test` and `NORN_CONFORMANCE=synthetic`.
    pub conformance: bool,
    /// Trusted host transport for the signed federation outbox. When absent,
    /// ordinary actor alarms leave federation delivery inactive.
    /// The host also supplies the reviewed mount through this integration.
    pub federation_host: Option<Arc<dyn crate::actor::FederationHost>>,
}

/// Storage and resource settings for embedded analytics.
#[derive(Clone, Default)]
pub struct EmbeddedOlap {
    /// `NORN_OLAP_DATA`: directory for embedded `DataFusion` tenant catalogs
    /// and spill files; defaults to `<temp_dir>/norn-rivet-olap`.
    pub data_dir: Option<PathBuf>,
    /// `NORN_OLAP_MEMORY_LIMIT`: memory bound for embedded `DataFusion`
    /// (default `512MB`).
    pub memory_limit: Option<String>,
    /// `NORN_OLAP_THREADS`: runtime workers and scan partitions for embedded `DataFusion`
    /// (default `2`).
    pub threads: Option<u32>,
}

/// Deployment analytics endpoint, signing key, and engine selection.
#[derive(Clone, Default)]
pub struct ExternalOlap {
    /// `NORN_OLAP_URL`: optional external tenant analytics engine sidecar.
    /// When unset and built with `datafusion`, the host runs `DataFusion` in-process.
    pub url: Option<String>,
    /// `NORN_OLAP_SIGNING_KEY`: the key the cell mints its per-call engine
    /// credentials with (OLAP-CRED-1) when `NORN_OLAP_URL` is set. Not a
    /// connection variable, so no connector ever sees it.
    pub signing_key: Option<String>,
    /// `NORN_OLAP_ENGINE`: the analytics engine the deployment runs
    /// (`datafusion`, the default, or `duckdb`); only its answers count.
    pub engine: Option<String>,
}

/// Secrets used for lineage, checkpoint, and session capability authentication.
#[derive(Clone, Default)]
pub struct StorageSecrets {
    /// `NORN_LINEAGE_KEY`: the stage secret for lineage handles.
    pub lineage_key: Option<String>,
    /// `NORN_CHECKPOINT_KEY`: the stage secret (64 hex chars) authenticating open checkpoints.
    pub checkpoint_key: Option<String>,
    /// `NORN_SESSION_KEY`: the stage secret (at least 32 UTF-8 bytes) signing `SessionActor`
    /// capabilities and control frames.
    pub session_key: Option<String>,
}

/// Optional vendor-neutral telemetry sink configuration, read once from the environment.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TelemetryConfig {
    /// `NORN_TELEMETRY_POSTHOG_KEY` (fallback `POSTHOG_API_KEY`): project API key for the
    /// PostHog-compatible `/batch` adapter.
    pub posthog_api_key: Option<String>,
    /// `NORN_TELEMETRY_POSTHOG_HOST` (fallback `POSTHOG_HOST`): ingest host for the
    /// PostHog-compatible `/batch` adapter.
    pub posthog_host: Option<String>,
    /// `NORN_TELEMETRY_NORN_URL`: optional Norn analytics ingest endpoint receiving canonical
    /// `TelemetryEvent` batches.
    pub norn_ingest_url: Option<String>,
}

impl std::fmt::Debug for TelemetryConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryConfig")
            .field("posthog_configured", &self.posthog_api_key.is_some())
            .field("posthog_host", &self.posthog_host)
            .field("norn_ingest_url", &self.norn_ingest_url)
            .finish()
    }
}

/// Token issuer and its pinned keys.
#[derive(Clone, Default)]
pub struct HostAuthentication {
    /// `NORN_HOST_ISSUER`: the token issuer; required without `fixtures`.
    pub issuer: Option<String>,
    /// `NORN_HOST_JWKS_URL`: the issuer's pinned key document.
    pub jwks_url: Option<String>,
}

impl HostAuthentication {
    /// Build token authentication with an explicit issuer and pinned key URL.
    #[must_use]
    pub const fn pinned(issuer: String, jwks_url: String) -> Self {
        Self {
            issuer: Some(issuer),
            jwks_url: Some(jwks_url),
        }
    }
}

/// What the cell needs to call the tenant analytics engine.
#[derive(Clone)]
pub struct Olap {
    /// `NORN_OLAP_SIGNING_KEY`.
    pub signing_key: Option<String>,
    /// `NORN_OLAP_ENGINE`.
    pub engine: Option<String>,
}

impl HostConfig {
    /// The analytics engine settings the cell is opened with.
    #[must_use]
    pub fn olap(&self) -> Olap {
        Olap {
            signing_key: self.external_olap.signing_key.clone(),
            engine: self.external_olap.engine.clone(),
        }
    }

    /// Directory holding embedded `DataFusion` tenant catalogs and spill files.
    #[must_use]
    pub fn olap_data_dir(&self) -> PathBuf {
        self.embedded_olap_settings
            .data_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("norn-rivet-olap"))
    }

    /// Memory bound for embedded `DataFusion`.
    #[must_use]
    pub fn olap_memory_limit(&self) -> &str {
        self.embedded_olap_settings
            .memory_limit
            .as_deref()
            .unwrap_or(DEFAULT_OLAP_MEMORY_LIMIT)
    }

    /// Worker thread budget for embedded `DataFusion`, clamped to `1..=MAX_OLAP_THREADS`.
    #[must_use]
    pub fn olap_threads(&self) -> u32 {
        self.embedded_olap_settings
            .threads
            .filter(|threads| *threads > 0)
            .map_or(DEFAULT_OLAP_THREADS, |threads| {
                threads.min(MAX_OLAP_THREADS)
            })
    }

    /// Whether this host serves analytics in-process with embedded `DataFusion`.
    #[must_use]
    pub fn embedded_olap(&self) -> bool {
        cfg!(feature = "datafusion")
            && self.external_olap.url.is_none()
            && self
                .external_olap
                .engine
                .as_deref()
                .filter(|name| !name.is_empty())
                .is_none_or(|name| name == "datafusion")
    }
}

impl std::fmt::Debug for HostConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostConfig")
            .field("profile", &self.profile)
            .field(
                "profile_invalid",
                &(self.profile_admission == ProfileAdmission::Invalid),
            )
            .field("issuer", &self.authentication.issuer)
            .field("jwks_url", &self.authentication.jwks_url)
            .field("olap_url", &self.external_olap.url)
            .field("olap_data", &self.embedded_olap_settings.data_dir)
            .field(
                "olap_memory_limit",
                &self.embedded_olap_settings.memory_limit,
            )
            .field("olap_threads", &self.embedded_olap_settings.threads)
            .field("stage", &self.stage)
            .field("environments", &self.environments)
            .field("conformance", &self.conformance)
            .field("telemetry", &self.telemetry)
            .finish_non_exhaustive()
    }
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn resolve_host_profile(raw: Result<&str, &std::env::VarError>) -> (HostProfile, bool) {
    match raw {
        Err(std::env::VarError::NotPresent) => (HostProfile::Standard, false),
        Err(std::env::VarError::NotUnicode(_)) => {
            tracing::error!("NORN_HOST_PROFILE is not valid UTF-8; host will fail closed");
            (HostProfile::Standard, true)
        }
        Ok(raw) => {
            if let Some(profile) = HostProfile::parse(raw) {
                (profile, false)
            } else {
                tracing::error!(
                    value = %raw,
                    "NORN_HOST_PROFILE is not recognized; host will fail closed"
                );
                (HostProfile::Standard, true)
            }
        }
    }
}

impl HostConfig {
    /// Read the configuration from the environment.
    #[must_use]
    pub fn from_env() -> Self {
        let (profile, profile_invalid) =
            resolve_host_profile(std::env::var("NORN_HOST_PROFILE").as_deref());
        let stage = var("NORN_STAGE");
        let connect_vars = std::env::vars()
            .filter(|(name, _)| {
                name.starts_with("NORN_SECRET_")
                    || name.starts_with("NORN_S3_")
                    || name == "NORN_SOURCE_ALLOWED_HOSTS"
            })
            .map(|(name, value)| (name, serde_json::Value::String(value)))
            .collect::<serde_json::Map<String, serde_json::Value>>();
        let connect_vars = serde_json::Value::Object(connect_vars);
        let environments = var("NORN_TENANT_ENVIRONMENTS")
            .unwrap_or_else(|| DEFAULT_ENVIRONMENTS.to_owned())
            .split(',')
            .map(str::trim)
            .filter(|env| crate::router::environment_part(env))
            .map(str::to_owned)
            .collect();
        let sync_step_ms = var("NORN_SYNC_STEP_MS")
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|ms| *ms > 0)
            .map_or(STEP_BUDGET_MS, |ms| ms.clamp(250, 30_000));
        let conformance = cfg!(feature = "conformance")
            && stage.as_deref() == Some("test")
            && var("NORN_CONFORMANCE").as_deref() == Some("synthetic");
        Self {
            profile,
            profile_admission: ProfileAdmission::from(profile_invalid),
            authentication: HostAuthentication {
                issuer: var("NORN_HOST_ISSUER"),
                jwks_url: var("NORN_HOST_JWKS_URL"),
            },
            storage_secrets: StorageSecrets {
                lineage_key: var("NORN_LINEAGE_KEY"),
                checkpoint_key: var("NORN_CHECKPOINT_KEY"),
                session_key: var("NORN_SESSION_KEY"),
            },
            telemetry: TelemetryConfig {
                posthog_api_key: var("NORN_TELEMETRY_POSTHOG_KEY")
                    .or_else(|| var("POSTHOG_API_KEY")),
                posthog_host: var("NORN_TELEMETRY_POSTHOG_HOST").or_else(|| var("POSTHOG_HOST")),
                norn_ingest_url: var("NORN_TELEMETRY_NORN_URL"),
            },
            sources: var("NORN_SOURCES").unwrap_or_else(|| "[]".to_owned()),
            connect_vars: connect_vars.to_string(),
            external_olap: ExternalOlap {
                url: var("NORN_OLAP_URL"),
                signing_key: var("NORN_OLAP_SIGNING_KEY"),
                engine: var("NORN_OLAP_ENGINE"),
            },
            embedded_olap_settings: EmbeddedOlap {
                data_dir: var("NORN_OLAP_DATA").map(PathBuf::from),
                memory_limit: var("NORN_OLAP_MEMORY_LIMIT"),
                threads: var("NORN_OLAP_THREADS")
                    .and_then(|value| value.parse::<u32>().ok())
                    .filter(|threads| *threads > 0)
                    .map(|threads| threads.min(MAX_OLAP_THREADS)),
            },
            stage,
            environments,
            allowed_origins: var("ALLOWED_ORIGINS")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|origin| !origin.is_empty())
                .map(str::to_owned)
                .collect(),
            sync_step_ms,
            web_fetch: crate::web_fetch::domains(var("NORN_WEB_FETCH_DOMAINS").as_deref()),
            conformance,
            federation_host: None,
        }
    }
}

static CONFIG: OnceLock<Arc<HostConfig>> = OnceLock::new();

/// Install the process's configuration (once, before serving).
pub fn install(config: HostConfig) -> Arc<HostConfig> {
    Arc::clone(CONFIG.get_or_init(|| Arc::new(config)))
}

/// The installed configuration, or the environment's.
#[must_use]
pub fn get() -> Arc<HostConfig> {
    Arc::clone(CONFIG.get_or_init(|| Arc::new(HostConfig::from_env())))
}

/// The value of `NORN_RIVET_PLAINTEXT_ENGINE` that allows a plaintext engine
/// endpoint on a single machine's private bridge network (the compose stacks).
pub const PLAINTEXT_SINGLE_HOST: &str = "single-host";

/// Refuse an engine endpoint that would carry the admin token in cleartext
/// across a network. `RIVET_ENDPOINT` holds the token (it travels in every
/// request and in the node socket's handshake), so it must be `https` except
/// for a loopback address or when the operator states with
/// `NORN_RIVET_PLAINTEXT_ENGINE=single-host` that the engine is on the same
/// machine's bridge network. The error never repeats the endpoint, which
/// holds the token.
///
/// # Errors
/// A description of why the endpoint is refused.
pub fn check_engine_transport(endpoint: &str, plaintext: Option<&str>) -> Result<(), String> {
    let url = reqwest::Url::parse(endpoint)
        .map_err(|_unparsed| "RIVET_ENDPOINT is not a URL".to_owned())?;
    match url.scheme() {
        "https" => Ok(()),
        "http" => {
            let host = url.host_str().unwrap_or_default();
            let bare = host.trim_start_matches('[').trim_end_matches(']');
            let loopback = host == "localhost"
                || bare
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback());
            if loopback || plaintext == Some(PLAINTEXT_SINGLE_HOST) {
                Ok(())
            } else {
                Err(
                    "RIVET_ENDPOINT is plaintext http to a non-loopback engine, which would send \
                     the admin token in cleartext: use https, or set \
                     NORN_RIVET_PLAINTEXT_ENGINE=single-host \
                     when the engine is on this machine's bridge network"
                        .to_owned(),
                )
            }
        }
        _other => Err("RIVET_ENDPOINT must be https (or http to loopback)".to_owned()),
    }
}
