//! Typed Cloudflare AI Gateway client and multimodal model transports.
//!
//! All inference calls run in Ring 1 with zero credentials inside Ring 0.
//! Live traffic uses [`HttpGatewayTransport`] over HTTPS; deterministic CI
//! and unit suites run against [`ReplayGatewayTransport`].

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use url::Url;

pub use crate::models::{
    AttendanceDeltaRow, AttendanceSheetExtraction, BankTransferExtraction, CasualMessageExtraction,
    ClairicModel, ClassProbability, ClassificationResult, ClefModel, DiscountApprovalExtraction,
    EmployeeScheduleExtraction, ExtractedPayload, HandwritingPresence, IntakeItemKind,
    InvoiceLineItem, ManagementDiscussionExtraction, MultimodalEmbedding, MultimodalInput,
    MultimodalMedia, PaperInvoiceExtraction, PriceQuoteExtraction, ProductPhotoExtraction,
    ReviewReason, ScaleWeightExtraction, ScheduleShiftRow, SignatureStatus, VerificationPolicy,
    VerificationVerdict, WeightUnit,
};

/// Default Cloudflare AI Gateway API base URL.
pub const DEFAULT_GATEWAY_BASE_URL: &str = "https://gateway.ai.cloudflare.com/v1";
/// Canonical Google `EmbeddingGemma 2` model identifier on Workers AI.
pub const EMBEDDING_GEMMA_2_MODEL: &str = "@cf/google/embeddinggemma-2";
/// Shared multimodal embedding dimensionality emitted by `EmbeddingGemma 2`.
pub const EMBEDDING_DIM: usize = 768;
/// Maximum allowed per-request timeout in milliseconds (2 minutes).
pub const MAX_TIMEOUT_MS: u64 = 120_000;

/// Errors returned by Cloudflare AI Gateway configuration, transport, or model codecs.
#[derive(Debug, Error)]
pub enum GatewayError {
    /// Gateway configuration contains an invalid account, gateway, URL, or timeout.
    #[error("invalid gateway configuration: {0}")]
    InvalidConfig(String),
    /// Network, TLS, or timeout error while contacting the gateway.
    #[error("gateway transport error: {0}")]
    Transport(String),
    /// Non-success HTTP response from the gateway after exhausting fallbacks.
    #[error("gateway returned HTTP {status} on {url}: {body}")]
    HttpStatus {
        /// HTTP status code returned by the gateway.
        status: u16,
        /// Final endpoint URL attempted.
        url: String,
        /// Truncated response body for diagnostics.
        body: String,
    },
    /// Response body could not be decoded into the expected typed schema.
    #[error("gateway response decode failed: {0}")]
    Decode(String),
    /// Model output violated a domain invariant (wrong kind, NaN, invalid dimension).
    #[error("schema validation failed: {0}")]
    SchemaViolation(String),
    /// Deterministic replay transport had no fixture matching the request.
    #[error("no replay response registered for route `{route}`")]
    MissingReplay {
        /// Route key that was requested.
        route: String,
    },
}

/// Supported upstream AI providers behind Cloudflare AI Gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GatewayProvider {
    /// Cloudflare Workers AI (`workers-ai`).
    WorkersAi,
    /// OpenAI-compatible gateway route (`openai`).
    OpenAi,
    /// Anthropic gateway route (`anthropic`).
    Anthropic,
    /// Google AI Studio gateway route (`google-ai-studio`).
    GoogleAiStudio,
    /// OpenAI-compatible unified gateway route (`compat`).
    Compat,
}

impl GatewayProvider {
    /// Canonical Cloudflare AI Gateway path segment for this provider.
    #[must_use]
    pub const fn path_segment(self) -> &'static str {
        match self {
            Self::WorkersAi => "workers-ai",
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::GoogleAiStudio => "google-ai-studio",
            Self::Compat => "compat",
        }
    }
}

/// Provider and model identifier pair used for primary and fallback routing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRoute {
    /// Upstream provider routed through Cloudflare AI Gateway.
    pub provider: GatewayProvider,
    /// Model identifier appended to the provider path.
    pub model_id: String,
}

impl ProviderRoute {
    /// Construct a Workers AI model route.
    #[must_use]
    pub fn workers_ai(model_id: impl Into<String>) -> Self {
        Self {
            provider: GatewayProvider::WorkersAi,
            model_id: model_id.into(),
        }
    }
}

/// Optional authentication headers sent to Cloudflare AI Gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayAuth {
    /// No authorization headers (for local proxies or authenticated replay tests).
    None,
    /// Upstream provider bearer token only (`Authorization: Bearer ...`).
    ProviderBearer {
        /// Provider API token.
        api_token: String,
    },
    /// Upstream provider token plus Cloudflare AI Gateway authentication token.
    AuthenticatedGateway {
        /// Upstream provider API token.
        api_token: String,
        /// Cloudflare AI Gateway `cf-aig-authorization` bearer token.
        gateway_token: String,
    },
}

/// Cloudflare AI Gateway caching header configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CachePolicy {
    /// Use the gateway's configured default cache settings.
    Default,
    /// Bypass the gateway response cache (`cf-aig-skip-cache: true`).
    Bypass,
    /// Request a bounded response cache TTL in seconds (`cf-aig-cache-ttl`).
    TtlSeconds(u32),
}

/// Cloudflare AI Gateway observability logging mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoggingPolicy {
    /// Emit `cf-aig-collect-log: true`.
    Enabled,
    /// Emit `cf-aig-collect-log: false`.
    Disabled,
}

/// Typed configuration for [`AiGatewayClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayConfig {
    /// Cloudflare account identifier.
    pub account_id: String,
    /// Cloudflare AI Gateway slug.
    pub gateway_id: String,
    /// Base URL for the gateway API (defaults to [`DEFAULT_GATEWAY_BASE_URL`]).
    pub base_url: String,
    /// Optional provider and gateway bearer authentication.
    pub auth: GatewayAuth,
    /// Gateway response cache header policy.
    pub cache_policy: CachePolicy,
    /// Gateway request logging header policy.
    pub logging: LoggingPolicy,
    /// Bounded total request timeout in milliseconds.
    pub timeout_ms: u64,
    /// Ordered fallback routes tried when the primary route fails transiently.
    pub fallback_routes: Vec<ProviderRoute>,
}

impl GatewayConfig {
    /// Build a validated default configuration targeting Cloudflare AI Gateway.
    pub fn new(
        account_id: impl Into<String>,
        gateway_id: impl Into<String>,
    ) -> Result<Self, GatewayError> {
        let config = Self {
            account_id: account_id.into(),
            gateway_id: gateway_id.into(),
            base_url: DEFAULT_GATEWAY_BASE_URL.to_owned(),
            auth: GatewayAuth::None,
            cache_policy: CachePolicy::Default,
            logging: LoggingPolicy::Enabled,
            timeout_ms: 15_000,
            fallback_routes: Vec::new(),
        };
        config.validate()?;
        Ok(config)
    }

    /// Validate account, gateway, base URL, timeout, and fallback routes.
    pub fn validate(&self) -> Result<(), GatewayError> {
        validate_segment("account_id", &self.account_id)?;
        validate_segment("gateway_id", &self.gateway_id)?;
        let parsed = Url::parse(&self.base_url)
            .map_err(|err| GatewayError::InvalidConfig(format!("invalid base_url: {err}")))?;
        if parsed.scheme() != "https" {
            return Err(GatewayError::InvalidConfig(
                "gateway base_url must use https".to_owned(),
            ));
        }
        if self.timeout_ms == 0 || self.timeout_ms > MAX_TIMEOUT_MS {
            return Err(GatewayError::InvalidConfig(format!(
                "timeout_ms must be between 1 and {MAX_TIMEOUT_MS}"
            )));
        }
        for route in &self.fallback_routes {
            validate_model_path(&route.model_id)?;
        }
        Ok(())
    }

    /// Build the exact Cloudflare AI Gateway endpoint URL for `route`.
    pub fn endpoint_url(&self, route: &ProviderRoute) -> Result<Url, GatewayError> {
        self.validate()?;
        validate_model_path(&route.model_id)?;
        let trimmed_base = self.base_url.trim_end_matches('/');
        let raw = format!(
            "{trimmed_base}/{}/{}/{}/{}",
            self.account_id,
            self.gateway_id,
            route.provider.path_segment(),
            route.model_id.trim_start_matches('/'),
        );
        Url::parse(&raw).map_err(|err| {
            GatewayError::InvalidConfig(format!("failed to build endpoint URL: {err}"))
        })
    }

    /// Build deterministic HTTP headers for an inference call.
    #[must_use]
    pub fn build_headers(&self, metadata_tag: &str) -> BTreeMap<String, String> {
        let mut headers = BTreeMap::new();
        headers.insert("content-type".to_owned(), "application/json".to_owned());
        match &self.auth {
            GatewayAuth::None => {}
            GatewayAuth::ProviderBearer { api_token } => {
                headers.insert("authorization".to_owned(), format!("Bearer {api_token}"));
            }
            GatewayAuth::AuthenticatedGateway {
                api_token,
                gateway_token,
            } => {
                headers.insert("authorization".to_owned(), format!("Bearer {api_token}"));
                headers.insert(
                    "cf-aig-authorization".to_owned(),
                    format!("Bearer {gateway_token}"),
                );
            }
        }
        match self.cache_policy {
            CachePolicy::Default => {}
            CachePolicy::Bypass => {
                headers.insert("cf-aig-skip-cache".to_owned(), "true".to_owned());
            }
            CachePolicy::TtlSeconds(ttl) => {
                headers.insert("cf-aig-cache-ttl".to_owned(), ttl.to_string());
            }
        }
        let log_value = match self.logging {
            LoggingPolicy::Enabled => "true",
            LoggingPolicy::Disabled => "false",
        };
        headers.insert("cf-aig-collect-log".to_owned(), log_value.to_owned());
        if !metadata_tag.trim().is_empty() {
            headers.insert(
                "cf-aig-metadata".to_owned(),
                serde_json::json!({ "intakeStage": metadata_tag }).to_string(),
            );
        }
        headers
    }
}

fn validate_segment(label: &str, value: &str) -> Result<(), GatewayError> {
    if value.trim().is_empty()
        || value.contains('/')
        || value.contains("..")
        || value.contains('?')
        || value.contains('#')
    {
        return Err(GatewayError::InvalidConfig(format!(
            "{label} must be a non-empty URL path segment"
        )));
    }
    Ok(())
}

fn validate_model_path(model_id: &str) -> Result<(), GatewayError> {
    if model_id.trim().is_empty()
        || model_id.contains("..")
        || model_id.contains('?')
        || model_id.contains('#')
    {
        return Err(GatewayError::InvalidConfig(
            "model_id must be a non-empty safe path".to_owned(),
        ));
    }
    Ok(())
}

/// Outbound HTTP POST JSON request passed to [`GatewayTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayHttpRequest {
    /// Fully qualified Cloudflare AI Gateway URL.
    pub url: String,
    /// Canonical model route label (`{provider}/{model_id}`).
    pub route_key: String,
    /// Request headers including optional auth, cache, and logging directives.
    pub headers: BTreeMap<String, String>,
    /// UTF-8 JSON request body.
    pub body: String,
    /// Request timeout in milliseconds.
    pub timeout_ms: u64,
}

/// Raw HTTP response returned by [`GatewayTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayHttpResponse {
    /// HTTP status code.
    pub status: u16,
    /// UTF-8 response body text.
    pub body: String,
}

/// Transport abstraction decoupling live HTTPS execution from deterministic replay tests.
pub trait GatewayTransport: Send + Sync {
    /// Execute one JSON POST request against Cloudflare AI Gateway.
    fn post_json(&self, request: &GatewayHttpRequest) -> Result<GatewayHttpResponse, GatewayError>;
}

/// Live HTTPS transport backed by `ureq` with `rustls` and bounded timeouts.
#[derive(Debug, Clone)]
pub struct HttpGatewayTransport {
    timeout: Duration,
    agent: ureq::Agent,
}

impl HttpGatewayTransport {
    /// Construct a live HTTPS transport with a bounded request timeout.
    pub fn new(timeout_ms: u64) -> Result<Self, GatewayError> {
        if timeout_ms == 0 || timeout_ms > MAX_TIMEOUT_MS {
            return Err(GatewayError::InvalidConfig(format!(
                "timeout_ms must be between 1 and {MAX_TIMEOUT_MS}"
            )));
        }
        let timeout = Duration::from_millis(timeout_ms);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
            .build()
            .into();
        Ok(Self { timeout, agent })
    }
}

impl GatewayTransport for HttpGatewayTransport {
    fn post_json(&self, request: &GatewayHttpRequest) -> Result<GatewayHttpResponse, GatewayError> {
        let bounded_timeout = Duration::from_millis(request.timeout_ms).min(self.timeout);
        let mut call = self.agent.post(&request.url);
        if bounded_timeout < self.timeout {
            call = call.config().timeout_global(Some(bounded_timeout)).build();
        }
        for (key, value) in &request.headers {
            call = call.header(key, value);
        }
        let mut response = call
            .send(request.body.as_str())
            .map_err(|err| GatewayError::Transport(err.to_string()))?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|err| GatewayError::Transport(err.to_string()))?;
        Ok(GatewayHttpResponse { status, body })
    }
}

/// Captured call recorded by [`ReplayGatewayTransport`] for assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedGatewayCall {
    /// Exact endpoint URL that was called.
    pub url: String,
    /// Canonical route key (`{provider}/{model_id}`).
    pub route_key: String,
    /// Headers sent on the call.
    pub headers: BTreeMap<String, String>,
    /// SHA-256 hex digest of the JSON request body.
    pub request_sha256: String,
    /// Response status returned by the replay fixture.
    pub response_status: u16,
}

type ReplayHandler = Box<dyn Fn(&GatewayHttpRequest) -> Option<GatewayHttpResponse> + Send + Sync>;

/// Deterministic in-memory replay/mock transport for CI and integration tests.
pub struct ReplayGatewayTransport {
    queued: Mutex<BTreeMap<String, Vec<GatewayHttpResponse>>>,
    handlers: Vec<ReplayHandler>,
    recorded: Mutex<Vec<RecordedGatewayCall>>,
}

impl std::fmt::Debug for ReplayGatewayTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplayGatewayTransport")
            .field("handlers_count", &self.handlers.len())
            .finish_non_exhaustive()
    }
}

impl Default for ReplayGatewayTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplayGatewayTransport {
    /// Create an empty deterministic replay transport.
    #[must_use]
    pub fn new() -> Self {
        Self {
            queued: Mutex::new(BTreeMap::new()),
            handlers: Vec::new(),
            recorded: Mutex::new(Vec::new()),
        }
    }

    /// Queue a deterministic response for `route_key` (for example `workers-ai/@cf/cloudflare/clef`).
    pub fn push_response(
        &self,
        route_key: impl Into<String>,
        response: GatewayHttpResponse,
    ) -> Result<(), GatewayError> {
        let mut guard = self
            .queued
            .lock()
            .map_err(|_poison| GatewayError::Transport("replay queue lock poisoned".to_owned()))?;
        guard.entry(route_key.into()).or_default().push(response);
        Ok(())
    }

    /// Register a deterministic request-inspecting handler consulted after queued fixtures.
    #[must_use]
    pub fn with_handler(
        mut self,
        handler: impl Fn(&GatewayHttpRequest) -> Option<GatewayHttpResponse> + Send + Sync + 'static,
    ) -> Self {
        self.handlers.push(Box::new(handler));
        self
    }

    /// Return all recorded gateway calls in invocation order.
    pub fn recorded_calls(&self) -> Result<Vec<RecordedGatewayCall>, GatewayError> {
        let guard = self
            .recorded
            .lock()
            .map_err(|_poison| GatewayError::Transport("replay record lock poisoned".to_owned()))?;
        Ok(guard.clone())
    }
}

impl GatewayTransport for ReplayGatewayTransport {
    fn post_json(&self, request: &GatewayHttpRequest) -> Result<GatewayHttpResponse, GatewayError> {
        let queued_response = {
            let mut guard = self.queued.lock().map_err(|_poison| {
                GatewayError::Transport("replay queue lock poisoned".to_owned())
            })?;
            guard.get_mut(&request.route_key).and_then(|queue| {
                if queue.is_empty() {
                    None
                } else {
                    Some(queue.remove(0))
                }
            })
        };
        let response = if let Some(resp) = queued_response {
            resp
        } else {
            self.handlers
                .iter()
                .find_map(|handler| handler(request))
                .ok_or_else(|| GatewayError::MissingReplay {
                    route: request.route_key.clone(),
                })?
        };
        let digest = sha256_hex(request.body.as_bytes());
        let mut recorded = self
            .recorded
            .lock()
            .map_err(|_poison| GatewayError::Transport("replay record lock poisoned".to_owned()))?;
        recorded.push(RecordedGatewayCall {
            url: request.url.clone(),
            route_key: request.route_key.clone(),
            headers: request.headers.clone(),
            request_sha256: digest,
            response_status: response.status,
        });
        Ok(response)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EncodedMediaWire<'a> {
    media_type: &'a str,
    filename: &'a str,
    sha256: String,
    base64_data: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClefClassifyRequestWire<'a> {
    task: &'static str,
    message_id: &'a str,
    sender: &'a str,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    media: Option<EncodedMediaWire<'a>>,
    candidate_kinds: &'static [IntakeItemKind],
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClefVerifyRequestWire<'a> {
    task: &'static str,
    classification: &'a ClassificationResult,
    extracted: &'a ExtractedPayload,
    auto_admit_threshold: f64,
    handwriting_review_threshold: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClairicExtractRequestWire<'a> {
    task: &'static str,
    expected_kind: IntakeItemKind,
    message_id: &'a str,
    sender: &'a str,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    media: Option<EncodedMediaWire<'a>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EmbeddingRequestWire<'a> {
    model: &'static str,
    message_id: &'a str,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    media: Option<EncodedMediaWire<'a>>,
    dimensions: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkersAiEnvelope<T> {
    result: T,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmbeddingResponseWire {
    values: Vec<f32>,
}

const ALL_INTAKE_KINDS: &[IntakeItemKind] = &[
    IntakeItemKind::ScaleWeight,
    IntakeItemKind::PaperInvoice,
    IntakeItemKind::BankTransfer,
    IntakeItemKind::EmployeeSchedule,
    IntakeItemKind::AttendanceSheet,
    IntakeItemKind::ProductPhoto,
    IntakeItemKind::PriceQuote,
    IntakeItemKind::DiscountApproval,
    IntakeItemKind::ManagementDiscussion,
    IntakeItemKind::CasualOther,
];

/// Typed Cloudflare AI Gateway client exposing `Clef`, `Clairic`, and `EmbeddingGemma 2`.
#[derive(Debug)]
pub struct AiGatewayClient<T: GatewayTransport> {
    config: GatewayConfig,
    transport: T,
}

impl<T: GatewayTransport> AiGatewayClient<T> {
    /// Create a validated Cloudflare AI Gateway client over `transport`.
    pub fn new(config: GatewayConfig, transport: T) -> Result<Self, GatewayError> {
        config.validate()?;
        Ok(Self { config, transport })
    }

    /// Borrow the active gateway configuration.
    #[must_use]
    pub const fn config(&self) -> &GatewayConfig {
        &self.config
    }

    /// Borrow the underlying transport.
    #[must_use]
    pub const fn transport(&self) -> &T {
        &self.transport
    }

    /// Classify a multimodal `WhatsApp` message using `Clef` or `Clef-flash`.
    pub fn classify_with_clef(
        &self,
        model: ClefModel,
        input: &MultimodalInput,
    ) -> Result<ClassificationResult, GatewayError> {
        let payload = ClefClassifyRequestWire {
            task: "classify",
            message_id: &input.message_id,
            sender: &input.sender,
            text: &input.text,
            media: input.media.as_ref().map(encode_media_wire),
            candidate_kinds: ALL_INTAKE_KINDS,
        };
        let route = ProviderRoute::workers_ai(model.model_id());
        let result: ClassificationResult =
            self.invoke_with_fallback(&route, "clef-classify", &payload)?;
        result.validate()?;
        Ok(result)
    }

    /// Verify a classified extraction with `Clef` and apply fail-closed calibration gates.
    pub fn verify_with_clef(
        &self,
        model: ClefModel,
        classification: &ClassificationResult,
        extracted: &ExtractedPayload,
        policy: &VerificationPolicy,
    ) -> Result<VerificationVerdict, GatewayError> {
        classification.validate()?;
        extracted.validate()?;
        let payload = ClefVerifyRequestWire {
            task: "verify",
            classification,
            extracted,
            auto_admit_threshold: policy.auto_admit_threshold,
            handwriting_review_threshold: policy.handwriting_review_threshold,
        };
        let route = ProviderRoute::workers_ai(model.model_id());
        let remote_verdict: VerificationVerdict =
            self.invoke_with_fallback(&route, "clef-verify", &payload)?;
        Ok(enforce_fail_closed_verdict(
            classification,
            extracted,
            policy,
            remote_verdict,
        ))
    }

    /// Extract strictly typed fields directly from visual media and text using `Clairic`.
    pub fn extract_with_clairic(
        &self,
        model: ClairicModel,
        expected_kind: IntakeItemKind,
        input: &MultimodalInput,
    ) -> Result<ExtractedPayload, GatewayError> {
        let payload = ClairicExtractRequestWire {
            task: "extract",
            expected_kind,
            message_id: &input.message_id,
            sender: &input.sender,
            text: &input.text,
            media: input.media.as_ref().map(encode_media_wire),
        };
        let route = ProviderRoute::workers_ai(model.model_id());
        let extracted: ExtractedPayload =
            self.invoke_with_fallback(&route, "clairic-extract", &payload)?;
        if extracted.kind() != expected_kind {
            return Err(GatewayError::SchemaViolation(format!(
                "Clairic returned {:?}, expected {:?}",
                extracted.kind(),
                expected_kind
            )));
        }
        extracted.validate()?;
        Ok(extracted)
    }

    /// Embed multimodal text and image bytes into the 768-dim `EmbeddingGemma 2` vector space.
    pub fn embed_multimodal(
        &self,
        input: &MultimodalInput,
    ) -> Result<MultimodalEmbedding, GatewayError> {
        let payload = EmbeddingRequestWire {
            model: EMBEDDING_GEMMA_2_MODEL,
            message_id: &input.message_id,
            text: &input.text,
            media: input.media.as_ref().map(encode_media_wire),
            dimensions: EMBEDDING_DIM,
        };
        let route = ProviderRoute::workers_ai(EMBEDDING_GEMMA_2_MODEL);
        let wire: EmbeddingResponseWire =
            self.invoke_with_fallback(&route, "embeddinggemma2", &payload)?;
        MultimodalEmbedding::new(EMBEDDING_GEMMA_2_MODEL, wire.values)
    }

    fn invoke_with_fallback<Req: Serialize, Res: for<'de> Deserialize<'de>>(
        &self,
        primary: &ProviderRoute,
        stage_tag: &str,
        payload: &Req,
    ) -> Result<Res, GatewayError> {
        let body = serde_json::to_string(payload)
            .map_err(|err| GatewayError::Decode(format!("encode request: {err}")))?;
        let headers = self.config.build_headers(stage_tag);
        let mut routes = Vec::with_capacity(self.config.fallback_routes.len().saturating_add(1));
        routes.push(primary);
        for fallback in &self.config.fallback_routes {
            routes.push(fallback);
        }

        let mut last_error: Option<GatewayError> = None;
        for (idx, route) in routes.iter().enumerate() {
            let url = self.config.endpoint_url(route)?;
            let route_key = format!("{}/{}", route.provider.path_segment(), route.model_id);
            let request = GatewayHttpRequest {
                url: url.to_string(),
                route_key,
                headers: headers.clone(),
                body: body.clone(),
                timeout_ms: self.config.timeout_ms,
            };
            let is_last = idx.saturating_add(1) >= routes.len();
            match self.transport.post_json(&request) {
                Ok(response) if is_http_success(response.status) => {
                    let envelope: WorkersAiEnvelope<Res> = serde_json::from_str(&response.body)
                        .map_err(|err| {
                            GatewayError::Decode(format!(
                                "invalid JSON from {}: {err}",
                                request.route_key
                            ))
                        })?;
                    return Ok(envelope.result);
                }
                Ok(response) if is_retryable_status(response.status) && !is_last => {
                    last_error = Some(GatewayError::HttpStatus {
                        status: response.status,
                        url: request.url,
                        body: truncate_for_error(&response.body),
                    });
                }
                Ok(response) => {
                    return Err(GatewayError::HttpStatus {
                        status: response.status,
                        url: request.url,
                        body: truncate_for_error(&response.body),
                    });
                }
                Err(err) if !is_last => {
                    last_error = Some(err);
                }
                Err(err) => return Err(err),
            }
        }
        Err(last_error
            .unwrap_or_else(|| GatewayError::Transport("no gateway routes configured".to_owned())))
    }
}

fn enforce_fail_closed_verdict(
    classification: &ClassificationResult,
    extracted: &ExtractedPayload,
    policy: &VerificationPolicy,
    remote_verdict: VerificationVerdict,
) -> VerificationVerdict {
    if extracted.kind() != classification.primary_kind {
        return VerificationVerdict::RouteToInboxReview {
            reason: ReviewReason::ConflictingSignals,
            confidence: classification.calibrated_confidence,
        };
    }
    if classification.handwriting_detected == HandwritingPresence::Ambiguous
        || (classification.handwriting_detected == HandwritingPresence::Legible
            && classification.calibrated_confidence < policy.handwriting_review_threshold)
    {
        return VerificationVerdict::RouteToInboxReview {
            reason: ReviewReason::AmbiguousHandwriting,
            confidence: classification.calibrated_confidence,
        };
    }
    if classification.calibrated_confidence < policy.auto_admit_threshold {
        return VerificationVerdict::RouteToInboxReview {
            reason: ReviewReason::LowConfidence,
            confidence: classification.calibrated_confidence,
        };
    }
    remote_verdict
}

fn is_http_success(status: u16) -> bool {
    (200..300).contains(&status)
}

const fn is_retryable_status(status: u16) -> bool {
    matches!(status, 429 | 500 | 502 | 503 | 504)
}

fn truncate_for_error(body: &str) -> String {
    body.chars().take(240).collect()
}

fn encode_media_wire(media: &MultimodalMedia) -> EncodedMediaWire<'_> {
    EncodedMediaWire {
        media_type: &media.media_type,
        filename: &media.filename,
        sha256: sha256_hex(&media.bytes),
        base64_data: BASE64_STANDARD.encode(&media.bytes),
    }
}

const HEX_DIGITS: [u8; 16] = *b"0123456789abcdef";

/// Compute lowercase hex SHA-256 digest of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let hi = usize::from(byte >> 4);
        let lo = usize::from(byte & 0x0f);
        if let (Some(&high), Some(&low)) = (HEX_DIGITS.get(hi), HEX_DIGITS.get(lo)) {
            out.push(char::from(high));
            out.push(char::from(low));
        }
    }
    out
}
