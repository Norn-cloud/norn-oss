#![doc = " Thin dev-auth wrapper over [`norn_api::http_server`]."]

#[cfg(test)]
pub(super) use norn_api::http_server::generate_random_hex_token;
#[cfg(not(test))]
use norn_api::http_server::generate_random_hex_token;
use norn_api::http_server::{DEV_TOKEN_ENV, PrincipalResolver};

#[doc = " Local dev session authentication state."]
pub(super) struct DevAuth {
    token: String,
    ephemeral: bool,
}

impl DevAuth {
    #[doc = " Load `NORN_DEV_TOKEN` or generate a cryptographically random ephemeral token."]
    pub(super) fn from_env_or_generate() -> Result<Self, String> {
        match std::env::var(DEV_TOKEN_ENV) {
            Ok(token) if !token.trim().is_empty() => Ok(Self {
                token,
                ephemeral: false,
            }),
            _ => Ok(Self {
                token: generate_random_hex_token()?,
                ephemeral: true,
            }),
        }
    }

    #[cfg(test)]
    pub(super) const fn with_token(token: String) -> Self {
        Self {
            token,
            ephemeral: false,
        }
    }

    pub(super) fn token(&self) -> &str {
        &self.token
    }

    pub(super) const fn is_ephemeral(&self) -> bool {
        self.ephemeral
    }

    pub(super) fn into_resolver(self) -> PrincipalResolver {
        PrincipalResolver::dev(self.token)
    }

    #[cfg(test)]
    pub(super) fn to_resolver(&self) -> PrincipalResolver {
        PrincipalResolver::dev(self.token.clone())
    }
}
