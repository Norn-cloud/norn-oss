use std::path::PathBuf;

use norn_api::http_server::{HOST_AUDIENCE, JwksVerifier, PrincipalResolver, StaticToken};
use norn_api::scope::CellScope;

#[doc = "`pub const RIVETKIT_VERSION: &str`"]
pub const RIVETKIT_VERSION: &str = "3.1.6";

#[doc = "`pub const RIVETKIT_FORMAT: u32`"]
pub const RIVETKIT_FORMAT: u32 = 2;

#[doc = "`pub const DEFAULT_GLOBAL_INGRESS_BYTES: usize`"]
pub const DEFAULT_GLOBAL_INGRESS_BYTES: usize = 64 * 1024 * 1024;

#[doc = "`pub const MAX_CONCURRENT_CELL_OPS: usize`"]
pub const MAX_CONCURRENT_CELL_OPS: usize = 256;

#[doc = "`pub const MAX_PENDING_PER_ACTOR: usize`"]
pub const MAX_PENDING_PER_ACTOR: usize = 112;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc = "`pub struct RivetkitRelease`"]
pub struct RivetkitRelease {
    #[doc = "`pub rivetkit: &'static str`"]
    pub rivetkit: &'static str,
    #[doc = "`pub format: u32`"]
    pub format: u32,
}

#[doc = "`pub const RIVETKIT_CHANNEL: &[RivetkitRelease]`"]
pub const RIVETKIT_CHANNEL: &[RivetkitRelease] = &[
    RivetkitRelease {
        rivetkit: "3.1.1",
        format: 1,
    },
    RivetkitRelease {
        rivetkit: "3.1.6",
        format: 2,
    },
];

#[derive(Debug, Clone)]
#[doc = "`pub struct RivetAuthConfig`"]
pub struct RivetAuthConfig {
    #[doc = "`pub oidc_issuer: Option<String>`"]
    pub oidc_issuer: Option<String>,
    #[doc = "`pub jwks_url: Option<String>`"]
    pub jwks_url: Option<String>,
    #[doc = "`pub jwt_issuer: Option<String>`"]
    pub jwt_issuer: Option<String>,
    #[doc = "`pub jwt_audience: String`"]
    pub jwt_audience: String,
    #[doc = "`pub require_environment_scope: bool`"]
    pub require_environment_scope: bool,
    #[doc = "`pub token_file: Option<PathBuf>`"]
    pub token_file: Option<PathBuf>,
    #[doc = "`pub token_scope: Option<CellScope>`"]
    pub token_scope: Option<CellScope>,
    #[doc = "`pub allow_unscoped_static_token: bool`"]
    pub allow_unscoped_static_token: bool,
    #[doc = "`pub dev_token: Option<String>`"]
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
    #[doc = "`pub fn from_lookup<F>(mut lookup: F) -> Result<Self, String>`\n\n# Errors\n\n`Result<Self, String>`"]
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

    #[doc = "`pub fn build_resolver(&self) -> Result<PrincipalResolver, String>`\n\n# Errors\n\n`Result<PrincipalResolver, String>`"]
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

        if static_token.is_some() {
            let notice = if jwks.is_none() {
                "NORN_TOKEN_FILE is deprecated legacy service auth (non-approving); migrate to NORN_OIDC_ISSUER or NORN_JWKS_URL"
            } else {
                "this cell accepts signed sign-ins and the shared token. Remove NORN_TOKEN_FILE once no script uses that token"
            };
            tracing::warn!("{notice}");
        }

        Ok(PrincipalResolver {
            dev_token: self.dev_token.clone(),
            static_token,
            jwks,
        })
    }
}

#[doc = "`pub fn parse_scope_pair(raw: &str) -> Result<CellScope, String>`\n\n# Errors\n\n`Result<CellScope, String>`"]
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
