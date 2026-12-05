//! The issuer's key document (JWKS), fetched from its pinned location and
//! shared by every cell actor and the router's gate in this process, so a
//! runner fetches it at most once a minute however many cells open.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};

use crate::actor::{OPEN_RETRY_MS, now_ms};
use crate::egress::read_bounded;

/// A hung JWKS fetch must not hold the cell.
const JWKS_TIMEOUT: Duration = Duration::from_secs(5);
/// The largest JWKS document read from the issuer, in bytes.
const MAX_JWKS_BYTES: usize = 256 * 1024;

/// The JWKS document this process fetched last, reused by cold opens for
/// `OPEN_RETRY_MS` (one issuer fetch a minute however many cells open).
#[derive(Clone)]
pub(crate) struct Jwks {
    url: String,
    /// The document.
    pub(crate) text: String,
    /// When it was fetched (Unix ms).
    pub(crate) at: u64,
}

/// Outcome of the most recent completed fetch attempt, shared with concurrent
/// waiters whose ticket predates `seq` so an issuer outage does not serialize
/// N redundant timeouts behind `JWKS_FETCH_LOCK`.
#[derive(Clone)]
struct LastAttempt {
    url: String,
    seq: u64,
    outcome: std::result::Result<Jwks, String>,
}

static LAST_JWKS: std::sync::Mutex<Option<Jwks>> = std::sync::Mutex::new(None);
static LAST_ATTEMPT: std::sync::Mutex<Option<LastAttempt>> = std::sync::Mutex::new(None);
/// Monotonic fetch generation incremented under `JWKS_FETCH_LOCK` before each
/// outbound HTTP request so coalescing never depends on wall-clock time.
static JWKS_FETCH_SEQ: AtomicU64 = AtomicU64::new(0);
/// Coalesces concurrent JWKS fetches within one runner process.
static JWKS_FETCH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn last_jwks() -> Result<Option<Jwks>> {
    Ok(LAST_JWKS
        .lock()
        .map_err(|_poisoned| anyhow!("the JWKS cache is poisoned"))?
        .clone())
}

fn last_attempt() -> Result<Option<LastAttempt>> {
    Ok(LAST_ATTEMPT
        .lock()
        .map_err(|_poisoned| anyhow!("the JWKS attempt cache is poisoned"))?
        .clone())
}

fn cached_jwks(url: &str) -> Result<Option<Jwks>> {
    Ok(last_jwks()?.filter(|entry| {
        entry.url == url
            && now_ms()
                .checked_sub(entry.at)
                .is_some_and(|age| age < OPEN_RETRY_MS)
    }))
}

fn cached_attempt_after(url: &str, ticket: u64) -> Result<Option<Result<Jwks>>> {
    Ok(last_attempt()?
        .filter(|entry| entry.url == url && entry.seq > ticket)
        .map(|entry| entry.outcome.map_err(anyhow::Error::msg)))
}

async fn fetch_jwks_once(http: &reqwest::Client, url: &str) -> Result<Jwks> {
    let response = http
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
    let text = String::from_utf8(bytes).context("JWKS is not UTF-8")?;
    Ok(Jwks {
        url: url.to_owned(),
        text,
        at: now_ms(),
    })
}

/// The pinned JWKS document at `url` and when it was fetched; `reuse` accepts
/// this process's last one while it is younger than `OPEN_RETRY_MS`. The
/// actors and the router's gate share it, so a runner fetches the issuer's
/// keys at most once a minute for both. Concurrent `reuse = false` refreshes
/// coalesce onto the outcome (success or error) of a fetch that started after
/// the caller began waiting (tracked by a monotonic generation counter, never
/// wall-clock time).
pub(crate) async fn fetch_jwks(http: &reqwest::Client, url: String, reuse: bool) -> Result<Jwks> {
    if reuse && let Some(last) = cached_jwks(&url)? {
        return Ok(last);
    }
    let ticket = JWKS_FETCH_SEQ.load(Ordering::Acquire);
    let _singleflight = JWKS_FETCH_LOCK.lock().await;
    if reuse && let Some(last) = cached_jwks(&url)? {
        return Ok(last);
    }
    if let Some(outcome) = cached_attempt_after(&url, ticket)? {
        return outcome;
    }
    let seq = JWKS_FETCH_SEQ
        .fetch_add(1, Ordering::AcqRel)
        .saturating_add(1);
    let outcome = fetch_jwks_once(http, &url).await;
    let recorded = match &outcome {
        Ok(fetched) => {
            *LAST_JWKS
                .lock()
                .map_err(|_poisoned| anyhow!("the JWKS cache is poisoned"))? =
                Some(fetched.clone());
            Ok(fetched.clone())
        }
        Err(error) => Err(format!("{error:#}")),
    };
    *LAST_ATTEMPT
        .lock()
        .map_err(|_poisoned| anyhow!("the JWKS attempt cache is poisoned"))? = Some(LastAttempt {
        url,
        seq,
        outcome: recorded,
    });
    outcome
}
