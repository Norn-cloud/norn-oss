//! Portable JWKS singleflight cache and router host-token [`TokenGate`].
//!
//! Verifies host tokens for the target [`CellScope`] before the router buffers
//! request bodies, resolves an actor, or accepts a WebSocket upgrade. Outbound
//! JWKS fetches are injected via [`JwksFetcher`] and wall clock via [`Clock`].

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use async_trait::async_trait;
use norn_api::principal::RoleTable;
use norn_api::scope::CellScope;
use norn_cell_do::principal::IssuerKeys;
use tokio::sync::{Mutex, OnceCell};
use tokio::time::Instant;

use crate::runtime::Clock;

/// Cold-start JWKS failure backoff: an issuer outage is retried at most this
/// often per host process, unaffected by wall-clock steps.
pub const COLD_BACKOFF: Duration = Duration::from_secs(10);
/// Default reuse window for cached JWKS documents (60 seconds).
pub const DEFAULT_JWKS_REUSE_MS: u64 = 60_000;

/// Fetched JWKS document and its fetch timestamp in Unix milliseconds.
#[derive(Debug, Clone)]
pub struct Jwks {
    /// Source URL.
    pub url: String,
    /// Raw JWKS JSON text.
    pub text: String,
    /// When it was fetched (Unix milliseconds).
    pub at: u64,
}

/// Outbound JWKS HTTP fetcher supplied by the embedding host.
#[async_trait]
pub trait JwksFetcher: Send + Sync + 'static {
    /// Fetch the JWKS document text from `url`.
    async fn fetch_jwks_text(&self, url: &str) -> Result<String>;
}

#[derive(Clone)]
struct LastAttempt {
    url: String,
    seq: u64,
    outcome: std::result::Result<Jwks, String>,
}

/// Process-wide singleflight JWKS cache coalescing concurrent refreshes with
/// a monotonic generation counter (never wall-clock races).
pub struct JwksCache {
    last_jwks: std::sync::Mutex<Option<Jwks>>,
    last_attempt: std::sync::Mutex<Option<LastAttempt>>,
    fetch_seq: AtomicU64,
    fetch_lock: Mutex<()>,
    reuse_ms: u64,
}

impl std::fmt::Debug for JwksCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JwksCache")
            .field("reuse_ms", &self.reuse_ms)
            .finish_non_exhaustive()
    }
}

impl Default for JwksCache {
    fn default() -> Self {
        Self::new(DEFAULT_JWKS_REUSE_MS)
    }
}

impl JwksCache {
    /// Construct a cache reusing a fetched JWKS document for `reuse_ms` milliseconds.
    #[must_use]
    pub const fn new(reuse_ms: u64) -> Self {
        Self {
            last_jwks: std::sync::Mutex::new(None),
            last_attempt: std::sync::Mutex::new(None),
            fetch_seq: AtomicU64::new(0),
            fetch_lock: Mutex::const_new(()),
            reuse_ms,
        }
    }

    fn last_jwks(&self) -> Result<Option<Jwks>> {
        Ok(self
            .last_jwks
            .lock()
            .map_err(|_poisoned| anyhow!("the JWKS cache is poisoned"))?
            .clone())
    }

    fn last_attempt(&self) -> Result<Option<LastAttempt>> {
        Ok(self
            .last_attempt
            .lock()
            .map_err(|_poisoned| anyhow!("the JWKS attempt cache is poisoned"))?
            .clone())
    }

    fn cached_jwks(&self, url: &str, now_ms: u64) -> Result<Option<Jwks>> {
        Ok(self.last_jwks()?.filter(|entry| {
            entry.url == url
                && now_ms
                    .checked_sub(entry.at)
                    .is_some_and(|age| age < self.reuse_ms)
        }))
    }

    fn cached_attempt_after(&self, url: &str, ticket: u64) -> Result<Option<Result<Jwks>>> {
        Ok(self
            .last_attempt()?
            .filter(|entry| entry.url == url && entry.seq > ticket)
            .map(|entry| entry.outcome.map_err(anyhow::Error::msg)))
    }

    /// Fetch or reuse the JWKS document at `url` using `fetcher` and `clock`.
    pub async fn fetch(
        &self,
        fetcher: &dyn JwksFetcher,
        url: String,
        reuse: bool,
        clock: &Clock,
    ) -> Result<Jwks> {
        if reuse && let Some(last) = self.cached_jwks(&url, clock())? {
            return Ok(last);
        }
        let ticket = self.fetch_seq.load(Ordering::Acquire);
        let _singleflight = self.fetch_lock.lock().await;
        if reuse && let Some(last) = self.cached_jwks(&url, clock())? {
            return Ok(last);
        }
        if let Some(outcome) = self.cached_attempt_after(&url, ticket)? {
            return outcome;
        }
        let seq = self
            .fetch_seq
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        let outcome = fetcher.fetch_jwks_text(&url).await.map(|text| Jwks {
            url: url.clone(),
            text,
            at: clock(),
        });
        let recorded = match &outcome {
            Ok(doc) => {
                *self
                    .last_jwks
                    .lock()
                    .map_err(|_poisoned| anyhow!("the JWKS cache is poisoned"))? =
                    Some(doc.clone());
                Ok(doc.clone())
            }
            Err(error) => Err(format!("{error:#}")),
        };
        *self
            .last_attempt
            .lock()
            .map_err(|_poisoned| anyhow!("the JWKS attempt cache is poisoned"))? =
            Some(LastAttempt {
                url,
                seq,
                outcome: recorded,
            });
        outcome
    }
}

/// Gate decision for one incoming request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// Token verified for the scope (or fixture mode active): route it.
    Admit,
    /// Missing or invalid token for the scope.
    Deny,
    /// Issuer keys cannot be fetched or host profile is closed.
    Unavailable,
}

/// Configuration for token-verified mode in [`TokenGate`].
pub struct TokenGateConfig {
    /// Expected JWT issuer (`NORN_HOST_ISSUER`).
    pub issuer: String,
    /// Pinned JWKS URL (`NORN_HOST_JWKS_URL`).
    pub jwks_url: String,
    /// Role table for the host profile.
    pub role_table: &'static RoleTable,
    /// Scope admission predicate for the host profile.
    pub admits_scope: Arc<dyn Fn(&CellScope) -> bool + Send + Sync>,
    /// Outbound JWKS fetcher.
    pub fetcher: Arc<dyn JwksFetcher>,
    /// Shared singleflight JWKS cache.
    pub cache: Arc<JwksCache>,
    /// Wall clock in Unix milliseconds.
    pub clock: Clock,
}

struct Tokens {
    jwks_url: String,
    issuer: String,
    role_table: &'static RoleTable,
    admits_scope: Arc<dyn Fn(&CellScope) -> bool + Send + Sync>,
    fetcher: Arc<dyn JwksFetcher>,
    cache: Arc<JwksCache>,
    clock: Clock,
    keys: OnceCell<IssuerKeys>,
    cold_backoff: Mutex<Option<Instant>>,
}

enum Mode {
    Tokens(Box<Tokens>),
    Fixtures,
    Closed,
}

/// Router-side host-token admission gate.
pub struct TokenGate {
    mode: Mode,
}

impl std::fmt::Debug for TokenGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mode = match &self.mode {
            Mode::Tokens(_) => "tokens",
            Mode::Fixtures => "fixtures",
            Mode::Closed => "closed",
        };
        f.debug_struct("TokenGate").field("mode", &mode).finish()
    }
}

impl TokenGate {
    /// Construct a token-verifying gate.
    #[must_use]
    pub fn tokens(config: TokenGateConfig) -> Self {
        Self {
            mode: Mode::Tokens(Box::new(Tokens {
                jwks_url: config.jwks_url,
                issuer: config.issuer,
                role_table: config.role_table,
                admits_scope: config.admits_scope,
                fetcher: config.fetcher,
                cache: config.cache,
                clock: config.clock,
                keys: OnceCell::new(),
                cold_backoff: Mutex::new(None),
            })),
        }
    }

    /// Construct a fixtures-mode gate (admits all requests so the cell's fixture principals decide).
    #[must_use]
    pub const fn fixtures() -> Self {
        Self {
            mode: Mode::Fixtures,
        }
    }

    /// Construct a closed gate (refuses every request as [`Admission::Unavailable`]).
    #[must_use]
    pub const fn closed() -> Self {
        Self { mode: Mode::Closed }
    }

    /// Admit or refuse one request carrying `authorization` for `scope`.
    pub async fn admit(&self, authorization: Option<&str>, scope: Option<&CellScope>) -> Admission {
        let tokens = match &self.mode {
            Mode::Fixtures => return Admission::Admit,
            Mode::Closed => {
                tracing::debug!(
                    "the gate denied a request (no issuer configured or invalid host profile)"
                );
                return Admission::Unavailable;
            }
            Mode::Tokens(tokens) => &**tokens,
        };
        let (Some(token), Some(scope)) = (
            authorization.and_then(|value| value.strip_prefix("Bearer ")),
            scope,
        ) else {
            return Admission::Deny;
        };
        if !(tokens.admits_scope)(scope) {
            return Admission::Deny;
        }
        let Some(keys) = cold_keys(tokens).await else {
            return Admission::Unavailable;
        };
        let now_secs = || (tokens.clock)() / 1000;
        if keys.refresh_due_with(now_secs) {
            refresh(keys, tokens).await;
        }
        if keys.principal_with(token, scope, now_secs).is_some() {
            return Admission::Admit;
        }
        if keys.take_unknown_kid_with(now_secs)
            && refresh(keys, tokens).await
            && keys.principal_with(token, scope, now_secs).is_some()
        {
            return Admission::Admit;
        }
        Admission::Deny
    }
}

async fn cold_keys(tokens: &Tokens) -> Option<&IssuerKeys> {
    if let Some(keys) = tokens.keys.get() {
        return Some(keys);
    }
    let mut backoff = tokens.cold_backoff.lock().await;
    if let Some(keys) = tokens.keys.get() {
        return Some(keys);
    }
    if let Some(failed_at) = *backoff
        && failed_at.elapsed() < COLD_BACKOFF
    {
        return None;
    }
    let fetched = match Box::pin(tokens.cache.fetch(
        tokens.fetcher.as_ref(),
        tokens.jwks_url.clone(),
        true,
        &tokens.clock,
    ))
    .await
    {
        Ok(jwks) => jwks,
        Err(error) => {
            *backoff = Some(Instant::now());
            tracing::error!(
                error = %format!("{error:#}"),
                "the gate could not fetch JWKS at cold start"
            );
            return None;
        }
    };
    let new_keys = match IssuerKeys::with_roles(
        &tokens.issuer,
        &fetched.text,
        tokens.role_table,
        fetched.at / 1000,
    )
    .map_err(|refused| anyhow!(refused.message))
    .context("the issuer's JWKS is unusable")
    {
        Ok(keys) => keys,
        Err(error) => {
            *backoff = Some(Instant::now());
            tracing::error!(error = %format!("{error:#}"), "the gate has no issuer keys");
            return None;
        }
    };
    let _installed = tokens.keys.set(new_keys);
    *backoff = None;
    tokens.keys.get()
}

async fn refresh(keys: &IssuerKeys, tokens: &Tokens) -> bool {
    let now_secs = || (tokens.clock)() / 1000;
    match Box::pin(tokens.cache.fetch(
        tokens.fetcher.as_ref(),
        tokens.jwks_url.clone(),
        false,
        &tokens.clock,
    ))
    .await
    {
        Ok(jwks) => match keys.replace_jwks_at(&jwks.text, jwks.at / 1000, now_secs) {
            Ok(()) => true,
            Err(refused) => {
                tracing::error!(error = %refused.message, "the refetched JWKS is unusable");
                false
            }
        },
        Err(error) => {
            tracing::error!(error = %format!("{error:#}"), "JWKS refresh failed");
            false
        }
    }
}
