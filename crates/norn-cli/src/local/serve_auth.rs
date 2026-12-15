//! Thin `norn serve` auth wrapper over [`norn_api::http_server`].

#[cfg(test)]
pub(super) use norn_api::http_server::read_token_file;
pub(super) use norn_api::http_server::{
    HOST_AUDIENCE, JwksVerifier as HostTokens, PrincipalResolver, StaticToken,
};

/// Authentication configuration for `norn serve`.
pub(super) struct ServeAuth {
    pub(super) token: Option<StaticToken>,
    pub(super) host: Option<HostTokens>,
}

impl ServeAuth {
    pub(super) fn into_resolver(self) -> Result<PrincipalResolver, String> {
        PrincipalResolver::serve(self.token, self.host)
    }
}

/// Validate that `--jwks-url` and `--issuer` appear together and at least one
/// auth mechanism is configured.
pub(super) fn check_auth_config(
    has_token: bool,
    jwks_url: Option<&str>,
    issuer: Option<&str>,
) -> Result<(), String> {
    if jwks_url.is_some() != issuer.is_some() {
        return Err("--jwks-url and --issuer must be supplied together".to_owned());
    }
    if !has_token && jwks_url.is_none() {
        return Err("configure --token-file and/or --jwks-url with --issuer".to_owned());
    }
    Ok(())
}
