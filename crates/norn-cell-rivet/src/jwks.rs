//! Thin Rivet `reqwest` JWKS fetcher over [`norn_host::gate::JwksCache`].

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use async_trait::async_trait;
pub(crate) use norn_host::gate::Jwks;
use norn_host::gate::{JwksCache, JwksFetcher};

use crate::actor::OPEN_RETRY_MS;
use crate::egress::read_bounded;
use crate::runtime_adapter::host_clock;

/// A hung JWKS fetch must not hold the cell.
const JWKS_TIMEOUT: Duration = Duration::from_secs(5);
/// The largest JWKS document read from the issuer, in bytes.
const MAX_JWKS_BYTES: usize = 256 * 1024;

static SHARED_CACHE: OnceLock<Arc<JwksCache>> = OnceLock::new();

pub(crate) fn shared_cache() -> Arc<JwksCache> {
    Arc::clone(SHARED_CACHE.get_or_init(|| Arc::new(JwksCache::new(OPEN_RETRY_MS))))
}

#[derive(Clone)]
pub(crate) struct ReqwestJwksFetcher {
    http: reqwest::Client,
}

impl ReqwestJwksFetcher {
    pub(crate) const fn new(http: reqwest::Client) -> Self {
        Self { http }
    }
}

#[async_trait]
impl JwksFetcher for ReqwestJwksFetcher {
    async fn fetch_jwks_text(&self, url: &str) -> Result<String> {
        let response = self
            .http
            .get(url)
            .timeout(JWKS_TIMEOUT)
            .send()
            .await
            .context("JWKS fetch failed")?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(anyhow!("JWKS fetch failed: HTTP {}", response.status()));
        }
        let bytes = read_bounded(response, MAX_JWKS_BYTES)
            .await
            .ok_or_else(|| anyhow!("JWKS read failed or exceeded {MAX_JWKS_BYTES} bytes"))?;
        String::from_utf8(bytes).context("JWKS is not UTF-8")
    }
}

pub(crate) async fn fetch_jwks(http: &reqwest::Client, url: String, reuse: bool) -> Result<Jwks> {
    let fetcher = ReqwestJwksFetcher::new(http.clone());
    shared_cache()
        .fetch(&fetcher, url, reuse, &host_clock())
        .await
}
