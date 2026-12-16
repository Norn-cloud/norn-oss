#![doc = " Single Axum HTTP/1.1 server and [`PrincipalResolver`] shared by `norn dev`"]
#![doc = " and `norn serve`."]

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
use serde_json::json;
use subtle::ConstantTimeEq as _;
use zeroize::{Zeroize as _, ZeroizeOnDrop, Zeroizing};

use crate::policy::{LEGACY_STATIC_KEY_AUTH_METHOD, LocalActor};
use crate::principal::{Principal, STUDIO_ROLES, TokenVerifier};
use crate::refusal::Refusal;
use crate::route_table;
use crate::runtime::{CellRuntime, HttpRequest, HttpResponse};
use crate::scope::CellScope;

#[doc = " Default audience claim expected for hosted JWTs."]
pub const HOST_AUDIENCE: &str = "norn-cell";

#[doc = " Environment variable holding an optional dev session secret."]
pub const DEV_TOKEN_ENV: &str = "NORN_DEV_TOKEN";

#[doc = " Default maximum request body size when a route has no larger cap (2 MiB)."]
pub const MAX_BODY_BYTES: usize = route_table::LARGE_COMPUTE_MAX_BODY_BYTES;

const JWKS_REFRESH_INTERVAL: Duration = Duration::from_secs(300);
const JWKS_MAX_BYTES: u64 = 256 * 1024;
const OIDC_DISCOVERY_MAX_BYTES: u64 = 64 * 1024;
const MIN_TOKEN_BYTES: usize = 16;
const MAX_TOKEN_BYTES: usize = 4096;

#[doc = " Install `rustls`'s `aws-lc-rs` crypto provider (with `prefer-post-quantum` /"]
#[doc = " `X25519MLKEM768`, FIPS 203 preferred ahead of classical TLS 1.3 key exchange"]
#[doc = " groups) as the process-wide default provider if none is installed yet."]
pub fn install_post_quantum_tls_provider() {
    let _installed = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

#[doc = " Build a `ureq` TLS configuration backed by `rustls` + `aws-lc-rs` preferring"]
#[doc = " hybrid post-quantum TLS 1.3 key exchange (`X25519MLKEM768`, FIPS 203)."]
#[must_use]
pub fn post_quantum_tls_config() -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .build()
}

#[doc = " Constant-time byte comparison for static bearer and dev session secrets."]
#[must_use]
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    bool::from(left.ct_eq(right))
}

#[doc = " Generate a 32-byte (64-hex-char) cryptographically random session secret."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Fails if OS randomness is unavailable."]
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

#[doc = " Read an owner-only single-line secret token file (`0600` on Unix, >= 16 non-whitespace bytes)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Refuses directories, symlinks, group/world-accessible files, or malformed secrets."]
pub fn read_token_file(path: &Path) -> Result<String, String> {
    let raw = read_raw_token_file(path)?;
    parse_token_line(path, &raw)
}

#[doc = " Read an operator token file bound to `scope` (`(org, env)`)."]
#[doc = ""]
#[doc = " Accepts either a plain single-line secret (backwards-compatible with"]
#[doc = " `openssl rand -hex 32`) or an explicit scope-pinned JSON document"]
#[doc = " `{\"org\":\"<org>\",\"env\":\"<env>\",\"token\":\"<secret>\"}`; a scoped file whose"]
#[doc = " `org` or `env` differs from `scope` is refused fail-closed."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Refuses non-regular or group/world-accessible files, malformed JSON, scope"]
#[doc = " mismatches, or invalid secret lines."]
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

#[doc = " Reloadable owner-only static bearer secret, optionally pinned to one `(org, env)` scope."]
pub struct StaticToken {
    path: PathBuf,
    scope: Option<CellScope>,
    secret: RwLock<Zeroizing<String>>,
}

impl StaticToken {
    #[doc = " Load an unscoped plain static token from `path`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Fails if `path` fails [`read_token_file`]."]
    pub fn load(path: &Path) -> Result<Self, String> {
        let secret = Zeroizing::new(read_token_file(path)?);
        Ok(Self {
            path: path.to_path_buf(),
            scope: None,
            secret: RwLock::new(secret),
        })
    }

    #[doc = " Load a static token pinned to `scope` (`(org, env)`), accepting either a"]
    #[doc = " plain secret or a scope-checked JSON token file."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Fails if `path` fails [`read_scoped_token_file`]."]
    pub fn load_scoped(path: &Path, scope: CellScope) -> Result<Self, String> {
        let secret = Zeroizing::new(read_scoped_token_file(path, &scope)?);
        Ok(Self {
            path: path.to_path_buf(),
            scope: Some(scope),
            secret: RwLock::new(secret),
        })
    }

    #[doc = " Reload the token from disk (used on `SIGHUP`), enforcing the same scope"]
    #[doc = " pin when loaded via [`Self::load_scoped`]."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Fails if the file cannot be read, violates its scope pin, or fails validation."]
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

    #[doc = " Verify `candidate` in constant time."]
    #[must_use]
    pub fn verify(&self, candidate: &str) -> bool {
        self.secret
            .read()
            .is_ok_and(|secret| constant_time_eq(secret.as_bytes(), candidate.as_bytes()))
    }

    #[doc = " Verify `candidate` in constant time for `scope`, refusing cross-scope"]
    #[doc = " presentation when this token is pinned via [`Self::load_scoped`]."]
    #[must_use]
    pub fn verify_for_scope(&self, candidate: &str, scope: &CellScope) -> bool {
        if let Some(pinned) = &self.scope
            && pinned != scope
        {
            return false;
        }
        self.verify(candidate)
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

fn parse_oidc_discovery(expected_issuer: &str, body: &str) -> Result<String, String> {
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

#[doc = " Cached OIDC / JWKS verifier for hosted JWTs (`EdDSA`, `ES256`, `RS256`)."]
#[doc = ""]
#[doc = " Shares one immutable `Arc<TokenVerifier>` across all concurrent requests and"]
#[doc = " coalesces refreshes single-flight (both synchronously and off-runtime on"]
#[doc = " Tokio blocking workers via [`Self::verify_async`])."]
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
    #[doc = " Construct a JWKS verifier pinned to `jwks_url`, `issuer`, and `audience`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Refuses blank URL, issuer, or audience."]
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

    #[doc = " Construct an OIDC-native verifier from an `issuer` URL using standard"]
    #[doc = " `OpenID` Connect Discovery (`<issuer>/.well-known/openid-configuration`)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Refuses blank inputs, non-HTTPS issuer URLs (except loopback for local tests),"]
    #[doc = " or issuer URLs containing credentials, query strings, or fragments."]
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

    #[doc = " Require every verified JWT to carry a `norn.env` claim matching the cell's environment."]
    #[must_use]
    pub const fn with_environment_scope(mut self) -> Self {
        self.require_env = true;
        self
    }

    #[doc = " Verify a bearer JWT against the pinned issuer, audience, scope, and current JWKS."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns a 401/403 refusal on invalid or unverifiable tokens."]
    pub fn verify(
        &self,
        token: &str,
        scope: &CellScope,
        now_secs: u64,
    ) -> Result<Principal, Refusal> {
        let verifier = self.current_verifier()?;
        verifier.principal(token, scope, now_secs)
    }

    #[doc = " Verify a bearer JWT without blocking async Tokio workers: fresh cache"]
    #[doc = " hits return immediately, while stale/empty caches coalesce a single"]
    #[doc = " off-runtime `spawn_blocking` HTTPS refresh across concurrent callers."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns a 401/403 refusal on invalid or unverifiable tokens."]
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

#[doc = " Verified authentication outcome distinguishing verified JWT credentials from"]
#[doc = " static or dev session tokens."]
pub struct ResolvedCaller {
    #[doc = " Resolved local actor, if any."]
    pub actor: Option<LocalActor>,
    #[doc = " Whether the request authenticated via a verified JWKS JWT credential."]
    pub via_jwt: bool,
}

#[doc = " Single unified principal resolver supporting JWT/JWKS, static operator tokens,"]
#[doc = " and local dev session tokens."]
pub struct PrincipalResolver {
    #[doc = " Optional local dev session secret (`x-norn-dev-token` / `Authorization: Bearer`)."]
    pub dev_token: Option<String>,
    #[doc = " Optional reloadable operator token file (`--token-file`)."]
    pub static_token: Option<StaticToken>,
    #[doc = " Optional JWKS JWT verifier (`--jwks-url` + `--issuer`)."]
    pub jwks: Option<JwksVerifier>,
}

impl Drop for PrincipalResolver {
    fn drop(&mut self) {
        self.dev_token.zeroize();
    }
}

impl ZeroizeOnDrop for PrincipalResolver {}

impl PrincipalResolver {
    #[doc = " Dev-mode resolver accepting only `dev_token`."]
    #[must_use]
    pub const fn dev(token: String) -> Self {
        Self {
            dev_token: Some(token),
            static_token: None,
            jwks: None,
        }
    }

    #[doc = " Production `norn serve` resolver requiring at least one of `static_token` or `jwks`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Fails closed when neither authentication mechanism is configured."]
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

    #[doc = " Non-blocking async variant of [`Self::resolve`] that offloads stale JWKS"]
    #[doc = " refreshes onto Tokio blocking threads single-flight without stalling"]
    #[doc = " async workers."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Same fail-closed refusals as [`Self::resolve`]."]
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

    #[doc = " Non-blocking async variant of [`Self::resolve_caller`]."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Same fail-closed refusals as [`Self::resolve_caller`]."]
    pub async fn resolve_caller_async(
        &self,
        req: &HttpRequest,
        scope: &CellScope,
        now_secs: u64,
    ) -> Result<ResolvedCaller, Refusal> {
        validate_headers(req)?;
        let bearer = req.header("authorization").and_then(|raw| {
            raw.strip_prefix("Bearer ")
                .or_else(|| raw.strip_prefix("bearer "))
        });
        let dev_hdr = req.header("x-norn-dev-token");
        let presented = bearer.or(dev_hdr);
        if let Some(secret) = &self.dev_token {
            if let Some(tok) = presented
                && constant_time_eq(secret.as_bytes(), tok.as_bytes())
            {
                return Ok(ResolvedCaller {
                    actor: extract_header_actor(req)?,
                    via_jwt: false,
                });
            }
            return Err(unauthenticated());
        }
        if let Some(static_tok) = &self.static_token
            && let Some(tok) = presented
            && static_tok.verify_for_scope(tok, scope)
        {
            let actor = extract_header_actor(req)?
                .map(|actor| actor.with_auth_method(LEGACY_STATIC_KEY_AUTH_METHOD));
            return Ok(ResolvedCaller {
                actor,
                via_jwt: false,
            });
        }
        if let Some(jwks) = &self.jwks
            && let Some(tok) = bearer
        {
            if req.header("x-norn-actor").is_some()
                || req.header("x-norn-roles").is_some()
                || req.header("x-norn-represents-type").is_some()
                || req.header("x-norn-represents-key").is_some()
            {
                return Err(Refusal::invalid(
                    "JWT requests may not also carry x-norn-actor/x-norn-roles headers",
                ));
            }
            let principal = jwks.verify_async(tok, scope, now_secs).await?;
            return Ok(ResolvedCaller {
                actor: Some(LocalActor::from_principal(&principal)),
                via_jwt: true,
            });
        }
        Err(unauthenticated())
    }

    #[doc = " Authenticate `req` and resolve the caller [`LocalActor`] (if any)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns a 400 refusal on duplicate/conflicting authority headers, 401"]
    #[doc = " when no valid credential is presented, or 403 when a JWT fails verification."]
    pub fn resolve(
        &self,
        req: &HttpRequest,
        scope: &CellScope,
        now_secs: u64,
    ) -> Result<Option<LocalActor>, Refusal> {
        self.resolve_caller(req, scope, now_secs)
            .map(|caller| caller.actor)
    }

    #[doc = " Authenticate `req` and return both the resolved [`LocalActor`] and"]
    #[doc = " whether the caller authenticated via a verified JWKS JWT credential."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns a 400 refusal on duplicate/conflicting authority headers, 401"]
    #[doc = " when no valid credential is presented, or 403 when a JWT fails verification."]
    pub fn resolve_caller(
        &self,
        req: &HttpRequest,
        scope: &CellScope,
        now_secs: u64,
    ) -> Result<ResolvedCaller, Refusal> {
        validate_headers(req)?;
        let bearer = req.header("authorization").and_then(|raw| {
            raw.strip_prefix("Bearer ")
                .or_else(|| raw.strip_prefix("bearer "))
        });
        let dev_hdr = req.header("x-norn-dev-token");
        let presented = bearer.or(dev_hdr);
        if let Some(secret) = &self.dev_token {
            if let Some(tok) = presented
                && constant_time_eq(secret.as_bytes(), tok.as_bytes())
            {
                return Ok(ResolvedCaller {
                    actor: extract_header_actor(req)?,
                    via_jwt: false,
                });
            }
            return Err(unauthenticated());
        }
        if let Some(static_tok) = &self.static_token
            && let Some(tok) = presented
            && static_tok.verify_for_scope(tok, scope)
        {
            let actor = extract_header_actor(req)?
                .map(|actor| actor.with_auth_method(LEGACY_STATIC_KEY_AUTH_METHOD));
            return Ok(ResolvedCaller {
                actor,
                via_jwt: false,
            });
        }
        if let Some(jwks) = &self.jwks
            && let Some(tok) = bearer
        {
            if req.header("x-norn-actor").is_some()
                || req.header("x-norn-roles").is_some()
                || req.header("x-norn-represents-type").is_some()
                || req.header("x-norn-represents-key").is_some()
            {
                return Err(Refusal::invalid(
                    "JWT requests may not also carry x-norn-actor/x-norn-roles headers",
                ));
            }
            let principal = jwks.verify(tok, scope, now_secs)?;
            return Ok(ResolvedCaller {
                actor: Some(LocalActor::from_principal(&principal)),
                via_jwt: true,
            });
        }
        Err(unauthenticated())
    }
}

fn unauthenticated() -> Refusal {
    Refusal::new(
        StatusCode::UNAUTHORIZED,
        "auth.unauthenticated",
        "authentication required",
        "supply a valid host bearer token or dev session token",
    )
}

#[doc = " Reject duplicate security-sensitive headers fail-closed."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns 400 `request.invalid` when a singleton authority header is repeated."]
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

#[doc = " Shared runtime state for the unified Axum HTTP server."]
pub struct ServerState<E: SqlEngine> {
    #[doc = " Hosted cell runtime."]
    pub runtime: Arc<CellRuntime<E>>,
    #[doc = " Unified principal resolver."]
    pub resolver: Arc<PrincipalResolver>,
    #[doc = " Readiness flag (flipped to `false` during graceful drain)."]
    pub ready: AtomicBool,
    #[doc = " Notification channel to trigger graceful server shutdown."]
    pub shutdown: Arc<tokio::sync::Notify>,
    #[doc = " Whether live wall clock advances the cell clock on each request."]
    pub live_clock: bool,
    timer_wake: Arc<(Mutex<()>, Condvar)>,
}

impl<E: SqlEngine> ServerState<E> {
    #[doc = " Construct server state in the ready state."]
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

    #[doc = " Flip readiness to draining (`GET /readyz` returns 503) and signal shutdown."]
    pub fn begin_shutdown(&self) {
        self.ready.store(false, Ordering::Release);
        self.shutdown.notify_waiters();
        self.timer_wake.1.notify_all();
    }

    #[doc = " Dispatch a transport-free [`HttpRequest`] through auth + [`CellRuntime::dispatch`]."]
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

#[doc = " Build the unified Axum [`Router`] serving `state`."]
pub fn router<E: SqlEngine + Send + 'static>(state: Arc<ServerState<E>>) -> Router {
    Router::new()
        .fallback(any(axum_dispatch::<E>))
        .with_state(state)
}

async fn axum_dispatch<E: SqlEngine + Send + 'static>(
    State(state): State<Arc<ServerState<E>>>,
    request: Request,
) -> Response {
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or_default().to_owned();
    let max_body = route_table::max_body_bytes(&method, &path).min(MAX_BODY_BYTES);
    let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, value) in request.headers() {
        if let Ok(text) = value.to_str() {
            headers
                .entry(name.as_str().to_ascii_lowercase())
                .or_default()
                .push(text.to_owned());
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
    let resp = tokio::task::spawn_blocking(move || state.handle(&http_req))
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

#[doc = " Bind `addr` and serve `state` until [`ServerState::begin_shutdown`] is called."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Fails if binding or serving fails."]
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

#[doc = " Async version of [`serve_blocking`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Fails if binding or serving fails."]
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
        if wait.is_zero() {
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

#[doc = " Current wall-clock epoch milliseconds (host boundary only)."]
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
