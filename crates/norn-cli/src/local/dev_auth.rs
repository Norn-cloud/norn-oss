#[cfg(test)]
pub(super) use norn_api::http_server::generate_random_hex_token;
#[cfg(not(test))]
use norn_api::http_server::generate_random_hex_token;
use norn_api::http_server::{DEV_TOKEN_ENV, PrincipalResolver};

pub(super) const IDENTITY_CONFIG_ENV: &str = "NORN_IDENTITY_CONFIG";

pub(super) fn identity_config_from_env() -> Option<std::path::PathBuf> {
    std::env::var(IDENTITY_CONFIG_ENV)
        .ok()
        .map(|raw| raw.trim().to_owned())
        .filter(|trimmed| !trimmed.is_empty())
        .map(std::path::PathBuf::from)
}

pub(super) struct DevAuth {
    token: String,
    ephemeral: bool,
}

impl DevAuth {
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
