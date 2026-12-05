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

/// The `RivetKit` release this host is built against: `rivetkit` and
/// `rivetkit-core` in this workspace's `Cargo.lock`, which a unit test
/// checks. `RivetKit` may commit its own `SQLite` schema migrations before
/// `on_start` admits the cell, so a `RivetKit` change ships only with a Norn
/// storage version bump (`docs/platform/engine-upgrades.md`, "`RivetKit`
/// upgrades").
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
/// `scripts/ci/rivetkit_channel.py` (`core.sh rivet`) keeps the list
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

/// Everything the host reads from its environment.
#[derive(Clone, Default)]
pub struct HostConfig {
    /// `NORN_HOST_PROFILE`: the host's identity and grant profile
    /// (`standard` by default, or `cell_zero` / `cell-zero` for Cell Zero).
    pub profile: HostProfile,
    /// Set when `NORN_HOST_PROFILE` carried an unrecognized value: the gate
    /// and cell open fail closed instead of falling back to `standard`.
    pub profile_invalid: bool,
    /// `NORN_HOST_ISSUER`: the token issuer; required without `fixtures`.
    pub issuer: Option<String>,
    /// `NORN_HOST_JWKS_URL`: the issuer's pinned key document.
    pub jwks_url: Option<String>,
    /// `NORN_LINEAGE_KEY`: the stage secret for lineage handles.
    pub lineage_key: Option<String>,
    /// `NORN_CHECKPOINT_KEY`: the stage secret (64 hex chars) authenticating open checkpoints.
    pub checkpoint_key: Option<String>,
    /// `NORN_SOURCES`: the cell's source connections (JSON array).
    pub sources: String,
    /// The variables the connections read (`NORN_SECRET_*`, `NORN_S3_*`,
    /// `NORN_SOURCE_ALLOWED_HOSTS`), as one JSON object.
    pub connect_vars: String,
    /// `NORN_OLAP_URL`: optional external tenant analytics engine sidecar.
    /// When unset and built with `datafusion`, the host runs `DataFusion` in-process.
    pub olap_url: Option<String>,
    /// `NORN_OLAP_SIGNING_KEY`: the key the cell mints its per-call engine
    /// credentials with (OLAP-CRED-1) when `NORN_OLAP_URL` is set. Not a
    /// connection variable, so no connector ever sees it.
    pub olap_signing_key: Option<String>,
    /// `NORN_OLAP_ENGINE`: the analytics engine the deployment runs
    /// (`datafusion`, the default, or `duckdb`); only its answers count.
    pub olap_engine: Option<String>,
    /// `NORN_OLAP_DATA`: directory for embedded `DataFusion` tenant catalogs
    /// and spill files; defaults to `<temp_dir>/norn-rivet-olap`.
    pub olap_data: Option<PathBuf>,
    /// `NORN_OLAP_MEMORY_LIMIT`: memory bound for embedded `DataFusion`
    /// (default `512MB`).
    pub olap_memory_limit: Option<String>,
    /// `NORN_OLAP_THREADS`: worker thread budget for embedded `DataFusion`
    /// (default `2`).
    pub olap_threads: Option<u32>,
    /// `NORN_STAGE`.
    pub stage: Option<String>,
    /// `NORN_TENANT_ENVIRONMENTS`.
    pub environments: Vec<String>,
    /// `ALLOWED_ORIGINS`.
    pub allowed_origins: Vec<String>,
    /// `NORN_SYNC_STEP_MS`, clamped to 250 ms .. 30 s.
    pub sync_step_ms: u64,
    /// The conformance seams are served: a `conformance` build with
    /// `NORN_STAGE=test` and `NORN_CONFORMANCE=synthetic`.
    pub conformance: bool,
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
            signing_key: self.olap_signing_key.clone(),
            engine: self.olap_engine.clone(),
        }
    }

    /// Directory holding embedded `DataFusion` tenant catalogs and spill files.
    #[must_use]
    pub fn olap_data_dir(&self) -> PathBuf {
        self.olap_data
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("norn-rivet-olap"))
    }

    /// Memory bound for embedded `DataFusion`.
    #[must_use]
    pub fn olap_memory_limit(&self) -> &str {
        self.olap_memory_limit
            .as_deref()
            .unwrap_or(DEFAULT_OLAP_MEMORY_LIMIT)
    }

    /// Worker thread budget for embedded `DataFusion`.
    #[must_use]
    pub fn olap_threads(&self) -> u32 {
        self.olap_threads
            .filter(|threads| *threads > 0)
            .unwrap_or(DEFAULT_OLAP_THREADS)
    }

    /// Whether this host serves analytics in-process with embedded `DataFusion`.
    #[must_use]
    pub fn embedded_olap(&self) -> bool {
        cfg!(feature = "datafusion")
            && self.olap_url.is_none()
            && self
                .olap_engine
                .as_deref()
                .filter(|name| !name.is_empty())
                .is_none_or(|name| name == "datafusion")
    }
}

impl std::fmt::Debug for HostConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostConfig")
            .field("profile", &self.profile)
            .field("profile_invalid", &self.profile_invalid)
            .field("issuer", &self.issuer)
            .field("jwks_url", &self.jwks_url)
            .field("olap_url", &self.olap_url)
            .field("olap_data", &self.olap_data)
            .field("olap_memory_limit", &self.olap_memory_limit)
            .field("olap_threads", &self.olap_threads)
            .field("stage", &self.stage)
            .field("environments", &self.environments)
            .field("conformance", &self.conformance)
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
            profile_invalid,
            issuer: var("NORN_HOST_ISSUER"),
            jwks_url: var("NORN_HOST_JWKS_URL"),
            lineage_key: var("NORN_LINEAGE_KEY"),
            checkpoint_key: var("NORN_CHECKPOINT_KEY"),
            sources: var("NORN_SOURCES").unwrap_or_else(|| "[]".to_owned()),
            connect_vars: connect_vars.to_string(),
            olap_url: var("NORN_OLAP_URL"),
            olap_signing_key: var("NORN_OLAP_SIGNING_KEY"),
            olap_engine: var("NORN_OLAP_ENGINE"),
            olap_data: var("NORN_OLAP_DATA").map(PathBuf::from),
            olap_memory_limit: var("NORN_OLAP_MEMORY_LIMIT"),
            olap_threads: var("NORN_OLAP_THREADS")
                .and_then(|value| value.parse::<u32>().ok())
                .filter(|threads| *threads > 0),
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
            conformance,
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

#[cfg(test)]
pub(crate) mod tests {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::{Signer as _, SigningKey};
    use norn_api::authz::{AccessRequest, Authorizer as _, Operation};
    use norn_cell_do::policy::{Caller, CallerSlot, Provisioners, collection_access};
    use norn_cell_do::principal::{IssuerKeys, PrincipalResolver as _, TokenPrincipals};
    use serde_json::json;

    use super::*;

    const ISSUER: &str = "https://cloud.test";
    const NOW: u64 = 1_770_000_000;
    const CLOUD_TYPES: [&str; 3] = ["cloud.Organization", "cloud.CellInstance", "cloud.ApiKey"];

    pub(crate) fn make_jwks(s: &SigningKey, kid: &str) -> String {
        let x = URL_SAFE_NO_PAD.encode(s.verifying_key().as_bytes());
        json!({"keys":[{"kty":"OKP","crv":"Ed25519","alg":"EdDSA","kid":kid,"x":x}]}).to_string()
    }

    pub(crate) fn sign_jwt(s: &SigningKey, kid: &str, claims: &serde_json::Value) -> String {
        let head = URL_SAFE_NO_PAD.encode(json!({"alg":"EdDSA","kid":kid}).to_string());
        let body = URL_SAFE_NO_PAD.encode(claims.to_string());
        let sig = URL_SAFE_NO_PAD.encode(s.sign(format!("{head}.{body}").as_bytes()).to_bytes());
        format!("{head}.{body}.{sig}")
    }

    fn jwt(s: &SigningKey, sub: &str, kind: &str, org: &str, role: &str, amr: &str) -> String {
        let claims = json!({"iss":ISSUER,"aud":"norn-host","sub":sub,"iat":NOW.saturating_sub(10),
            "exp":NOW.saturating_add(280),"norn":{"kind":kind,"org":org,"role":role,"amr":amr}});
        sign_jwt(s, "k1", &claims)
    }

    fn sc(org: &str, env: &str) -> CellScope {
        CellScope {
            org_id: org.into(),
            environment_id: env.into(),
        }
    }

    #[test]
    fn host_profile_parsing_and_scope_admission() {
        let (st, cz) = (HostProfile::Standard, HostProfile::CellZero);
        for (raw, want) in [
            ("standard", Some(st)),
            ("cell_zero", Some(cz)),
            (" cell-zero ", Some(cz)),
            ("", None),
            ("cloud", None),
            ("CELL_ZERO", None),
        ] {
            assert_eq!(HostProfile::parse(raw), want, "{raw}");
        }
        let non_utf8 = std::env::VarError::NotUnicode(std::ffi::OsString::from("bad"));
        for (raw, want) in [
            (Err(&std::env::VarError::NotPresent), (st, false)),
            (Err(&non_utf8), (st, true)),
            (Ok(""), (st, true)),
            (Ok("   "), (st, true)),
            (Ok("standard"), (st, false)),
            (Ok("cell_zero"), (cz, false)),
            (Ok("unknown"), (st, true)),
        ] {
            assert_eq!(resolve_host_profile(raw), want);
        }
        for (org, env, ok) in [
            (CELL_ZERO_ORG, "prod", true),
            ("org_demo", "dev", false),
            ("org_tenant", "prod", false),
        ] {
            let s = sc(org, env);
            assert!(cz.admits_scope(&s) == ok && st.admits_scope(&s));
        }
        let ver = |p: HostProfile| (p.role_table().version, p.grant_table().version);
        assert_eq!(ver(cz), (CELL_ZERO_ROLES.version, CELL_ZERO_GRANTS.version));
        assert_eq!(ver(st), (STUDIO_ROLES.version, DEMO_GRANTS.version));
    }

    #[test]
    fn cell_zero_authz_rejects_foreign_and_retains_roles_across_jwks_refresh() {
        let (s, cz) = (SigningKey::from_bytes(&[7; 32]), CELL_ZERO_ORG);
        let (doc, scope, slot) = (
            make_jwks(&s, "k1"),
            sc(cz, "prod"),
            Arc::new(CallerSlot::default()),
        );
        let rt = HostProfile::CellZero.role_table();
        let p =
            TokenPrincipals::with_roles(ISSUER, &doc, rt, scope.clone(), Arc::clone(&slot), NOW)
                .expect("principals");
        let set = format!(
            "[{},{},{},{}]",
            include_str!("../../../registry/packs/cloud/artifacts/cloud.Organization.entity.json"),
            include_str!("../../../registry/packs/cloud/artifacts/cloud.CellInstance.entity.json"),
            include_str!("../../../registry/packs/cloud/artifacts/cloud.ApiKey.entity.json"),
            include_str!("../../../registry/packs/cloud/artifacts/cloud.access.policy.json"),
        );
        let reads = norn_cell_do::reads::compile_set(&set).expect("cloud reads");
        let grants = HostProfile::CellZero.grant_table();
        let prov = Provisioners::new(grants, Arc::clone(&slot));
        let authz = |actor: Option<&str>| {
            let req = AccessRequest {
                scope: &scope,
                actor,
                operation: Operation::ProvisionCell,
            };
            prov.authorize(&req).is_ok()
        };
        assert!(CLOUD_TYPES.iter().all(|t| reads.governs(t)));
        for (sub, kind, role, amr, admin) in [
            ("rec-1", "service", "cloud.reconciler", "api_key", false),
            ("viewer-1", "user", "cloud.viewer", "password", false),
            ("operator-1", "service", "cloud.operator", "api_key", false),
            ("admin-1", "user", "cloud.admin", "password", true),
        ] {
            let auth = format!("Bearer {}", jwt(&s, sub, kind, cz, role, amr));
            let sub_id = p.resolve(Some(&auth), NOW).expect(role);
            let c = slot.current().expect("caller");
            assert!(c.roles == [role] && sub_id == format!("{kind}:{sub}"));
            assert!(c.actor_kind == kind && c.role_table == CELL_ZERO_ROLES.version);
            let caps = grants.capabilities(&c.roles);
            if role == "cloud.reconciler" {
                assert_eq!(caps, [ReadCapability::Population, ReadCapability::Values]);
                assert_eq!(DEMO_GRANTS.capabilities(&c.roles), Vec::new());
            }
            let src = caps.contains(&ReadCapability::Sources);
            let w = grants.writes_definitions(&c.roles);
            assert_eq!((w, grants.provisions(&c.roles), src), (admin, admin, admin));
            for t in CLOUD_TYPES {
                for cap in [ReadCapability::Population, ReadCapability::Values] {
                    let acc = collection_access(&scope, &c.subject_id, cap, t);
                    assert!(reads.permits_request(&c, &acc));
                }
            }
            assert_eq!(authz(Some(&sub_id)), admin);
            p.end_request();
        }
        assert!(p.resolve(None, NOW).is_none() && slot.current().is_none() && !authz(None));
        for (kind, org, role, amr) in [
            ("user", cz, "owner", "password"),
            ("user", cz, "admin", "password"),
            ("user", cz, "member", "password"),
            ("user", cz, "viewer", "password"),
            ("service", cz, "cloud.admin", "api_key"),
            ("service", "org_other", "cloud.reconciler", "api_key"),
        ] {
            let auth = format!("Bearer {}", jwt(&s, "u1", kind, org, role, amr));
            assert!(p.resolve(Some(&auth), NOW).is_none() && slot.current().is_none());
            p.end_request();
        }
        let out = Caller {
            subject_id: "user:outsider".into(),
            roles: vec!["owner".into()],
            actor_kind: "user",
            role_table: STUDIO_ROLES.version,
            accountable_person: None,
        };
        assert_eq!(grants.capabilities(&out.roles), Vec::new());
        assert!(!grants.writes_definitions(&out.roles) && !grants.provisions(&out.roles));
        let acc = |t| collection_access(&scope, &out.subject_id, ReadCapability::Population, t);
        assert!(
            CLOUD_TYPES
                .iter()
                .all(|t| !reads.permits_request(&out, &acc(t)))
        );
        let rec = jwt(&s, "rec-1", "service", cz, "cloud.reconciler", "api_key");
        let stu = jwt(&s, "u1", "user", cz, "owner", "password");
        let keys = IssuerKeys::with_roles(ISSUER, &doc, rt, NOW).expect("issuer keys");
        for t in [NOW, NOW.saturating_add(60)] {
            if t != NOW {
                keys.replace_jwks(&doc, t).expect("jwks refresh");
            }
            assert!(
                keys.principal(&rec, &scope, t).is_some()
                    && keys.principal(&stu, &scope, t).is_none()
            );
        }
    }

    #[test]
    fn engine_transport_refuses_cleartext_tokens_off_the_machine() {
        let flag = Some(PLAINTEXT_SINGLE_HOST);
        for (ep, f, ok) in [
            ("https://default:t@10.0.0.2:6420", None, true),
            ("wss://default:t@lb.rivet.internal:6420", None, false),
            ("http://default:t@127.0.0.1:6420", None, true),
            ("http://default:t@[::1]:6420", None, true),
            ("http://default:t@localhost:6420", None, true),
            ("http://default:t@lb:6420", flag, true),
            ("http://default:t@10.0.0.2:6420", None, false),
            ("http://default:t@lb:6420", None, false),
            ("http://default:t@10.0.0.2:6420", Some("1"), false),
            ("ftp://default:t@10.0.0.2", None, false),
            ("not a url", None, false),
        ] {
            assert_eq!(check_engine_transport(ep, f).is_ok(), ok, "{ep}");
        }
        let refused = check_engine_transport("http://default:secret-token@10.0.0.2:6420", None);
        assert!(refused.is_err_and(|m| !m.contains("secret-token")));
    }

    #[test]
    fn rivetkit_pin_matches_the_lock_and_the_storage_version() {
        let lock = include_str!("../Cargo.lock");
        for name in ["rivetkit", "rivetkit-core"] {
            let entry = format!("name = \"{name}\"\nversion = \"{RIVETKIT_VERSION}\"");
            assert!(lock.contains(&entry), "{name}");
        }
        let pin = format!("rivetkit = {{ version = \"={RIVETKIT_VERSION}\"");
        assert!(include_str!("../Cargo.toml").contains(&pin));
        let last = RIVETKIT_CHANNEL.last().expect("channel lists this release");
        assert!(last.rivetkit == RIVETKIT_VERSION && last.from_storage <= STORAGE_VERSION);
        for p in RIVETKIT_CHANNEL.windows(2) {
            assert!(p[0].from_storage < p[1].from_storage && p[0].rivetkit != p[1].rivetkit);
        }
    }
}
