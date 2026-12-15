//! Thin Rivet adapter over [`norn_host::gate::TokenGate`].

use std::sync::Arc;

use anyhow::Result;
use norn_api::scope::CellScope;
pub use norn_host::gate::{Admission, COLD_BACKOFF};
use norn_host::gate::{TokenGate, TokenGateConfig};

use crate::config::{HostConfig, HostProfile, ProfileAdmission};
use crate::egress::outbound_client;
use crate::jwks::{ReqwestJwksFetcher, shared_cache};
use crate::runtime_adapter::host_clock;

/// The router's token gate, backed by [`TokenGate`].
#[derive(Debug)]
pub struct Gate {
    inner: TokenGate,
}

impl Gate {
    /// Build the [`TokenGate`] pinned by `config`.
    ///
    /// # Errors
    /// The outbound HTTP client cannot be built.
    pub fn build_token_gate(config: &HostConfig) -> Result<TokenGate> {
        if config.profile_admission == ProfileAdmission::Invalid {
            return Ok(TokenGate::closed());
        }
        match (
            &config.authentication.issuer,
            &config.authentication.jwks_url,
        ) {
            (Some(issuer), Some(jwks_url)) => {
                let profile = config.profile;
                Ok(TokenGate::tokens(TokenGateConfig {
                    issuer: issuer.clone(),
                    jwks_url: jwks_url.clone(),
                    role_table: profile.role_table(),
                    admits_scope: Arc::new(move |scope| profile.admits_scope(scope)),
                    fetcher: Arc::new(ReqwestJwksFetcher::new(outbound_client()?)),
                    cache: shared_cache(),
                    clock: host_clock(),
                }))
            }
            (None, None)
                if config.profile == HostProfile::Standard && norn_cell_do::fixtures_enabled() =>
            {
                Ok(TokenGate::fixtures())
            }
            _ => Ok(TokenGate::closed()),
        }
    }

    /// The gate `config` pins.
    ///
    /// # Errors
    /// The outbound HTTP client cannot be built.
    pub fn new(config: &HostConfig) -> Result<Self> {
        Ok(Self {
            inner: Self::build_token_gate(config)?,
        })
    }

    /// Whether the request's `Authorization` header carries a host token for `scope`.
    pub async fn admit(&self, authorization: Option<&str>, scope: Option<&CellScope>) -> Admission {
        self.inner.admit(authorization, scope).await
    }
}
