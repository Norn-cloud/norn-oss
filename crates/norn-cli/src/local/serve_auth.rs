pub(super) use norn_api::http_server::{
    HOST_AUDIENCE, JwksVerifier as HostTokens, PrincipalResolver, StaticToken,
};
#[cfg(test)]
pub(super) use norn_api::http_server::{read_scoped_token_file, read_token_file};

pub(super) struct ServeAuth {
    pub(super) token: Option<StaticToken>,
    pub(super) host: Option<HostTokens>,
}

impl ServeAuth {
    pub(super) fn into_resolver(self) -> Result<PrincipalResolver, String> {
        PrincipalResolver::serve(self.token, self.host)
    }
}

pub(super) fn check_auth_config(
    has_token: bool,
    jwks_url: Option<&str>,
    issuer: Option<&str>,
    oidc_issuer: Option<&str>,
) -> Result<(), String> {
    if oidc_issuer.is_some() && (jwks_url.is_some() || issuer.is_some()) {
        return Err("--oidc-issuer cannot be combined with --jwks-url or --issuer".to_owned());
    }
    if jwks_url.is_some() != issuer.is_some() {
        return Err("--jwks-url and --issuer must be supplied together".to_owned());
    }
    if !has_token && jwks_url.is_none() && oidc_issuer.is_none() {
        return Err(
            "configure --oidc-issuer, --jwks-url with --issuer, or legacy --token-file".to_owned(),
        );
    }
    Ok(())
}
