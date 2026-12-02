//! The host's pinned configuration, read once from the environment. The same
//! variables as the Durable Object host's Worker (`apps/norn-cell-do`), so a
//! stage configures both the same way; nothing here is taken from a request.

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
    /// `NORN_OLAP_URL`: the tenant analytics engine.
    pub olap_url: Option<String>,
    /// `NORN_OLAP_SIGNING_KEY`: the key the cell mints its per-call engine
    /// credentials with (OLAP-CRED-1). Not a connection variable, so no
    /// connector ever sees it.
    pub olap_signing_key: Option<String>,
    /// `NORN_OLAP_ENGINE`: the analytics engine the deployment runs
    /// (`duckdb`, the default, or `datafusion`); only its answers count.
    pub olap_engine: Option<String>,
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
}

impl std::fmt::Debug for HostConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostConfig")
            .field("profile", &self.profile)
            .field("profile_invalid", &self.profile_invalid)
            .field("issuer", &self.issuer)
            .field("jwks_url", &self.jwks_url)
            .field("olap_url", &self.olap_url)
            .field("stage", &self.stage)
            .field("environments", &self.environments)
            .field("conformance", &self.conformance)
            .finish_non_exhaustive()
    }
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

impl HostConfig {
    /// Read the configuration from the environment.
    #[must_use]
    pub fn from_env() -> Self {
        let (profile, profile_invalid) = match var("NORN_HOST_PROFILE") {
            None => (HostProfile::Standard, false),
            Some(raw) => match HostProfile::parse(&raw) {
                Some(profile) => (profile, false),
                None => {
                    tracing::error!(
                        value = %raw,
                        "NORN_HOST_PROFILE is not recognized; host will fail closed"
                    );
                    (HostProfile::Standard, true)
                }
            },
        };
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
mod tests {
    use std::sync::Arc;

    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::{Signer as _, SigningKey};
    use norn_api::authz::{AccessRequest, Authorizer as _, Operation, ReadCapability};
    use norn_api::principal::STUDIO_ROLES;
    use norn_api::scope::CellScope;
    use norn_cell::engine_release::STORAGE_VERSION;
    use norn_cell_do::policy::{Caller, CallerSlot, DEMO_GRANTS, Provisioners, collection_access};
    use norn_cell_do::principal::{IssuerKeys, PrincipalResolver as _, TokenPrincipals};
    use serde_json::json;

    use super::{
        CELL_ZERO_GRANTS, CELL_ZERO_ORG, CELL_ZERO_ROLES, HostProfile, PLAINTEXT_SINGLE_HOST,
        RIVETKIT_CHANNEL, RIVETKIT_VERSION, check_engine_transport,
    };

    const TEST_ISSUER: &str = "https://cloud.test";
    const TEST_NOW: u64 = 1_770_000_000;

    fn test_signing_key() -> SigningKey {
        SigningKey::from_bytes(&[7; 32])
    }

    fn test_jwks(signer: &SigningKey) -> String {
        json!({
            "keys": [{
                "kty": "OKP",
                "crv": "Ed25519",
                "alg": "EdDSA",
                "kid": "k1",
                "x": URL_SAFE_NO_PAD.encode(signer.verifying_key().as_bytes())
            }]
        })
        .to_string()
    }

    fn sign_token(
        signer: &SigningKey,
        sub: &str,
        kind: &str,
        org: &str,
        role: &str,
        amr: &str,
    ) -> String {
        let claims = json!({
            "iss": TEST_ISSUER,
            "aud": "norn-host",
            "sub": sub,
            "iat": TEST_NOW.saturating_sub(10),
            "exp": TEST_NOW.saturating_add(280),
            "norn": {
                "kind": kind,
                "org": org,
                "role": role,
                "amr": amr
            }
        });
        let head = URL_SAFE_NO_PAD.encode(json!({ "alg": "EdDSA", "kid": "k1" }).to_string());
        let body = URL_SAFE_NO_PAD.encode(claims.to_string());
        let signature = signer.sign(format!("{head}.{body}").as_bytes());
        format!(
            "{head}.{body}.{}",
            URL_SAFE_NO_PAD.encode(signature.to_bytes())
        )
    }

    #[test]
    fn host_profile_parsing_and_scope_admission() {
        assert_eq!(HostProfile::parse("standard"), Some(HostProfile::Standard));
        assert_eq!(HostProfile::parse("cell_zero"), Some(HostProfile::CellZero));
        assert_eq!(
            HostProfile::parse(" cell-zero "),
            Some(HostProfile::CellZero)
        );
        assert_eq!(HostProfile::parse(""), None);
        assert_eq!(HostProfile::parse("cloud"), None);
        assert_eq!(HostProfile::parse("CELL_ZERO"), None);

        let cell_zero_scope = CellScope {
            org_id: CELL_ZERO_ORG.to_owned(),
            environment_id: "prod".to_owned(),
        };
        let demo_scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "dev".to_owned(),
        };
        let tenant_scope = CellScope {
            org_id: "org_tenant".to_owned(),
            environment_id: "prod".to_owned(),
        };
        assert!(HostProfile::CellZero.admits_scope(&cell_zero_scope));
        assert!(!HostProfile::CellZero.admits_scope(&demo_scope));
        assert!(!HostProfile::CellZero.admits_scope(&tenant_scope));
        assert!(HostProfile::Standard.admits_scope(&cell_zero_scope));
        assert!(HostProfile::Standard.admits_scope(&demo_scope));
        assert!(HostProfile::Standard.admits_scope(&tenant_scope));

        assert_eq!(
            HostProfile::CellZero.role_table().version,
            CELL_ZERO_ROLES.version
        );
        assert_eq!(
            HostProfile::CellZero.grant_table().version,
            CELL_ZERO_GRANTS.version
        );
        assert_eq!(
            HostProfile::Standard.role_table().version,
            STUDIO_ROLES.version
        );
        assert_eq!(
            HostProfile::Standard.grant_table().version,
            DEMO_GRANTS.version
        );
    }

    const CLOUD_TYPES: [&str; 3] = ["cloud.Organization", "cloud.CellInstance", "cloud.ApiKey"];

    fn cell_zero_scope() -> CellScope {
        CellScope {
            org_id: CELL_ZERO_ORG.to_owned(),
            environment_id: "prod".to_owned(),
        }
    }

    fn cloud_pack_reads() -> norn_cell_do::reads::DeclaredReads {
        let cloud_set = format!(
            "[{},{},{},{}]",
            include_str!("../../../registry/packs/cloud/artifacts/cloud.Organization.entity.json"),
            include_str!("../../../registry/packs/cloud/artifacts/cloud.CellInstance.entity.json"),
            include_str!("../../../registry/packs/cloud/artifacts/cloud.ApiKey.entity.json"),
            include_str!("../../../registry/packs/cloud/artifacts/cloud.access.policy.json"),
        );
        norn_cell_do::reads::compile_set(&cloud_set)
            .expect("cloud pack declared norn.read rules must compile")
    }

    fn cell_zero_harness() -> (SigningKey, CellScope, Arc<CallerSlot>, TokenPrincipals) {
        let signer = test_signing_key();
        let jwks = test_jwks(&signer);
        let scope = cell_zero_scope();
        let slot = Arc::new(CallerSlot::default());
        let principals = TokenPrincipals::with_roles(
            TEST_ISSUER,
            &jwks,
            HostProfile::CellZero.role_table(),
            scope.clone(),
            Arc::clone(&slot),
            TEST_NOW,
        )
        .expect("cell zero token principals");
        (signer, scope, slot, principals)
    }

    #[test]
    fn cell_zero_authorizes_cloud_reconciler_and_cloud_roles_over_cloud_pack_reads() {
        let (signer, scope, slot, principals) = cell_zero_harness();
        let grants = HostProfile::CellZero.grant_table();
        let provisioners = Provisioners::new(grants, Arc::clone(&slot));
        let declared_reads = cloud_pack_reads();
        for object_type in CLOUD_TYPES {
            assert!(declared_reads.governs(object_type));
        }

        // Verified cloud.reconciler service principal: authorized under CellZero grants
        // and the cloud pack's declared norn.read rules, NOT under DEMO_GRANTS.
        let reconciler_auth = format!(
            "Bearer {}",
            sign_token(
                &signer,
                "reconciler-1",
                "service",
                CELL_ZERO_ORG,
                "cloud.reconciler",
                "api_key",
            )
        );
        let subject = principals
            .resolve(Some(&reconciler_auth), TEST_NOW)
            .expect("verified cloud.reconciler must resolve");
        assert_eq!(subject, "service:reconciler-1");
        let caller = slot.current().expect("reconciler caller recorded");
        assert_eq!(caller.roles, vec!["cloud.reconciler".to_owned()]);
        assert_eq!(caller.actor_kind, "service");
        assert_eq!(caller.role_table, CELL_ZERO_ROLES.version);
        assert_eq!(
            grants.capabilities(&caller.roles),
            vec![ReadCapability::Population, ReadCapability::Values]
        );
        assert!(DEMO_GRANTS.capabilities(&caller.roles).is_empty());
        for object_type in CLOUD_TYPES {
            for capability in [ReadCapability::Population, ReadCapability::Values] {
                let access = collection_access(&scope, &caller.subject_id, capability, object_type);
                assert!(declared_reads.permits_request(&caller, &access));
            }
        }
        assert!(
            provisioners
                .authorize(&AccessRequest {
                    scope: &scope,
                    actor: Some(&subject),
                    operation: Operation::ProvisionCell,
                })
                .is_err()
        );
        principals.end_request();

        // Remaining declared cloud roles: viewer, operator (service), admin (human user).
        for (sub, kind, role, amr, expect_admin) in [
            ("viewer-1", "user", "cloud.viewer", "password", false),
            ("operator-1", "service", "cloud.operator", "api_key", false),
            ("admin-1", "user", "cloud.admin", "password", true),
        ] {
            let auth = format!(
                "Bearer {}",
                sign_token(&signer, sub, kind, CELL_ZERO_ORG, role, amr)
            );
            let resolved = principals
                .resolve(Some(&auth), TEST_NOW)
                .unwrap_or_else(|| panic!("{role} must resolve"));
            let caller = slot.current().expect("cloud caller recorded");
            assert_eq!(caller.roles, vec![role.to_owned()]);
            assert_eq!(grants.writes_definitions(&caller.roles), expect_admin);
            assert_eq!(grants.provisions(&caller.roles), expect_admin);
            assert_eq!(
                grants
                    .capabilities(&caller.roles)
                    .contains(&ReadCapability::Sources),
                expect_admin
            );
            for object_type in CLOUD_TYPES {
                let access = collection_access(
                    &scope,
                    &caller.subject_id,
                    ReadCapability::Values,
                    object_type,
                );
                assert!(declared_reads.permits_request(&caller, &access));
            }
            let provision = provisioners.authorize(&AccessRequest {
                scope: &scope,
                actor: Some(&resolved),
                operation: Operation::ProvisionCell,
            });
            assert_eq!(provision.is_ok(), expect_admin);
            principals.end_request();
        }
    }

    #[test]
    fn cell_zero_rejects_unauthenticated_non_cloud_and_foreign_principals() {
        let (signer, scope, slot, principals) = cell_zero_harness();
        let grants = HostProfile::CellZero.grant_table();
        let provisioners = Provisioners::new(grants, Arc::clone(&slot));
        let declared_reads = cloud_pack_reads();

        // Unauthenticated caller fails closed.
        assert!(principals.resolve(None, TEST_NOW).is_none());
        assert!(slot.current().is_none());
        assert!(
            provisioners
                .authorize(&AccessRequest {
                    scope: &scope,
                    actor: None,
                    operation: Operation::ProvisionCell,
                })
                .is_err()
        );

        // Non-cloud Studio principals, service cloud.admin, and foreign-org tokens fail closed.
        for (label, kind, org, role, amr) in [
            ("studio owner", "user", CELL_ZERO_ORG, "owner", "password"),
            ("studio admin", "user", CELL_ZERO_ORG, "admin", "password"),
            ("studio member", "user", CELL_ZERO_ORG, "member", "password"),
            ("studio viewer", "user", CELL_ZERO_ORG, "viewer", "password"),
            (
                "service cloud.admin",
                "service",
                CELL_ZERO_ORG,
                "cloud.admin",
                "api_key",
            ),
            (
                "foreign org reconciler",
                "service",
                "org_other",
                "cloud.reconciler",
                "api_key",
            ),
        ] {
            let auth = format!("Bearer {}", sign_token(&signer, "u1", kind, org, role, amr));
            assert!(
                principals.resolve(Some(&auth), TEST_NOW).is_none(),
                "{label} must be refused by CellZero"
            );
            assert!(slot.current().is_none());
            principals.end_request();
        }

        // Even if a non-cloud caller reached the grant table or declared read PDP, both fail closed.
        let studio_owner = Caller {
            subject_id: "user:outsider".to_owned(),
            roles: vec!["owner".to_owned()],
            actor_kind: "user",
            role_table: STUDIO_ROLES.version,
            accountable_person: None,
        };
        assert!(grants.capabilities(&studio_owner.roles).is_empty());
        assert!(!grants.writes_definitions(&studio_owner.roles));
        assert!(!grants.provisions(&studio_owner.roles));
        for object_type in CLOUD_TYPES {
            let access = collection_access(
                &scope,
                &studio_owner.subject_id,
                ReadCapability::Population,
                object_type,
            );
            assert!(!declared_reads.permits_request(&studio_owner, &access));
        }
    }

    #[test]
    fn cell_zero_issuer_keys_retain_cloud_roles_across_jwks_refresh() {
        let signer = test_signing_key();
        let jwks = test_jwks(&signer);
        let scope = cell_zero_scope();
        let reconciler_jwt = sign_token(
            &signer,
            "reconciler-1",
            "service",
            CELL_ZERO_ORG,
            "cloud.reconciler",
            "api_key",
        );
        let studio_jwt = sign_token(&signer, "u1", "user", CELL_ZERO_ORG, "owner", "password");
        let keys = IssuerKeys::with_roles(
            TEST_ISSUER,
            &jwks,
            HostProfile::CellZero.role_table(),
            TEST_NOW,
        )
        .expect("cell zero issuer keys");
        assert!(keys.principal(&reconciler_jwt, &scope, TEST_NOW).is_some());
        assert!(keys.principal(&studio_jwt, &scope, TEST_NOW).is_none());
        let later = TEST_NOW.saturating_add(60);
        keys.replace_jwks(&jwks, later).expect("jwks refresh");
        assert!(keys.principal(&reconciler_jwt, &scope, later).is_some());
        assert!(keys.principal(&studio_jwt, &scope, later).is_none());
    }

    #[test]
    fn engine_transport_refuses_cleartext_tokens_off_the_machine() {
        let ok =
            |endpoint: &str, flag: Option<&str>| check_engine_transport(endpoint, flag).is_ok();
        assert!(ok("https://default:t@10.0.0.2:6420", None));
        assert!(!ok("wss://default:t@lb.rivet.internal:6420", None));
        assert!(ok("http://default:t@127.0.0.1:6420", None));
        assert!(ok("http://default:t@[::1]:6420", None));
        assert!(ok("http://default:t@localhost:6420", None));
        assert!(ok("http://default:t@lb:6420", Some(PLAINTEXT_SINGLE_HOST)));
        assert!(!ok("http://default:t@10.0.0.2:6420", None));
        assert!(!ok("http://default:t@lb:6420", None));
        assert!(!ok("http://default:t@10.0.0.2:6420", Some("1")));
        assert!(!ok("ftp://default:t@10.0.0.2", None));
        assert!(!ok("not a url", None));
        let refused = check_engine_transport("http://default:secret-token@10.0.0.2:6420", None);
        assert!(refused.is_err_and(|message| !message.contains("secret-token")));
    }

    /// The version `Cargo.lock` locks `name` at.
    fn locked(name: &str) -> String {
        let lock = include_str!("../Cargo.lock");
        let entry = format!("name = \"{name}\"\n");
        let (_, rest) = lock
            .split_once(&entry)
            .unwrap_or_else(|| panic!("{name} is not in Cargo.lock"));
        rest.strip_prefix("version = \"")
            .and_then(|v| v.split('"').next())
            .unwrap_or_else(|| panic!("{name} has no version in Cargo.lock"))
            .to_owned()
    }

    /// A `RivetKit` change in `Cargo.lock` fails here until
    /// `RIVETKIT_VERSION` and `RIVETKIT_CHANNEL` name it, and the channel
    /// admits a new entry only at a storage version above the last one's:
    /// the `RivetKit` bump forces a storage version bump.
    #[test]
    fn rivetkit_pin_matches_the_lock_and_the_storage_version() {
        for name in ["rivetkit", "rivetkit-core"] {
            assert_eq!(
                locked(name),
                RIVETKIT_VERSION,
                "{name} changed in Cargo.lock: bump STORAGE_VERSION, append a RIVETKIT_CHANNEL entry at it, and update RIVETKIT_VERSION (docs/platform/engine-upgrades.md)"
            );
        }
        let manifest = include_str!("../Cargo.toml");
        assert!(
            manifest.contains(&format!("rivetkit = {{ version = \"={RIVETKIT_VERSION}\"")),
            "Cargo.toml must pin rivetkit at ={RIVETKIT_VERSION}"
        );
        let last = RIVETKIT_CHANNEL
            .last()
            .expect("the channel lists this release");
        assert_eq!(
            last.rivetkit, RIVETKIT_VERSION,
            "the last channel entry is this release"
        );
        assert!(
            last.from_storage <= STORAGE_VERSION,
            "the channel names storage version {} that this engine does not write ({STORAGE_VERSION})",
            last.from_storage
        );
        for pair in RIVETKIT_CHANNEL.windows(2) {
            assert!(
                pair[0].from_storage < pair[1].from_storage,
                "RivetKit {} starts at storage version {}, not above {}'s {}: a RivetKit change needs a storage version bump",
                pair[1].rivetkit,
                pair[1].from_storage,
                pair[0].rivetkit,
                pair[0].from_storage
            );
            assert_ne!(
                pair[0].rivetkit, pair[1].rivetkit,
                "a RivetKit release is listed once"
            );
        }
    }
}
