//! Thin Rivet `reqwest` adapter over [`norn_host::telemetry`].

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
pub use norn_host::telemetry::{
    CompositeTelemetrySink, DEFAULT_POSTHOG_HOST, MAX_NORN_RING_EVENTS, MAX_REFUSAL_CODE_BYTES,
    MAX_TELEMETRY_BATCH, MAX_TELEMETRY_QUEUE, NORN_TELEMETRY_SCHEMA, NoopTelemetrySink,
    NornEventSink, PostHogSink, TELEMETRY_FLUSH_INTERVAL_MS, TELEMETRY_HTTP_TIMEOUT_MS,
    TelemetryEvent, TelemetryEventKind, TelemetryPoster, TelemetrySettings, TelemetrySink,
    format_norn_batch, format_posthog_batch, format_unix_ms_rfc3339, hash_identifier,
};

use crate::config::TelemetryConfig;

#[derive(Debug, Clone)]
struct ReqwestPoster {
    http: reqwest::Client,
}

#[async_trait]
impl TelemetryPoster for ReqwestPoster {
    async fn post_json(&self, url: &str, body: String, timeout: Duration) -> Result<(), String> {
        self.http
            .post(url)
            .header("content-type", "application/json")
            .timeout(timeout)
            .body(body)
            .send()
            .await
            .map(|_response| ())
            .map_err(|error| error.to_string())
    }
}

/// Build the process telemetry sink from `config`.
#[must_use]
pub fn build_sink(
    config: &TelemetryConfig,
    http: &reqwest::Client,
    conformance: bool,
) -> Arc<dyn TelemetrySink> {
    let settings = TelemetrySettings {
        posthog_api_key: config.posthog_api_key.clone(),
        posthog_host: config.posthog_host.clone(),
        norn_ingest_url: config.norn_ingest_url.clone(),
    };
    let poster: Arc<dyn TelemetryPoster> = Arc::new(ReqwestPoster { http: http.clone() });
    norn_host::telemetry::build_sink(&settings, Some(poster), conformance)
}
