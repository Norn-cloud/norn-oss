//! The router's gate: the Studio-signed host token is verified for the scope
//! a request routes to before the router reads its body, looks up or creates
//! an actor, or accepts a socket upgrade. The runners are reachable from the
//! internet (the alpha's `alpha-cells` origin), so an anonymous caller must
//! not be able to make the engine create actors or make a runner buffer
//! bodies.
//!
//! The gate is the cell's own check, run early: `norn-cell-do`'s
//! [`IssuerKeys`] (the same verifier, key ages and refetch policy as each
//! cell's `TokenPrincipals`), against the pinned issuer and JWKS location,
//! with this process's shared JWKS fetch (the `jwks` module).
//! Admission here grants nothing: the cell verifies the token again and its
//! policy authorizes every read and write.
//!
//! Cold-start JWKS failure: a failed first fetch records its time (on the
//! runtime's monotonic clock, so a backward wall-clock step cannot extend
//! the window) and holds off further outbound fetches for [`COLD_BACKOFF`].
//! Admit calls inside that window return `Unavailable` without an HTTP
//! request, so an issuer outage cannot be amplified back at the JWKS URL
//! by a request burst. Concurrent cold-start callers coalesce on one shared
//! mutex: only one runs the fetch; a successful fetch clears the backoff
//! for everyone.

use std::collections::HashMap;
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant as StdInstant};

use anyhow::{Context as _, Result};
use norn_api::principal::Principal;
use norn_api::scope::CellScope;
use norn_cell_do::policy::Caller;
use norn_cell_do::principal::IssuerKeys;
use sha2::{Digest as _, Sha256};
use tokio::sync::{Mutex, OnceCell};
use tokio::time::Instant;

use crate::actor::now_ms;
use crate::config::{HostConfig, HostProfile};
use crate::egress::outbound_client;
use crate::jwks::fetch_jwks;

/// Internal one-time ticket header linking a router-verified principal to the
/// in-process cell actor without re-verifying the same `EdDSA` JWT.
pub(crate) const GATE_TICKET_HEADER: &str = "x-norn-gate-ticket";

/// Maximum age of a router-to-cell verified principal ticket.
const TICKET_TTL: Duration = Duration::from_secs(5);
/// Maximum in-flight tickets retained in the process-local ticket table.
const MAX_TICKETS: usize = 4096;

struct VerifiedTicket {
    caller: Caller,
    scope: CellScope,
    auth_sha256: [u8; 32],
    issuer: String,
    profile: HostProfile,
    expires_at: StdInstant,
}

fn ticket_store() -> &'static StdMutex<HashMap<String, VerifiedTicket>> {
    static STORE: OnceLock<StdMutex<HashMap<String, VerifiedTicket>>> = OnceLock::new();
    STORE.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn auth_digest(authorization: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(authorization.as_bytes());
    hasher.finalize().into()
}

fn caller_from_principal(principal: Principal) -> Caller {
    Caller {
        subject_id: principal.subject_id,
        roles: principal.roles,
        actor_kind: principal.actor_kind.as_str(),
        role_table: principal.role_table,
        accountable_person: principal.accountable_person,
        attributes: principal.attributes,
    }
}

fn issue_ticket(
    principal: Principal,
    scope: &CellScope,
    authorization: &str,
    issuer: &str,
    profile: HostProfile,
) -> String {
    let now = StdInstant::now();
    let id = uuid::Uuid::new_v4().to_string();
    let entry = VerifiedTicket {
        caller: caller_from_principal(principal),
        scope: scope.clone(),
        auth_sha256: auth_digest(authorization),
        issuer: issuer.to_owned(),
        profile,
        expires_at: now.checked_add(TICKET_TTL).unwrap_or(now),
    };
    let mut store = ticket_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if store.len() >= MAX_TICKETS {
        store.retain(|_, ticket| ticket.expires_at > now);
        if store.len() >= MAX_TICKETS {
            store.clear();
        }
    }
    store.insert(id.clone(), entry);
    id
}

/// Consume a one-time router-issued verification ticket if and only if its
/// scope, authorization header digest, issuer, profile, and TTL all match.
pub(crate) fn take_verified_caller(
    ticket: &str,
    scope: &CellScope,
    authorization: Option<&str>,
    config: &HostConfig,
) -> Option<Caller> {
    let authorization = authorization?;
    let issuer = config.authentication.issuer.as_deref()?;
    let entry = ticket_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(ticket)?;
    if StdInstant::now() >= entry.expires_at
        || entry.scope != *scope
        || entry.profile != config.profile
        || entry.issuer != issuer
        || entry.auth_sha256 != auth_digest(authorization)
    {
        return None;
    }
    Some(entry.caller)
}

/// Extract and consume a verified caller from request headers when outside
/// conformance mode.
pub(crate) fn take_verified_from_headers(
    headers: &http::HeaderMap,
    scope: &CellScope,
    authorization: Option<&str>,
    config: &HostConfig,
) -> Option<Caller> {
    if config.conformance {
        return None;
    }
    let ticket = headers.get(GATE_TICKET_HEADER)?.to_str().ok()?;
    take_verified_caller(ticket, scope, authorization, config)
}

/// Cold-start JWKS failure backoff: an issuer outage is retried at most
/// this often per runner, however many requests arrive. The monotonic
/// `tokio::time::Instant` the gate reads is unaffected by wall-clock
/// steps.
pub const COLD_BACKOFF: Duration = Duration::from_secs(10);

/// What the gate says about one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// The token verifies for the scope (or the build checks fixture
    /// principals in the cell): route it.
    Admit,
    /// No token, or one that does not verify for the scope.
    Deny,
    /// The issuer's keys cannot be had: nothing is routed.
    Unavailable,
}

/// The pinned issuer and its keys, fetched on first use.
struct Tokens {
    jwks_url: String,
    issuer: String,
    profile: HostProfile,
    http: reqwest::Client,
    keys: OnceCell<IssuerKeys>,
    /// When the last cold-start JWKS fetch failed, on the monotonic
    /// runtime clock. While it is within [`COLD_BACKOFF`] of now,
    /// admit short-circuits to `Unavailable` and never calls `fetch_jwks`.
    cold_backoff: Mutex<Option<Instant>>,
}

enum Mode {
    /// The pinned issuer: the cells verify its tokens.
    Tokens(Box<Tokens>),
    /// A fixtures build without an issuer (smoke or test stages only; the
    /// cell refuses any other stage): the cell's fixture principals decide.
    Fixtures,
    /// Neither: no cell opens, so nothing is routed.
    Closed,
}

/// The router's token gate.
pub struct Gate {
    mode: Mode,
}

impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mode = match &self.mode {
            Mode::Tokens(_) => "tokens",
            Mode::Fixtures => "fixtures",
            Mode::Closed => "closed",
        };
        f.debug_struct("Gate").field("mode", &mode).finish()
    }
}

impl Gate {
    /// The gate `config` pins.
    ///
    /// # Errors
    /// The outbound HTTP client cannot be built.
    pub fn new(config: &HostConfig) -> Result<Self> {
        let mode = if config.profile_admission == crate::config::ProfileAdmission::Invalid {
            Mode::Closed
        } else {
            match (
                &config.authentication.issuer,
                &config.authentication.jwks_url,
            ) {
                (Some(issuer), Some(jwks_url)) => Mode::Tokens(Box::new(Tokens {
                    jwks_url: jwks_url.clone(),
                    issuer: issuer.clone(),
                    profile: config.profile,
                    http: outbound_client()?,
                    keys: OnceCell::new(),
                    cold_backoff: Mutex::new(None),
                })),
                (None, None)
                    if config.profile == HostProfile::Standard
                        && norn_cell_do::fixtures_enabled() =>
                {
                    Mode::Fixtures
                }
                _ => Mode::Closed,
            }
        };
        Ok(Self { mode })
    }

    /// Whether the request's `Authorization` header carries a host token for
    /// `scope`. `None` is a request that names no cell scope (conformance
    /// probes, served only by fixtures builds).
    pub async fn admit(&self, authorization: Option<&str>, scope: Option<&CellScope>) -> Admission {
        self.admit_with_ticket(authorization, scope, false).await.0
    }

    /// Admit the request and, when a host token verified, mint a one-time
    /// in-process ticket bound to `(scope, authorization, issuer, profile)` so
    /// the local cell actor can skip redundant `EdDSA` signature verification.
    pub(crate) async fn admit_verified(
        &self,
        authorization: Option<&str>,
        scope: Option<&CellScope>,
    ) -> (Admission, Option<String>) {
        self.admit_with_ticket(authorization, scope, true).await
    }

    async fn admit_with_ticket(
        &self,
        authorization: Option<&str>,
        scope: Option<&CellScope>,
        mint_ticket: bool,
    ) -> (Admission, Option<String>) {
        let tokens = match &self.mode {
            Mode::Fixtures => return (Admission::Admit, None),
            Mode::Closed => {
                tracing::debug!(
                    "the gate denied a request (no issuer configured or invalid host profile)"
                );
                return (Admission::Unavailable, None);
            }
            Mode::Tokens(tokens) => &**tokens,
        };
        let (Some(raw_auth), Some(token), Some(scope)) = (
            authorization,
            authorization.and_then(|value| value.strip_prefix("Bearer ")),
            scope,
        ) else {
            tracing::debug!(
                bearer_present = authorization.is_some_and(|value| value.starts_with("Bearer ")),
                scope_named = scope.is_some(),
                "the gate denied a request (no bearer token or no scope)"
            );
            return (Admission::Deny, None);
        };
        if !tokens.profile.admits_scope(scope) {
            tracing::debug!(
                org_id = %scope.org_id,
                environment_id = %scope.environment_id,
                profile = ?tokens.profile,
                "the gate denied a request (scope not admitted by host profile)"
            );
            return (Admission::Deny, None);
        }
        let Some(keys) = cold_keys(tokens).await else {
            return (Admission::Unavailable, None);
        };
        if keys.refresh_due_with(now_secs) {
            refresh(keys, &tokens.http, &tokens.jwks_url).await;
        }
        if let Some(principal) = keys.principal_with(token, scope, now_secs) {
            let ticket = mint_ticket.then(|| {
                issue_ticket(principal, scope, raw_auth, &tokens.issuer, tokens.profile)
            });
            return (Admission::Admit, ticket);
        }
        if keys.take_unknown_kid_with(now_secs)
            && refresh(keys, &tokens.http, &tokens.jwks_url).await
            && let Some(principal) = keys.principal_with(token, scope, now_secs)
        {
            let ticket = mint_ticket.then(|| {
                issue_ticket(principal, scope, raw_auth, &tokens.issuer, tokens.profile)
            });
            return (Admission::Admit, ticket);
        }
        tracing::debug!(
            org_id = %scope.org_id,
            environment_id = %scope.environment_id,
            "the gate denied a request (token did not verify for the scope)"
        );
        (Admission::Deny, None)
    }
}

/// The pinned issuer's keys, fetching them on cold start. Coalesces
/// concurrent cold-start callers under one mutex; once the keys are in the
/// `OnceCell`, the fast path returns them without the mutex. A cold fetch
/// failure stamps `cold_backoff`; further callers inside [`COLD_BACKOFF`]
/// return `None` without an outbound request.
///
/// Cancellation: dropping a caller mid-fetch releases the mutex without
/// stamping failure (matching `OnceCell::get_or_try_init`). The next
/// caller retries the fetch; a dropped-and-hung issuer connection does
/// not block recovery.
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
        tracing::debug!(
            backoff_remaining = ?COLD_BACKOFF.saturating_sub(failed_at.elapsed()),
            "the gate held off a cold-start JWKS fetch (in backoff)"
        );
        return None;
    }
    let fetched = match Box::pin(fetch_jwks(&tokens.http, tokens.jwks_url.clone(), true)).await {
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
        tokens.profile.role_table(),
        fetched.at / 1000,
    )
    .map_err(|refused| anyhow::anyhow!(refused.message))
    .context("the issuer's JWKS is unusable")
    {
        Ok(keys) => keys,
        Err(error) => {
            *backoff = Some(Instant::now());
            tracing::error!(
                error = %format!("{error:#}"),
                "the gate has no issuer keys"
            );
            return None;
        }
    };
    let _installed = tokens.keys.set(new_keys);
    *backoff = None;
    tokens.keys.get()
}

/// Host wall clock in Unix seconds, sampled under the keys lock.
fn now_secs() -> u64 {
    now_ms() / 1000
}

/// Refetch the pinned JWKS into `keys`; whether new keys were installed.
async fn refresh(keys: &IssuerKeys, http: &reqwest::Client, url: &str) -> bool {
    match Box::pin(fetch_jwks(http, url.to_owned(), false)).await {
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
