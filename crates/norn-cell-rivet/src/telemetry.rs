//! Pluggable, IFC-safe telemetry sink abstraction for `SessionActor` and host lifecycle events.
//!
//! Core actor and router paths depend only on [`TelemetrySink`] and Norn's canonical
//! [`TelemetryEvent`] envelope, keeping vendor formats strictly confined to sink adapters:
//!
//! - [`NoopTelemetrySink`]: deterministic no-op sink for tests and unconfigured deployments.
//! - [`PostHogSink`]: batched, non-blocking HTTP JSON adapter posting standard `/batch` payloads
//!   to any PostHog-compatible ingest host.
//! - [`NornEventSink`]: first-class canonical Norn analytics sink retaining a bounded local ring
//!   buffer and optionally forwarding canonical `norn.telemetry/1` batches to a Norn ingest URL.
//! - [`CompositeTelemetrySink`]: fans out each event to multiple sinks without blocking callers.
//!
//! Hard IFC invariant: [`TelemetryEvent`] contains only hashed identifiers and structural
//! numeric/enum metadata (byte counts, latencies, peer counts, refusal codes, session kinds).
//! Marked field values, raw document text, and message bodies are unrepresentable in the schema.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::sync::mpsc;

use crate::config::TelemetryConfig;

/// Canonical schema version for `NornEventSink` HTTP batches.
pub const NORN_TELEMETRY_SCHEMA: &str = "norn.telemetry/1";
/// Default PostHog-compatible ingest host when none is specified.
pub const DEFAULT_POSTHOG_HOST: &str = "https://us.i.posthog.com";
/// Bounded non-blocking queue depth per async sink worker.
pub const MAX_TELEMETRY_QUEUE: usize = 1024;
/// Maximum events grouped into one outbound HTTP batch.
pub const MAX_TELEMETRY_BATCH: usize = 64;
/// Flush interval for partial telemetry batches, in milliseconds.
pub const TELEMETRY_FLUSH_INTERVAL_MS: u64 = 2_000;
/// Outbound HTTP timeout for a single telemetry batch, in milliseconds.
pub const TELEMETRY_HTTP_TIMEOUT_MS: u64 = 5_000;
/// Maximum canonical events retained in the local `NornEventSink` ring buffer.
pub const MAX_NORN_RING_EVENTS: usize = 512;
/// Maximum length of a sanitized structural refusal code attached to a telemetry event.
pub const MAX_REFUSAL_CODE_BYTES: usize = 96;

/// Canonical structural lifecycle event names emitted across `SessionActor` and `CellActor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TelemetryEventKind {
    /// A peer authenticated and joined a `SessionActor`.
    #[serde(rename = "session.connected")]
    SessionConnected,
    /// A peer left or was evicted from a `SessionActor`.
    #[serde(rename = "session.disconnected")]
    SessionDisconnected,
    /// A CRDT session committed a semantic checkpoint to its `CellActor`.
    #[serde(rename = "crdt.checkpoint")]
    CrdtCheckpoint,
    /// A session reached a new peak concurrent peer count.
    #[serde(rename = "presence.peak")]
    PresencePeak,
    /// A connector session dispatched or received a deduplicated external event.
    #[serde(rename = "connector.event")]
    ConnectorEvent,
    /// A bridged action committed cleanly on `CellActor`.
    #[serde(rename = "action.committed")]
    ActionCommitted,
    /// A bridged action or handshake was refused.
    #[serde(rename = "action.refused")]
    ActionRefused,
}

impl TelemetryEventKind {
    /// Canonical dot-separated metric name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SessionConnected => "session.connected",
            Self::SessionDisconnected => "session.disconnected",
            Self::CrdtCheckpoint => "crdt.checkpoint",
            Self::PresencePeak => "presence.peak",
            Self::ConnectorEvent => "connector.event",
            Self::ActionCommitted => "action.committed",
            Self::ActionRefused => "action.refused",
        }
    }
}

/// Canonical, strictly IFC-safe telemetry event envelope.
///
/// Every identifier is a one-way domain-separated hash produced by [`hash_identifier`];
/// no free-form property map, document payload, message body, or marked field value can
/// ever be attached to this struct.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryEvent {
    /// Lifecycle metric kind.
    pub event: TelemetryEventKind,
    /// Event timestamp in Unix milliseconds.
    pub timestamp_ms: u64,
    /// Hashed tenant scope (`orgId/environmentId`).
    pub scope_hash: String,
    /// Actor plane kind (`crdt`, `presence`, `connector`, `stream`, or `cell`).
    pub actor_kind: String,
    /// Hashed session resource key.
    pub resource_hash: String,
    /// Hashed principal identifier, when bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_hash: Option<String>,
    /// Structural payload size in bytes (never the payload itself).
    pub bytes: u64,
    /// Measured processing latency in milliseconds.
    pub latency_ms: u64,
    /// Current or peak concurrent peer count.
    pub peer_count: u32,
    /// Stable refusal or error code, when an operation was refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal_code: Option<String>,
    /// Capability access mode (`read`, `write`, or `admin`), when bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

impl TelemetryEvent {
    /// Construct a structural event for a scoped resource, hashing raw identifiers immediately.
    #[must_use]
    pub fn structural(
        event: TelemetryEventKind,
        timestamp_ms: u64,
        scope_key: &str,
        actor_kind: &str,
        resource_key: &str,
    ) -> Self {
        Self {
            event,
            timestamp_ms,
            scope_hash: hash_identifier("scope", scope_key),
            actor_kind: actor_kind.to_owned(),
            resource_hash: hash_identifier("resource", resource_key),
            principal_hash: None,
            bytes: 0,
            latency_ms: 0,
            peer_count: 0,
            refusal_code: None,
            mode: None,
        }
    }

    /// Attach a hashed principal identifier.
    #[must_use]
    pub fn with_principal(mut self, principal: &str) -> Self {
        self.principal_hash = Some(hash_identifier("principal", principal));
        self
    }

    /// Attach structural byte count, latency, and peer count.
    #[must_use]
    pub const fn with_metrics(mut self, bytes: u64, latency_ms: u64, peer_count: u32) -> Self {
        self.bytes = bytes;
        self.latency_ms = latency_ms;
        self.peer_count = peer_count;
        self
    }

    /// Attach a bounded refusal code (`[A-Za-z0-9._-]`).
    #[must_use]
    pub fn with_refusal_code(mut self, code: &str) -> Self {
        let sanitized: String = code
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
            .take(MAX_REFUSAL_CODE_BYTES)
            .collect();
        if !sanitized.is_empty() {
            self.refusal_code = Some(sanitized);
        }
        self
    }

    /// Attach a capability mode label.
    #[must_use]
    pub fn with_mode(mut self, mode: &str) -> Self {
        self.mode = Some(mode.to_owned());
        self
    }
}

/// Produce a deterministic, non-reversible 24-hex-character SHA-256 tag for a raw identifier.
#[must_use]
pub fn hash_identifier(domain: &str, value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"norn.telemetry.id/v1:");
    hasher.update(domain.as_bytes());
    hasher.update(b":");
    hasher.update(value.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(24);
    for byte in digest.iter().take(12) {
        for nibble in [byte >> 4, byte & 0x0f] {
            out.push(char::from_digit(u32::from(nibble), 16).unwrap_or('0'));
        }
    }
    out
}

/// Pluggable, non-blocking sink receiving canonical [`TelemetryEvent`] values.
pub trait TelemetrySink: Send + Sync + std::fmt::Debug {
    /// Stable adapter identifier (for diagnostics and sink inspection).
    fn sink_name(&self) -> &'static str;
    /// Enqueue `event` without blocking the caller; implementations shed load on overflow.
    fn emit(&self, event: TelemetryEvent);
}

/// Deterministic no-op sink used when telemetry is unconfigured or in conformance tests.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopTelemetrySink;

impl TelemetrySink for NoopTelemetrySink {
    fn sink_name(&self) -> &'static str {
        "noop"
    }

    fn emit(&self, _event: TelemetryEvent) {}
}

/// Fans out each [`TelemetryEvent`] to multiple configured sinks without blocking.
#[derive(Debug)]
pub struct CompositeTelemetrySink {
    sinks: Vec<Arc<dyn TelemetrySink>>,
}

impl CompositeTelemetrySink {
    /// Construct a composite sink over `sinks`.
    #[must_use]
    pub fn new(sinks: Vec<Arc<dyn TelemetrySink>>) -> Self {
        Self { sinks }
    }
}

impl TelemetrySink for CompositeTelemetrySink {
    fn sink_name(&self) -> &'static str {
        "composite"
    }

    fn emit(&self, event: TelemetryEvent) {
        for sink in &self.sinks {
            sink.emit(event.clone());
        }
    }
}

/// PostHog-compatible `/batch` HTTP JSON sink adapter.
#[derive(Debug)]
pub struct PostHogSink {
    sender: mpsc::Sender<TelemetryEvent>,
}

impl PostHogSink {
    /// Spawn a non-blocking `PostHog` `/batch` sink worker posting to `host`.
    #[must_use]
    pub fn spawn(api_key: String, host: Option<&str>, http: reqwest::Client) -> Self {
        let base = host
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(DEFAULT_POSTHOG_HOST)
            .trim_end_matches('/');
        let url = format!("{base}/batch/");
        let (sender, receiver) = mpsc::channel(MAX_TELEMETRY_QUEUE);
        tokio::spawn(run_batch_worker(receiver, http, url, move |batch| {
            format_posthog_batch(&api_key, batch)
        }));
        Self { sender }
    }
}

impl TelemetrySink for PostHogSink {
    fn sink_name(&self) -> &'static str {
        "posthog"
    }

    fn emit(&self, event: TelemetryEvent) {
        let _ignored = self.sender.try_send(event);
    }
}

/// First-class canonical Norn analytics sink adapter.
///
/// Retains the most recent [`MAX_NORN_RING_EVENTS`] canonical events in memory for local
/// diagnostics/embedded analytics and optionally forwards `norn.telemetry/1` batches to a
/// configured Norn ingest endpoint.
#[derive(Debug)]
pub struct NornEventSink {
    ring: Mutex<VecDeque<TelemetryEvent>>,
    sender: Option<mpsc::Sender<TelemetryEvent>>,
}

impl NornEventSink {
    /// Create a local in-memory `NornEventSink` with no outbound network forwarding.
    #[must_use]
    pub fn in_memory() -> Self {
        Self {
            ring: Mutex::new(VecDeque::with_capacity(MAX_NORN_RING_EVENTS)),
            sender: None,
        }
    }

    /// Create a `NornEventSink` that retains a bounded local ring buffer and forwards
    /// canonical batches to `ingest_url`.
    #[must_use]
    pub fn spawn(ingest_url: String, http: reqwest::Client) -> Self {
        let (sender, receiver) = mpsc::channel(MAX_TELEMETRY_QUEUE);
        tokio::spawn(run_batch_worker(receiver, http, ingest_url, |batch| {
            format_norn_batch(batch)
        }));
        Self {
            ring: Mutex::new(VecDeque::with_capacity(MAX_NORN_RING_EVENTS)),
            sender: Some(sender),
        }
    }

    /// Snapshot every canonical event currently held in the bounded local ring buffer.
    #[must_use]
    pub fn snapshot(&self) -> Vec<TelemetryEvent> {
        self.ring
            .lock()
            .map_or_else(|_| Vec::new(), |ring| ring.iter().cloned().collect())
    }
}

impl TelemetrySink for NornEventSink {
    fn sink_name(&self) -> &'static str {
        "norn"
    }

    fn emit(&self, event: TelemetryEvent) {
        if let Ok(mut ring) = self.ring.lock() {
            if ring.len() >= MAX_NORN_RING_EVENTS {
                let _evicted = ring.pop_front();
            }
            ring.push_back(event.clone());
        }
        if let Some(sender) = &self.sender {
            let _ignored = sender.try_send(event);
        }
    }
}

#[derive(Serialize)]
struct PostHogBatch<'a> {
    api_key: &'a str,
    batch: Vec<PostHogRecord<'a>>,
}

#[derive(Serialize)]
struct PostHogRecord<'a> {
    event: &'static str,
    distinct_id: &'a str,
    timestamp: String,
    properties: PostHogProperties<'a>,
}

#[derive(Serialize)]
struct PostHogProperties<'a> {
    scope_hash: &'a str,
    actor_kind: &'a str,
    resource_hash: &'a str,
    bytes: u64,
    latency_ms: u64,
    peer_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    refusal_code: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<&'a str>,
}

/// Format a slice of canonical [`TelemetryEvent`] items into a `PostHog` `/batch` JSON body.
///
/// # Errors
/// Returns a JSON serialization error if encoding fails.
pub fn format_posthog_batch(
    api_key: &str,
    events: &[TelemetryEvent],
) -> Result<String, serde_json::Error> {
    let batch = events
        .iter()
        .map(|item| PostHogRecord {
            event: item.event.as_str(),
            distinct_id: item.principal_hash.as_deref().unwrap_or(&item.scope_hash),
            timestamp: format_unix_ms_rfc3339(item.timestamp_ms),
            properties: PostHogProperties {
                scope_hash: &item.scope_hash,
                actor_kind: &item.actor_kind,
                resource_hash: &item.resource_hash,
                bytes: item.bytes,
                latency_ms: item.latency_ms,
                peer_count: item.peer_count,
                refusal_code: item.refusal_code.as_deref(),
                mode: item.mode.as_deref(),
            },
        })
        .collect();
    serde_json::to_string(&PostHogBatch { api_key, batch })
}

#[derive(Serialize)]
struct NornBatch<'a> {
    schema: &'static str,
    events: &'a [TelemetryEvent],
}

/// Format a slice of canonical [`TelemetryEvent`] items into a `norn.telemetry/1` JSON body.
///
/// # Errors
/// Returns a JSON serialization error if encoding fails.
pub fn format_norn_batch(events: &[TelemetryEvent]) -> Result<String, serde_json::Error> {
    serde_json::to_string(&NornBatch {
        schema: NORN_TELEMETRY_SCHEMA,
        events,
    })
}

/// Build the process telemetry sink from `config`. Returns [`NoopTelemetrySink`] in
/// conformance mode or when no sink endpoint/key is configured.
#[must_use]
pub fn build_sink(
    config: &TelemetryConfig,
    http: &reqwest::Client,
    conformance: bool,
) -> Arc<dyn TelemetrySink> {
    if conformance {
        return Arc::new(NoopTelemetrySink);
    }
    let mut sinks: Vec<Arc<dyn TelemetrySink>> = Vec::new();
    if let Some(api_key) = config.posthog_api_key.clone() {
        sinks.push(Arc::new(PostHogSink::spawn(
            api_key,
            config.posthog_host.as_deref(),
            http.clone(),
        )));
    }
    if let Some(url) = config.norn_ingest_url.clone() {
        sinks.push(Arc::new(NornEventSink::spawn(url, http.clone())));
    }
    match sinks.len() {
        0 => Arc::new(NoopTelemetrySink),
        1 => sinks
            .into_iter()
            .next()
            .unwrap_or_else(|| Arc::new(NoopTelemetrySink)),
        _ => Arc::new(CompositeTelemetrySink::new(sinks)),
    }
}

async fn run_batch_worker<F>(
    mut receiver: mpsc::Receiver<TelemetryEvent>,
    http: reqwest::Client,
    url: String,
    format_batch: F,
) where
    F: Fn(&[TelemetryEvent]) -> Result<String, serde_json::Error> + Send + 'static,
{
    let mut batch: Vec<TelemetryEvent> = Vec::with_capacity(MAX_TELEMETRY_BATCH);
    let mut ticker = tokio::time::interval(Duration::from_millis(TELEMETRY_FLUSH_INTERVAL_MS));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            item = receiver.recv() => {
                let Some(event) = item else {
                    if !batch.is_empty() {
                        flush_batch(&http, &url, &batch, &format_batch).await;
                    }
                    return;
                };
                batch.push(event);
                if batch.len() >= MAX_TELEMETRY_BATCH {
                    flush_batch(&http, &url, &batch, &format_batch).await;
                    batch.clear();
                }
            }
            _tick = ticker.tick() => {
                if !batch.is_empty() {
                    flush_batch(&http, &url, &batch, &format_batch).await;
                    batch.clear();
                }
            }
        }
    }
}

async fn flush_batch<F>(
    http: &reqwest::Client,
    url: &str,
    batch: &[TelemetryEvent],
    format_batch: &F,
) where
    F: Fn(&[TelemetryEvent]) -> Result<String, serde_json::Error>,
{
    let Ok(body) = format_batch(batch) else {
        return;
    };
    let result = http
        .post(url)
        .header("content-type", "application/json")
        .timeout(Duration::from_millis(TELEMETRY_HTTP_TIMEOUT_MS))
        .body(body)
        .send()
        .await;
    if let Err(error) = result {
        tracing::debug!(error = %error, events = batch.len(), "telemetry batch delivery dropped");
    }
}

/// Convert Unix milliseconds into an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
#[must_use]
pub fn format_unix_ms_rfc3339(ms: u64) -> String {
    let secs = ms / 1000;
    let millis = ms % 1000;
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn civil_from_days(days_since_epoch: u64) -> (u64, u64, u64) {
    let z = days_since_epoch.saturating_add(719_468);
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe
        .saturating_sub(doe / 1_460)
        .saturating_add(doe / 36_524)
        .saturating_sub(doe / 146_096))
        / 365;
    let y = yoe.saturating_add(era.saturating_mul(400));
    let doy = doe.saturating_sub(
        yoe.saturating_mul(365)
            .saturating_add(yoe / 4)
            .saturating_sub(yoe / 100),
    );
    let mp = (doy.saturating_mul(5).saturating_add(2)) / 153;
    let d = doy
        .saturating_sub((mp.saturating_mul(153).saturating_add(2)) / 5)
        .saturating_add(1);
    let m = if mp < 10 {
        mp.saturating_add(3)
    } else {
        mp.saturating_sub(9)
    };
    let year = if m <= 2 { y.saturating_add(1) } else { y };
    (year, m, d)
}
