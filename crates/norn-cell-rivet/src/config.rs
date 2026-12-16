#![doc = " `RivetKit` release-channel pin verified by `norn-gate rivetkit-channel` and"]
#![doc = " hardened host authentication and concurrency budgets."]

use std::path::PathBuf;

use norn_api::http_server::{HOST_AUDIENCE, JwksVerifier, PrincipalResolver, StaticToken};
use norn_api::scope::CellScope;

#[doc = " The `RivetKit` crate version pinned by this host."]
pub const RIVETKIT_VERSION: &str = "3.1.1";

#[doc = " Default global HTTP ingress request-body byte budget across all actors on"]
#[doc = " one runner process (64 MiB), preventing per-cell queue OOM amplification."]
pub const DEFAULT_GLOBAL_INGRESS_BYTES: usize = 64 * 1024 * 1024;

#[doc = " Maximum concurrent blocking cell executions across the runner (aligned with"]
#[doc = " `sqlite-embedded`'s 256-thread worker pool)."]
pub const MAX_CONCURRENT_CELL_OPS: usize = 256;

#[doc = " Maximum pending queued requests per actor slot."]
pub const MAX_PENDING_PER_ACTOR: usize = 64;

#[doc = " One `RivetKit` release of the release channel."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RivetkitRelease {
    #[doc = " The `RivetKit` version."]
    pub rivetkit: &'static str,
    #[doc = " The first Norn storage version written under it."]
    pub from_storage: u32,
}

#[doc = " The allowed-upgrade list, oldest first."]
pub const RIVETKIT_CHANNEL: &[RivetkitRelease] = &[RivetkitRelease {
    rivetkit: "3.1.1",
    from_storage: 4,
}];

#[doc = " Hardened authentication configuration for the Rivet runner."]
#[doc = ""]
#[doc = " Enforces fail-closed startup on malformed OIDC/JWKS/token settings, pins"]
#[doc = " JWT environment claims (`norn.env`) by default, and requires explicit"]
#[doc = " `(org, env)` scope binding for static bearer token files unless an explicit"]
#[doc = " dev/test override is enabled."]
#[derive(Debug, Clone)]
pub struct RivetAuthConfig {
    #[doc = " OIDC issuer URL (`NORN_OIDC_ISSUER`)."]
    pub oidc_issuer: Option<String>,
    #[doc = " Explicit JWKS URL (`NORN_JWKS_URL`, paired with `jwt_issuer`)."]
    pub jwks_url: Option<String>,
    #[doc = " Explicit JWT issuer (`NORN_JWT_ISSUER`, paired with `jwks_url`)."]
    pub jwt_issuer: Option<String>,
    #[doc = " Expected JWT audience (`NORN_JWT_AUDIENCE`, defaults to `norn-cell`)."]
    pub jwt_audience: String,
    #[doc = " Require `norn.env` claim matching the cell's environment (default `true`)."]
    pub require_environment_scope: bool,
    #[doc = " Legacy static bearer token file (`NORN_TOKEN_FILE`)."]
    pub token_file: Option<PathBuf>,
    #[doc = " Required `(org, env)` scope for `token_file` (`NORN_TOKEN_SCOPE=<org>/<env>`)."]
    pub token_scope: Option<CellScope>,
    #[doc = " Explicit dev/test opt-in allowing an unscoped `NORN_TOKEN_FILE` (default `false`)."]
    pub allow_unscoped_static_token: bool,
    #[doc = " Explicit local dev/test shared secret (`NORN_DEV_TOKEN`)."]
    pub dev_token: Option<String>,
}

impl Default for RivetAuthConfig {
    fn default() -> Self {
        Self {
            oidc_issuer: None,
            jwks_url: None,
            jwt_issuer: None,
            jwt_audience: HOST_AUDIENCE.to_owned(),
            require_environment_scope: true,
            token_file: None,
            token_scope: None,
            allow_unscoped_static_token: false,
            dev_token: None,
        }
    }
}

impl RivetAuthConfig {
    #[doc = " Read authentication configuration using a caller-supplied environment lookup."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns an error if `NORN_TOKEN_SCOPE` is malformed."]
    pub fn from_lookup<F>(mut lookup: F) -> Result<Self, String>
    where
        F: FnMut(&str) -> Option<String>,
    {
        let mut env_opt = |key: &str| {
            lookup(key)
                .map(|val| val.trim().to_owned())
                .filter(|val| !val.is_empty())
        };
        let token_scope = env_opt("NORN_TOKEN_SCOPE")
            .map(|raw| parse_scope_pair(&raw))
            .transpose()?;
        let oidc_issuer = env_opt("NORN_OIDC_ISSUER");
        let jwks_url = env_opt("NORN_JWKS_URL");
        let jwt_issuer = env_opt("NORN_JWT_ISSUER");
        let jwt_audience = env_opt("NORN_JWT_AUDIENCE").unwrap_or_else(|| HOST_AUDIENCE.to_owned());
        let require_environment_scope = !env_opt("NORN_ALLOW_UNSCOPED_ENV_JWT")
            .is_some_and(|val| matches!(val.as_str(), "1" | "true" | "TRUE" | "yes"));
        let token_file = env_opt("NORN_TOKEN_FILE").map(PathBuf::from);
        let allow_unscoped_static_token = env_opt("NORN_ALLOW_UNSCOPED_STATIC_TOKEN")
            .is_some_and(|val| matches!(val.as_str(), "1" | "true" | "TRUE" | "yes"));
        let dev_token = env_opt("NORN_DEV_TOKEN");
        Ok(Self {
            oidc_issuer,
            jwks_url,
            jwt_issuer,
            jwt_audience,
            require_environment_scope,
            token_file,
            token_scope,
            allow_unscoped_static_token,
            dev_token,
        })
    }

    #[doc = " Build a hardened [`PrincipalResolver`] from this configuration."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Fails closed if OIDC/JWKS settings are partial or invalid, or if a"]
    #[doc = " configured static token file is unscoped (without explicit opt-in) or"]
    #[doc = " unreadable."]
    pub fn build_resolver(&self) -> Result<PrincipalResolver, String> {
        let jwks = if let Some(oidc_issuer) = &self.oidc_issuer {
            let verifier =
                JwksVerifier::from_oidc_issuer(oidc_issuer.clone(), self.jwt_audience.clone())?;
            Some(if self.require_environment_scope {
                verifier.with_environment_scope()
            } else {
                verifier
            })
        } else {
            match (&self.jwks_url, &self.jwt_issuer) {
                (Some(url), Some(issuer)) => {
                    let verifier =
                        JwksVerifier::new(url.clone(), issuer.clone(), self.jwt_audience.clone())?;
                    Some(if self.require_environment_scope {
                        verifier.with_environment_scope()
                    } else {
                        verifier
                    })
                }
                (Some(_), None) | (None, Some(_)) => {
                    return Err(
                        "NORN_JWKS_URL and NORN_JWT_ISSUER must both be configured together"
                            .to_owned(),
                    );
                }
                (None, None) => None,
            }
        };

        let static_token = match &self.token_file {
            Some(path) => match &self.token_scope {
                Some(scope) => Some(StaticToken::load_scoped(path, scope.clone())?),
                None if self.allow_unscoped_static_token => Some(StaticToken::load(path)?),
                None => {
                    return Err(
                        "NORN_TOKEN_FILE requires NORN_TOKEN_SCOPE=<org>/<env> in multi-tenant mode (set NORN_ALLOW_UNSCOPED_STATIC_TOKEN=1 only for local dev/test)"
                            .to_owned(),
                    );
                }
            },
            None => None,
        };

        if static_token.is_some() && jwks.is_none() {
            tracing::warn!(
                "NORN_TOKEN_FILE is deprecated legacy service auth (non-approving); migrate to NORN_OIDC_ISSUER or NORN_JWKS_URL"
            );
        }

        Ok(PrincipalResolver {
            dev_token: self.dev_token.clone(),
            static_token,
            jwks,
        })
    }
}

#[doc = " Parse an explicit `<org>/<env>` scope string and validate it against"]
#[doc = " [`CellScope::admit`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns an error if the format is invalid or fails scope admission."]
pub fn parse_scope_pair(raw: &str) -> Result<CellScope, String> {
    let (org_id, environment_id) = raw
        .split_once('/')
        .filter(|(org, env)| !org.is_empty() && !env.is_empty() && !env.contains('/'))
        .ok_or_else(|| format!("invalid scope `{raw}`: expected `<orgId>/<environmentId>`"))?;
    let scope = CellScope {
        org_id: org_id.to_owned(),
        environment_id: environment_id.to_owned(),
    };
    scope
        .admit(Some(&scope.org_id), Some(&scope.environment_id))
        .map_err(|refusal| format!("invalid scope `{raw}`: {}", refusal.explanation))?;
    Ok(scope)
}
