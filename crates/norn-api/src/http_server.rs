use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use norn_cell::engine::SqlEngine;
use norn_kernel::authz::ActorKind;
use serde_json::json;
use subtle::ConstantTimeEq as _;
use zeroize::{Zeroize as _, ZeroizeOnDrop, Zeroizing};

use crate::policy::{LEGACY_STATIC_KEY_AUTH_METHOD, LocalActor};
use crate::principal::{Principal, STUDIO_ROLES, TokenVerifier};
use crate::refusal::Refusal;
use crate::route_table;
use crate::runtime::{CellRuntime, HttpRequest, HttpResponse};
use crate::scope::CellScope;

pub const HOST_AUDIENCE: &str = "norn-cell";

pub const DEV_TOKEN_ENV: &str = "NORN_DEV_TOKEN";

pub const MAX_BODY_BYTES: usize = route_table::LARGE_COMPUTE_MAX_BODY_BYTES;

const JWKS_REFRESH_INTERVAL: Duration = Duration::from_secs(300);
const JWKS_MAX_BYTES: u64 = 256 * 1024;
const OIDC_DISCOVERY_MAX_BYTES: u64 = 64 * 1024;
const MIN_TOKEN_BYTES: usize = 16;
const MAX_TOKEN_BYTES: usize = 4096;

pub fn install_post_quantum_tls_provider() {
    let _installed = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

#[must_use]
pub fn post_quantum_tls_config() -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .build()
}

#[must_use]
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    bool::from(left.ct_eq(right))
}

pub fn generate_random_hex_token() -> Result<String, String> {
    let mut bytes = Zeroizing::new([0_u8; 32]);
    getrandom::fill(&mut *bytes).map_err(|err| format!("randomness unavailable: {err}"))?;
    let mut out = String::with_capacity(64);
    for byte in &*bytes {
        use std::fmt::Write as _;
        let _written = write!(out, "{byte:02x}");
    }
    Ok(out)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ScopedTokenFile {
    org: String,
    env: String,
    token: String,
}

impl Drop for ScopedTokenFile {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

fn read_raw_token_file(path: &Path) -> Result<Zeroizing<String>, String> {
    use std::io::Read as _;

    let meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("cannot read token file `{}`: {err}", path.display()))?;
    if !meta.file_type().is_file() {
        return Err(format!(
            "token path `{}` is not a regular file",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = meta.permissions().mode();
        if mode & 0o077 != 0 {
            return Err(format!(
                "token file `{}` must be owner-only (0600), found mode {:o}",
                path.display(),
                mode & 0o777
            ));
        }
    }
    let limit = u64::try_from(MAX_TOKEN_BYTES).map_or(u64::MAX, |max| max.saturating_add(512));
    let mut raw = Zeroizing::new(String::new());
    std::fs::File::open(path)
        .and_then(|file| file.take(limit).read_to_string(&mut raw))
        .map_err(|err| format!("failed reading token file `{}`: {err}", path.display()))?;
    Ok(raw)
}

fn parse_token_line(path: &Path, raw: &str) -> Result<String, String> {
    let stripped = raw.strip_suffix('\n').unwrap_or(raw);
    let line = stripped.strip_suffix('\r').unwrap_or(stripped);
    if line.len() < MIN_TOKEN_BYTES
        || line.len() > MAX_TOKEN_BYTES
        || line
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err(format!(
            "token file `{}` must contain a single-line secret of {MIN_TOKEN_BYTES} to {MAX_TOKEN_BYTES} printable characters",
            path.display()
        ));
    }
    Ok(line.to_owned())
}

fn looks_like_scoped_token_json(trimmed: &str) -> bool {
    if !trimmed.starts_with('{') {
        return false;
    }
    if let Ok(map) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(trimmed) {
        return map.contains_key("org") || map.contains_key("env") || map.contains_key("token");
    }
    trimmed.contains("\"org\"")
        || trimmed.contains("\"env\"")
        || trimmed.contains("\"token\"")
        || trimmed.contains("\"\\u")
}

pub fn read_token_file(path: &Path) -> Result<String, String> {
    let raw = read_raw_token_file(path)?;
    parse_token_line(path, &raw)
}

pub fn read_scoped_token_file(path: &Path, scope: &CellScope) -> Result<String, String> {
    let raw = read_raw_token_file(path)?;
    let trimmed = raw.trim();
    if looks_like_scoped_token_json(trimmed) {
        let parsed: ScopedTokenFile = serde_json::from_str(trimmed).map_err(|err| {
            format!(
                "token file `{}` invalid scoped token JSON (expected {{\"org\",\"env\",\"token\"}}): {err}",
                path.display()
            )
        })?;
        if parsed.org != scope.org_id || parsed.env != scope.environment_id {
            return Err(format!(
                "token file `{}` is scoped to {}/{}, not {}/{}",
                path.display(),
                parsed.org,
                parsed.env,
                scope.org_id,
                scope.environment_id
            ));
        }
        return parse_token_line(path, &parsed.token);
    }
    parse_token_line(path, &raw)
}

pub struct StaticToken {
    path: PathBuf,
    scope: Option<CellScope>,
    secret: RwLock<Zeroizing<String>>,
}

impl StaticToken {
    pub fn load(path: &Path) -> Result<Self, String> {
        let secret = Zeroizing::new(read_token_file(path)?);
        Ok(Self {
            path: path.to_path_buf(),
            scope: None,
            secret: RwLock::new(secret),
        })
    }

    pub fn load_scoped(path: &Path, scope: CellScope) -> Result<Self, String> {
        let secret = Zeroizing::new(read_scoped_token_file(path, &scope)?);
        Ok(Self {
            path: path.to_path_buf(),
            scope: Some(scope),
            secret: RwLock::new(secret),
        })
    }

    pub fn reload(&self) -> Result<(), String> {
        let next = Zeroizing::new(match &self.scope {
            Some(scope) => read_scoped_token_file(&self.path, scope)?,
            None => read_token_file(&self.path)?,
        });
        let mut guard = self
            .secret
            .write()
            .map_err(|_poisoned| "token lock poisoned".to_owned())?;
        *guard = next;
        Ok(())
    }

    #[must_use]
    pub fn verify(&self, candidate: &str) -> bool {
        self.secret
            .read()
            .is_ok_and(|secret| constant_time_eq(secret.as_bytes(), candidate.as_bytes()))
    }

    fn admits(&self, scope: &CellScope) -> bool {
        self.scope.as_ref().is_none_or(|pinned| pinned == scope)
    }

    #[must_use]
    pub fn verify_for_scope(&self, candidate: &str, scope: &CellScope) -> bool {
        self.admits(scope) && self.verify(candidate)
    }
}

#[derive(Clone)]
enum JwksSource {
    ExplicitUrl(String),
    OidcDiscovery { discovery_url: String },
}

#[derive(serde::Deserialize)]
struct OidcDiscoveryDocument {
    issuer: String,
    jwks_uri: String,
}

fn validate_endpoint_url(raw: &str, label: &str, forbid_query: bool) -> Result<url::Url, String> {
    let parsed = url::Url::parse(raw).map_err(|err| format!("invalid {label} URL: {err}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!("{label} URL must not include credentials"));
    }
    if parsed.fragment().is_some() || (forbid_query && parsed.query().is_some()) {
        return Err(format!("{label} URL must not include a query or fragment"));
    }
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" => {
            let loopback = match parsed.host() {
                Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                None => false,
            };
            if loopback {
                Ok(parsed)
            } else {
                Err(format!(
                    "{label} URL must use https:// (plain http:// is allowed only for loopback)"
                ))
            }
        }
        other => Err(format!("{label} URL scheme `{other}` is not supported")),
    }
}

pub(crate) fn parse_oidc_discovery(expected_issuer: &str, body: &str) -> Result<String, String> {
    let doc: OidcDiscoveryDocument = serde_json::from_str(body)
        .map_err(|err| format!("invalid OIDC discovery document: {err}"))?;
    if doc.issuer != expected_issuer {
        return Err("OIDC discovery `issuer` does not match configured issuer".to_owned());
    }
    let jwks_uri = doc.jwks_uri.trim();
    if jwks_uri.is_empty() {
        return Err("OIDC discovery document missing `jwks_uri`".to_owned());
    }
    let _validated = validate_endpoint_url(jwks_uri, "OIDC jwks_uri", false)?;
    Ok(jwks_uri.to_owned())
}

pub struct JwksVerifier {
    source: JwksSource,
    issuer: String,
    audience: String,
    require_env: bool,
    cached: RwLock<Option<(Instant, Arc<TokenVerifier>)>>,
    sync_refresh: Mutex<()>,
    async_refresh: tokio::sync::Mutex<()>,
}

impl JwksVerifier {
    pub fn new(jwks_url: String, issuer: String, audience: String) -> Result<Self, String> {
        if jwks_url.trim().is_empty() || issuer.trim().is_empty() || audience.trim().is_empty() {
            return Err("jwks_url, issuer, and audience must be non-empty".to_owned());
        }
        let _validated = validate_endpoint_url(&jwks_url, "jwks_url", false)?;
        Ok(Self {
            source: JwksSource::ExplicitUrl(jwks_url),
            issuer,
            audience,
            require_env: false,
            cached: RwLock::new(None),
            sync_refresh: Mutex::new(()),
            async_refresh: tokio::sync::Mutex::new(()),
        })
    }

    pub fn from_oidc_issuer(issuer: String, audience: String) -> Result<Self, String> {
        if issuer.trim().is_empty() || audience.trim().is_empty() {
            return Err("issuer and audience must be non-empty".to_owned());
        }
        let _validated = validate_endpoint_url(&issuer, "OIDC issuer", true)?;
        let discovery_url = format!(
            "{}/.well-known/openid-configuration",
            issuer.trim_end_matches('/')
        );
        Ok(Self {
            source: JwksSource::OidcDiscovery { discovery_url },
            issuer,
            audience,
            require_env: false,
            cached: RwLock::new(None),
            sync_refresh: Mutex::new(()),
            async_refresh: tokio::sync::Mutex::new(()),
        })
    }

    #[must_use]
    pub const fn with_environment_scope(mut self) -> Self {
        self.require_env = true;
        self
    }

    pub fn verify(
        &self,
        token: &str,
        scope: &CellScope,
        now_secs: u64,
    ) -> Result<Principal, Refusal> {
        let verifier = self.current_verifier()?;
        verifier.principal(token, scope, now_secs)
    }

    pub async fn verify_async(
        &self,
        token: &str,
        scope: &CellScope,
        now_secs: u64,
    ) -> Result<Principal, Refusal> {
        let verifier = self.current_verifier_async().await?;
        verifier.principal(token, scope, now_secs)
    }

    fn cached_fresh(&self) -> Option<Arc<TokenVerifier>> {
        let guard = self.cached.read().ok()?;
        let (fetched, verifier) = guard.as_ref()?;
        (fetched.elapsed() < JWKS_REFRESH_INTERVAL).then(|| Arc::clone(verifier))
    }

    fn fetch_verifier_sync(
        source: &JwksSource,
        issuer: &str,
        audience: &str,
        require_env: bool,
    ) -> Result<Arc<TokenVerifier>, Refusal> {
        let jwks_url = match source {
            JwksSource::ExplicitUrl(url) => url.clone(),
            JwksSource::OidcDiscovery { discovery_url } => {
                let discovery_body = fetch_http_text(discovery_url, OIDC_DISCOVERY_MAX_BYTES)
                    .map_err(|_err| unauthenticated())?;
                parse_oidc_discovery(issuer, &discovery_body).map_err(|_err| unauthenticated())?
            }
        };
        let body = fetch_http_text(&jwks_url, JWKS_MAX_BYTES).map_err(|_err| unauthenticated())?;
        let verifier = TokenVerifier::from_jwks(issuer, audience, &body, &STUDIO_ROLES)
            .map(|verifier| {
                if require_env {
                    verifier.with_environment_scope()
                } else {
                    verifier
                }
            })
            .map_err(|_err| unauthenticated())?;
        Ok(Arc::new(verifier))
    }

    fn store_cached(&self, verifier: &Arc<TokenVerifier>) {
        if let Ok(mut guard) = self.cached.write() {
            *guard = Some((Instant::now(), Arc::clone(verifier)));
        }
    }

    fn current_verifier(&self) -> Result<Arc<TokenVerifier>, Refusal> {
        if let Some(verifier) = self.cached_fresh() {
            return Ok(verifier);
        }
        let _singleflight = self
            .sync_refresh
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(verifier) = self.cached_fresh() {
            return Ok(verifier);
        }
        let verifier = Self::fetch_verifier_sync(
            &self.source,
            &self.issuer,
            &self.audience,
            self.require_env,
        )?;
        self.store_cached(&verifier);
        Ok(verifier)
    }

    async fn current_verifier_async(&self) -> Result<Arc<TokenVerifier>, Refusal> {
        if let Some(verifier) = self.cached_fresh() {
            return Ok(verifier);
        }
        let _singleflight = self.async_refresh.lock().await;
        if let Some(verifier) = self.cached_fresh() {
            return Ok(verifier);
        }
        let source = self.source.clone();
        let issuer = self.issuer.clone();
        let audience = self.audience.clone();
        let require_env = self.require_env;
        let verifier = tokio::task::spawn_blocking(move || {
            Self::fetch_verifier_sync(&source, &issuer, &audience, require_env)
        })
        .await
        .map_err(|_join| unauthenticated())??;
        self.store_cached(&verifier);
        Ok(verifier)
    }
}

fn jwks_http_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .tls_config(post_quantum_tls_config())
            .timeout_global(Some(Duration::from_secs(10)))
            .max_redirects(0)
            .build()
            .into()
    })
}

fn fetch_http_text(url: &str, max_bytes: u64) -> Result<String, String> {
    use std::io::Read as _;
    let mut response = jwks_http_agent()
        .get(url)
        .call()
        .map_err(|err| format!("HTTP fetch failed: {err}"))?;
    let mut buf = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|err| format!("HTTP read failed: {err}"))?;
    if u64::try_from(buf.len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(format!("response exceeded {max_bytes}-byte limit"));
    }
    String::from_utf8(buf).map_err(|err| format!("response is not UTF-8: {err}"))
}

pub struct ResolvedCaller {
    pub actor: Option<LocalActor>,
    pub via_jwt: bool,
}

impl ResolvedCaller {
    fn signed(principal: &Principal) -> Self {
        Self {
            actor: Some(LocalActor::from_principal(principal)),
            via_jwt: true,
        }
    }
}

pub struct PrincipalResolver {
    pub dev_token: Option<String>,
    pub static_token: Option<StaticToken>,
    pub jwks: Option<JwksVerifier>,
}

impl Drop for PrincipalResolver {
    fn drop(&mut self) {
        self.dev_token.zeroize();
    }
}

impl ZeroizeOnDrop for PrincipalResolver {}

impl PrincipalResolver {
    #[must_use]
    pub const fn dev(token: String) -> Self {
        Self {
            dev_token: Some(token),
            static_token: None,
            jwks: None,
        }
    }

    pub fn serve(
        static_token: Option<StaticToken>,
        jwks: Option<JwksVerifier>,
    ) -> Result<Self, String> {
        if static_token.is_none() && jwks.is_none() {
            return Err(
                "configure --oidc-issuer, --jwks-url with --issuer, or legacy --token-file (fail-closed auth)"
                    .to_owned(),
            );
        }
        Ok(Self {
            dev_token: None,
            static_token,
            jwks,
        })
    }

    #[must_use]
    pub fn accepts_unverified_callers(&self, scope: &CellScope) -> bool {
        self.dev_token.is_some()
            || self
                .static_token
                .as_ref()
                .is_some_and(|token| token.admits(scope))
    }

    #[must_use]
    pub fn dispatch_guest<E: SqlEngine>(
        &self,
        runtime: &CellRuntime<E>,
        req: &HttpRequest,
    ) -> HttpResponse {
        let verifier = self
            .jwks
            .as_ref()
            .filter(|_| crate::guest::routes::bearer(req).is_ok())
            .and_then(|jwks| jwks.current_verifier().ok());
        crate::guest::dispatch(runtime, req, verifier.as_deref(), &wall_clock_ms)
    }

    pub async fn resolve_async(
        &self,
        req: &HttpRequest,
        scope: &CellScope,
        now_secs: u64,
    ) -> Result<Option<LocalActor>, Refusal> {
        self.resolve_caller_async(req, scope, now_secs)
            .await
            .map(|caller| caller.actor)
    }

    pub async fn resolve_caller_async(
        &self,
        req: &HttpRequest,
        scope: &CellScope,
        now_secs: u64,
    ) -> Result<ResolvedCaller, Refusal> {
        match self.presented(req, scope)? {
            Presented::Asserted(actor) => Ok(ResolvedCaller {
                actor,
                via_jwt: false,
            }),
            Presented::Signed(jwks, token) => {
                let principal = jwks.verify_async(token, scope, now_secs).await?;
                Ok(ResolvedCaller::signed(&principal))
            }
        }
    }

    pub fn resolve(
        &self,
        req: &HttpRequest,
        scope: &CellScope,
        now_secs: u64,
    ) -> Result<Option<LocalActor>, Refusal> {
        self.resolve_caller(req, scope, now_secs)
            .map(|caller| caller.actor)
    }

    pub fn resolve_caller(
        &self,
        req: &HttpRequest,
        scope: &CellScope,
        now_secs: u64,
    ) -> Result<ResolvedCaller, Refusal> {
        match self.presented(req, scope)? {
            Presented::Asserted(actor) => Ok(ResolvedCaller {
                actor,
                via_jwt: false,
            }),
            Presented::Signed(jwks, token) => {
                let principal = jwks.verify(token, scope, now_secs)?;
                Ok(ResolvedCaller::signed(&principal))
            }
        }
    }

    fn presented<'a>(
        &'a self,
        req: &'a HttpRequest,
        scope: &CellScope,
    ) -> Result<Presented<'a>, Refusal> {
        validate_headers(req)?;
        let bearer = req.header("authorization").and_then(|raw| {
            raw.strip_prefix("Bearer ")
                .or_else(|| raw.strip_prefix("bearer "))
        });
        let presented = bearer.or_else(|| req.header("x-norn-dev-token"));
        if let Some(secret) = &self.dev_token {
            return match presented {
                Some(token) if constant_time_eq(secret.as_bytes(), token.as_bytes()) => {
                    Ok(Presented::Asserted(extract_header_actor(req)?))
                }
                Some(_) | None => Err(unauthenticated()),
            };
        }
        if let Some(shared) = &self.static_token
            && let Some(token) = presented
            && shared.verify_for_scope(token, scope)
        {
            let mut actor = extract_header_actor(req)?
                .map(|actor| actor.with_auth_method(LEGACY_STATIC_KEY_AUTH_METHOD));
            if self.jwks.is_some()
                && let Some(actor) = &mut actor
            {
                actor.actor_kind = named_kind(&actor.user_id).ok_or_else(|| {
                    Refusal::invalid(
                        "this server also accepts signed tokens, so x-norn-actor must be the full id a signed token gives: `user:<id>` or `service:<id>`",
                    )
                })?;
                if !actor.is_valid() {
                    return Err(Refusal::invalid(
                        "a service cannot act for a record, so leave out the x-norn-represents headers",
                    ));
                }
            }
            return Ok(Presented::Asserted(actor));
        }
        let (Some(jwks), Some(token)) = (&self.jwks, bearer) else {
            return Err(unauthenticated());
        };
        if [
            "x-norn-actor",
            "x-norn-roles",
            "x-norn-represents-type",
            "x-norn-represents-key",
        ]
        .iter()
        .any(|name| req.header(name).is_some())
        {
            return Err(Refusal::invalid(
                "JWT requests may not also carry x-norn-actor/x-norn-roles headers",
            ));
        }
        Ok(Presented::Signed(jwks, token))
    }
}

enum Presented<'a> {
    Asserted(Option<LocalActor>),
    Signed(&'a JwksVerifier, &'a str),
}

fn named_kind(actor: &str) -> Option<ActorKind> {
    let (kind, id) = actor.split_once(':')?;
    let kind = match kind {
        "user" => ActorKind::User,
        "service" => ActorKind::Service,
        _ => return None,
    };
    (!id.is_empty() && id == id.trim()).then_some(kind)
}

fn unauthenticated() -> Refusal {
    Refusal::new(
        StatusCode::UNAUTHORIZED,
        "auth.unauthenticated",
        "authentication required",
        "supply a valid host bearer token or dev session token",
    )
}

pub fn validate_headers(req: &HttpRequest) -> Result<(), Refusal> {
    for name in [
        "authorization",
        "x-norn-dev-token",
        "x-norn-actor",
        "x-norn-roles",
        "x-norn-represents-type",
        "x-norn-represents-key",
    ] {
        if req.headers.get(name).is_some_and(|vals| vals.len() > 1) {
            return Err(Refusal::invalid(format!("duplicate `{name}` header")));
        }
    }
    if req.header("authorization").is_some() && req.header("x-norn-dev-token").is_some() {
        return Err(Refusal::invalid(
            "supply either Authorization or x-norn-dev-token, not both",
        ));
    }
    Ok(())
}

fn extract_header_actor(req: &HttpRequest) -> Result<Option<LocalActor>, Refusal> {
    let actor = req.header("x-norn-actor").map(str::trim);
    let roles_raw = req.header("x-norn-roles");
    let rep_type = req.header("x-norn-represents-type").map(str::trim);
    let rep_key = req.header("x-norn-represents-key").map(str::trim);
    if rep_type.is_some() != rep_key.is_some() {
        return Err(Refusal::invalid(
            "x-norn-represents-type and x-norn-represents-key must appear together",
        ));
    }
    match (actor, roles_raw) {
        (None, None) => {
            if rep_type.is_some() {
                return Err(Refusal::invalid(
                    "x-norn-represents-* requires x-norn-actor and x-norn-roles",
                ));
            }
            Ok(None)
        }
        (Some(user_id), Some(roles_str)) => {
            let roles: Vec<String> = roles_str
                .split(',')
                .map(|r| r.trim().to_owned())
                .filter(|r| !r.is_empty())
                .collect();
            let mut local = LocalActor::new(user_id, roles);
            if let (Some(ty), Some(key)) = (rep_type, rep_key) {
                local = local.representing(norn_ir::entitlement::ObjectRef {
                    object_type: norn_ir::ObjectTypeName(ty.to_owned()),
                    key: key.to_owned(),
                });
            }
            if !local.is_valid() {
                return Err(Refusal::invalid("invalid actor or roles header"));
            }
            Ok(Some(local))
        }
        _ => Err(Refusal::invalid(
            "x-norn-actor and x-norn-roles must appear together",
        )),
    }
}

pub struct ServerState<E: SqlEngine> {
    pub runtime: Arc<CellRuntime<E>>,
    pub resolver: Arc<PrincipalResolver>,
    pub ready: AtomicBool,
    pub shutdown: Arc<tokio::sync::Notify>,
    pub live_clock: bool,
    timer_wake: Arc<(Mutex<()>, Condvar)>,
}

impl<E: SqlEngine> ServerState<E> {
    #[must_use]
    pub fn new(
        runtime: Arc<CellRuntime<E>>,
        resolver: Arc<PrincipalResolver>,
        live_clock: bool,
    ) -> Self {
        Self {
            runtime,
            resolver,
            ready: AtomicBool::new(true),
            shutdown: Arc::new(tokio::sync::Notify::new()),
            live_clock,
            timer_wake: Arc::new((Mutex::new(()), Condvar::new())),
        }
    }

    pub fn begin_shutdown(&self) {
        self.ready.store(false, Ordering::Release);
        self.shutdown.notify_waiters();
        self.timer_wake.1.notify_all();
    }

    #[must_use]
    pub fn handle(&self, req: &HttpRequest) -> HttpResponse {
        if self.live_clock
            && let Some(now_ms) = wall_clock_ms()
        {
            let _advanced = self.runtime.advance_clock_to(now_ms);
        }
        if req.path == "/healthz" {
            return self.runtime.dispatch(req, None);
        }
        if req.path == "/readyz" {
            if !self.ready.load(Ordering::Acquire) {
                return HttpResponse::json(
                    503,
                    json!({ "ready": false, "reason": "shutting_down" }).to_string(),
                );
            }
            return self.runtime.dispatch(req, None);
        }
        if req.path.starts_with("/v1/guest/") {
            return self.resolver.dispatch_guest(&self.runtime, req);
        }
        let now_secs = Duration::from_millis(self.runtime.clock_ms()).as_secs();
        let actor = match self.resolver.resolve(req, self.runtime.scope(), now_secs) {
            Ok(actor) => actor,
            Err(refusal) => return HttpResponse::refusal(&refusal),
        };
        if self
            .runtime
            .next_due_timer()
            .ok()
            .flatten()
            .is_some_and(|due| due <= self.runtime.clock_ms())
        {
            let _work = self.runtime.run_due_timers();
        }
        let response = self.runtime.dispatch(req, actor.as_ref());
        if req.method != "GET" && req.method != "HEAD" {
            self.timer_wake.1.notify_all();
        }
        response
    }
}

pub fn router<E: SqlEngine + Send + 'static>(state: Arc<ServerState<E>>) -> Router {
    wire_router(state)
}

pub(crate) trait WireHost: Send + Sync + 'static {
    const STRICT_TEXT_HEADERS: bool;
    const MAX_BODY_BYTES: usize = usize::MAX;
    fn respond(&self, request: &HttpRequest) -> HttpResponse;
}

impl<E: SqlEngine + Send + 'static> WireHost for ServerState<E> {
    const STRICT_TEXT_HEADERS: bool = false;

    fn respond(&self, request: &HttpRequest) -> HttpResponse {
        self.handle(request)
    }
}

pub(crate) fn wire_router<H: WireHost>(state: Arc<H>) -> Router {
    Router::new()
        .fallback(any(axum_dispatch::<H>))
        .with_state(state)
}

pub fn validate_reveal_headers(
    method: &str,
    path: &str,
    headers: &HeaderMap,
) -> Result<(), Refusal> {
    if method == "POST"
        && path.starts_with("/v1/objects/")
        && (path.ends_with(":reveal") || path.ends_with("/reveal"))
    {
        let mut pins = headers.get_all(http::header::IF_MATCH).iter();
        if pins.next().is_some_and(|pin| pin.to_str().is_err()) || pins.next().is_some() {
            return Err(Refusal::invalid("If-Match must be one ASCII header"));
        }
    }
    Ok(())
}

async fn axum_dispatch<H: WireHost>(State(state): State<Arc<H>>, request: Request) -> Response {
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or_default().to_owned();
    if let Err(refusal) = validate_reveal_headers(&method, &path, request.headers()) {
        return into_axum_response(HttpResponse::refusal(&refusal));
    }
    let max_body = route_table::http_body_bytes(&method, &path).min(H::MAX_BODY_BYTES);
    let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, value) in request.headers() {
        if let Ok(text) = value.to_str() {
            headers
                .entry(name.as_str().to_ascii_lowercase())
                .or_default()
                .push(text.to_owned());
        } else if H::STRICT_TEXT_HEADERS {
            return StatusCode::BAD_REQUEST.into_response();
        }
    }
    let body_bytes: Bytes = match axum::body::to_bytes(request.into_body(), max_body).await {
        Ok(bytes) => bytes,
        Err(_err) => {
            let refusal = Refusal::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request.body_too_large",
                "request body exceeds limit",
                format!("maximum allowed body is {max_body} bytes"),
            );
            return into_axum_response(HttpResponse::refusal(&refusal));
        }
    };
    let Ok(body) = String::from_utf8(Vec::from(body_bytes)) else {
        return into_axum_response(HttpResponse::refusal(&Refusal::invalid(
            "request body must be valid UTF-8",
        )));
    };
    let http_req = HttpRequest {
        method,
        path,
        query,
        headers,
        body,
    };
    let resp = tokio::task::spawn_blocking(move || state.respond(&http_req))
        .await
        .unwrap_or_else(|_| HttpResponse::refusal(&Refusal::host("handler panicked")));
    into_axum_response(resp)
}

fn into_axum_response(resp: HttpResponse) -> Response {
    let status = StatusCode::from_u16(resp.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut header_map = HeaderMap::new();
    for (k, v) in resp.headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&v),
        ) {
            header_map.append(name, val);
        }
    }
    (status, header_map, resp.body).into_response()
}

pub fn serve_blocking<E: SqlEngine + Send + 'static>(
    addr: SocketAddr,
    state: Arc<ServerState<E>>,
) -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to build tokio runtime: {err}"))?;
    rt.block_on(serve_async(addr, state))
}

pub async fn serve_async<E: SqlEngine + Send + 'static>(
    addr: SocketAddr,
    state: Arc<ServerState<E>>,
) -> Result<(), String> {
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|err| format!("failed to bind {addr}: {err}"))?;
    let wake_task = state.live_clock.then(|| {
        let wake_state = Arc::clone(&state);
        tokio::task::spawn_blocking(move || run_timer_wake_loop(&wake_state))
    });
    let app = router(Arc::clone(&state));
    let shutdown = Arc::clone(&state.shutdown);
    let served = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.notified().await;
        })
        .await
        .map_err(|err| format!("HTTP server error: {err}"));
    state.begin_shutdown();
    if let Some(handle) = wake_task {
        let _joined = handle.await;
    }
    served
}

fn run_timer_wake_loop<E: SqlEngine>(state: &ServerState<E>) {
    const IDLE_POLL: Duration = Duration::from_secs(1);
    while state.ready.load(Ordering::Acquire) {
        if let Some(now_ms) = wall_clock_ms() {
            let _advanced = state.runtime.advance_clock_to(now_ms);
        }
        let now_ms = state.runtime.clock_ms();
        let next = match state.runtime.next_due_timer() {
            Ok(Some(due)) if due <= now_ms => state
                .runtime
                .run_due_timers()
                .ok()
                .and_then(|work| work.next),
            Ok(next) => next,
            Err(_) => None,
        };
        let wait = next.map_or(IDLE_POLL, |due| {
            Duration::from_millis(due.saturating_sub(state.runtime.clock_ms())).min(IDLE_POLL)
        });
        if wait.is_zero()
            || matches!(
                state.runtime.prove_next_records(),
                Ok(norn_cell::ProofStep::More | norn_cell::ProofStep::Counted)
            )
        {
            continue;
        }
        let Ok(guard) = state.timer_wake.0.lock() else {
            break;
        };
        if !state.ready.load(Ordering::Acquire) {
            break;
        }
        let _waited = state.timer_wake.1.wait_timeout(guard, wait);
    }
}

#[allow(
    clippy::disallowed_methods,
    reason = "the HTTP server is the trusted host boundary that supplies live wall time"
)]
#[must_use]
pub fn wall_clock_ms() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::authz::{AccessRequest, Authorizer as _, Operation};
    use crate::policy::{PolicyEngine, with_actor};

    #[test]
    fn reveal_never_drops_duplicate_or_non_ascii_version_headers()
    -> Result<(), http::header::InvalidHeaderValue> {
        for path in ["/v1/objects/T/one/reveal", "/v1/objects/T/one:reveal"] {
            let mut headers = HeaderMap::new();
            let pin = HeaderValue::from_static("\"1\"");
            headers.append("If-Match", pin.clone());
            assert!(validate_reveal_headers("POST", path, &headers).is_ok());
            headers.append("if-match", pin);
            assert!(validate_reveal_headers("POST", path, &headers).is_err());
            headers.insert("if-match", HeaderValue::from_bytes(b"\xff")?);
            assert!(validate_reveal_headers("POST", path, &headers).is_err());
            assert!(validate_reveal_headers("POST", "/v2/actions/submit", &headers).is_ok());
        }
        Ok(())
    }

    #[test]
    fn constant_time_eq_handles_equal_differing_and_length_mismatch() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"secret-token-1234", b"secret-token-1234"));
        assert!(!constant_time_eq(
            b"secret-token-1234",
            b"secret-token-1235"
        ));
        assert!(!constant_time_eq(b"short", b"longer-secret"));
    }

    #[test]
    fn static_token_load_verify_and_reload() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("token.txt");
        let first = "first-operator-token-0123456789";
        let second = "second-operator-token-9876543210";
        std::fs::write(&path, format!("{first}\n"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        let token = StaticToken::load(&path)?;
        assert!(token.verify(first));
        assert!(!token.verify(second));

        std::fs::write(&path, format!("{second}\n"))?;
        token.reload()?;
        assert!(!token.verify(first));
        assert!(token.verify(second));

        let headers = [
            ("authorization", format!("Bearer {second}")),
            ("x-norn-actor", "c1".to_owned()),
            ("x-norn-roles", "cashier".to_owned()),
        ];
        let request = HttpRequest {
            method: "GET".to_owned(),
            path: "/v1/objects".to_owned(),
            query: String::new(),
            headers: headers
                .map(|(name, value)| (name.to_owned(), vec![value]))
                .into(),
            body: String::new(),
        };
        let scope = CellScope {
            org_id: "org-1".to_owned(),
            environment_id: "env-1".to_owned(),
        };
        let resolver = PrincipalResolver::serve(Some(token), None)?;
        assert!(matches!(
            resolver.resolve(&request, &scope, 0),
            Ok(Some(actor)) if !actor.verified
        ));
        Ok(())
    }

    #[test]
    fn a_shared_token_names_people_as_signed_tokens_do_when_both_are_accepted()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("token.txt");
        let secret = "shared-operator-token-0123456789";
        std::fs::write(&path, format!("{secret}\n"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        let scope = CellScope {
            org_id: "org-1".to_owned(),
            environment_id: "env-1".to_owned(),
        };
        let alone = PrincipalResolver::serve(Some(StaticToken::load(&path)?), None)?;
        let both = PrincipalResolver::serve(
            Some(StaticToken::load(&path)?),
            Some(JwksVerifier::new(
                "https://idp.example.com/jwks".to_owned(),
                "https://idp.example.com".to_owned(),
                HOST_AUDIENCE.to_owned(),
            )?),
        )?;
        let parts = &["", "x", ":", "user:", "service:", "User:", " "];
        for name in parts.iter().flat_map(|a| {
            parts
                .iter()
                .flat_map(move |b| parts.iter().map(move |c| format!("{a}{b}{c}")))
        }) {
            let request = HttpRequest {
                method: "GET".to_owned(),
                path: "/v1/objects".to_owned(),
                query: String::new(),
                headers: [
                    ("authorization", format!("Bearer {secret}")),
                    ("x-norn-actor", name.clone()),
                    ("x-norn-roles", "cashier".to_owned()),
                ]
                .map(|(header, value)| (header.to_owned(), vec![value]))
                .into(),
                body: String::new(),
            };
            let resolved = |resolver: &PrincipalResolver| {
                resolver
                    .resolve(&request, &scope, 0)
                    .ok()
                    .flatten()
                    .map(|actor| (actor.user_id, actor.actor_kind))
            };
            let trimmed = name.trim();
            assert_eq!(
                resolved(&alone),
                (!trimmed.is_empty()).then(|| (trimmed.to_owned(), ActorKind::User))
            );
            assert_eq!(
                resolved(&both),
                resolved(&alone).and_then(|(id, _)| {
                    let (kind, rest) = id.split_once(':')?;
                    let kind = match kind {
                        "user" => ActorKind::User,
                        "service" => ActorKind::Service,
                        _ => return None,
                    };
                    (!rest.is_empty() && !rest.starts_with(' ')).then_some((id, kind))
                })
            );
        }
        Ok(())
    }

    #[test]
    fn dev_resolver_verifies_token_in_constant_time() {
        let secret = "dev-session-token-0123456789abcdef";
        let resolver = PrincipalResolver::dev(secret.to_owned());
        let scope = CellScope {
            org_id: "org-1".to_owned(),
            environment_id: "env-1".to_owned(),
        };
        let mut headers = BTreeMap::new();
        headers.insert("authorization".to_owned(), vec![format!("Bearer {secret}")]);
        let ok_req = HttpRequest {
            method: "GET".to_owned(),
            path: "/v1/objects".to_owned(),
            query: String::new(),
            headers,
            body: String::new(),
        };
        assert!(matches!(resolver.resolve(&ok_req, &scope, 0), Ok(None)));
        let mut asserted = ok_req;
        for (name, value) in [("x-norn-actor", "c1"), ("x-norn-roles", "cashier")] {
            asserted
                .headers
                .insert(name.to_owned(), vec![value.to_owned()]);
        }
        assert!(matches!(
            resolver.resolve(&asserted, &scope, 0),
            Ok(Some(actor)) if !actor.verified
        ));

        let mut bad_headers = BTreeMap::new();
        bad_headers.insert(
            "authorization".to_owned(),
            vec!["Bearer wrong-session-token-0123456789".to_owned()],
        );
        let bad_req = HttpRequest {
            method: "GET".to_owned(),
            path: "/v1/objects".to_owned(),
            query: String::new(),
            headers: bad_headers,
            body: String::new(),
        };
        assert!(resolver.resolve(&bad_req, &scope, 0).is_err());
    }

    #[test]
    fn post_quantum_tls_prefers_x25519_mlkem768() {
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let first_group = provider.kx_groups.first().map(|group| group.name());
        assert_eq!(first_group, Some(rustls::NamedGroup::X25519MLKEM768));
        let _config = post_quantum_tls_config();
    }

    #[test]
    fn oidc_discovery_enforces_https_and_exact_issuer_match() {
        assert!(
            JwksVerifier::from_oidc_issuer(
                "https://idp.example.com/tenant".to_owned(),
                HOST_AUDIENCE.to_owned(),
            )
            .is_ok()
        );
        assert!(
            JwksVerifier::from_oidc_issuer(
                "http://127.0.0.1:8080/issuer".to_owned(),
                HOST_AUDIENCE.to_owned(),
            )
            .is_ok()
        );
        assert!(
            JwksVerifier::from_oidc_issuer(
                "http://idp.example.com".to_owned(),
                HOST_AUDIENCE.to_owned(),
            )
            .is_err()
        );
        assert!(
            JwksVerifier::from_oidc_issuer(
                "https://idp.example.com?foo=bar".to_owned(),
                HOST_AUDIENCE.to_owned(),
            )
            .is_err()
        );
        assert!(
            JwksVerifier::from_oidc_issuer(
                "https://user:pass@idp.example.com".to_owned(),
                HOST_AUDIENCE.to_owned(),
            )
            .is_err()
        );

        let valid = r#"{"issuer":"https://idp.example.com","jwks_uri":"https://idp.example.com/.well-known/jwks.json"}"#;
        assert_eq!(
            parse_oidc_discovery("https://idp.example.com", valid).as_deref(),
            Ok("https://idp.example.com/.well-known/jwks.json")
        );
        assert!(parse_oidc_discovery("https://idp.example.com/", valid).is_err());
        let insecure_jwks =
            r#"{"issuer":"https://idp.example.com","jwks_uri":"http://idp.example.com/jwks.json"}"#;
        assert!(parse_oidc_discovery("https://idp.example.com", insecure_jwks).is_err());
    }

    #[test]
    fn legacy_static_key_actors_cannot_approve_decisions() {
        let engine = PolicyEngine::new();
        let scope = CellScope {
            org_id: "org_a".to_owned(),
            environment_id: "prod".to_owned(),
        };
        let roles = vec!["owner".to_owned(), "admin".to_owned()];
        let legacy = LocalActor::new("service:legacy", roles.clone())
            .with_auth_method(LEGACY_STATIC_KEY_AUTH_METHOD);
        let oidc_user = LocalActor::new("user:alice", roles).with_auth_method("oauth");
        let legacy_decision = with_actor(Some(&legacy), || {
            engine.authorize(&AccessRequest {
                scope: &scope,
                actor: Some(&legacy.user_id),
                operation: Operation::Decide {
                    roles: vec!["owner".to_owned()],
                    law: None,
                },
            })
        });
        assert!(legacy_decision.is_err());
        for actor in [&legacy, &oidc_user] {
            for operation in [Operation::QueryStorage, Operation::ManageStorage] {
                let allowed = with_actor(Some(actor), || {
                    engine.authorize(&AccessRequest {
                        scope: &scope,
                        actor: Some(&actor.user_id),
                        operation,
                    })
                })
                .is_ok();
                assert_eq!(allowed, actor == &oidc_user);
            }
        }
        let oidc_decision = with_actor(Some(&oidc_user), || {
            engine.authorize(&AccessRequest {
                scope: &scope,
                actor: Some(&oidc_user.user_id),
                operation: Operation::Decide {
                    roles: vec!["owner".to_owned()],
                    law: None,
                },
            })
        });
        assert!(oidc_decision.is_ok());
    }
}
