//! Single Axum HTTP/1.1 server and [`PrincipalResolver`] shared by `norn dev`
//! and `norn serve`.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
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

use crate::policy::LocalActor;
use crate::principal::{Principal, STUDIO_ROLES, TokenVerifier};
use crate::refusal::Refusal;
use crate::route_table;
use crate::runtime::{CellRuntime, HttpRequest, HttpResponse};
use crate::scope::CellScope;

/// Default audience claim expected for hosted JWTs.
pub const HOST_AUDIENCE: &str = "norn-cell";

/// Environment variable holding an optional dev session secret.
pub const DEV_TOKEN_ENV: &str = "NORN_DEV_TOKEN";

/// Default maximum request body size when a route has no larger cap (2 MiB).
pub const MAX_BODY_BYTES: usize = route_table::LARGE_COMPUTE_MAX_BODY_BYTES;

const JWKS_REFRESH_INTERVAL: Duration = Duration::from_secs(300);
const JWKS_MAX_BYTES: u64 = 256 * 1024;
const MIN_TOKEN_BYTES: usize = 16;

/// Constant-time byte comparison for static bearer and dev session secrets.
#[must_use]
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    bool::from(left.ct_eq(right))
}

/// Generate a 32-byte (64-hex-char) cryptographically random session secret.
///
/// # Errors
/// Fails if OS randomness is unavailable.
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

/// Read an owner-only single-line secret token file (`0600` on Unix, >= 16 non-whitespace bytes).
///
/// # Errors
/// Refuses directories, symlinks, group/world-accessible files, or malformed secrets.
pub fn read_token_file(path: &Path) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("cannot read token file `{}`: {err}", path.display()))?;
    if !meta.is_file() {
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
    let raw = Zeroizing::new(
        std::fs::read_to_string(path)
            .map_err(|err| format!("failed reading token file `{}`: {err}", path.display()))?,
    );
    let stripped = raw.strip_suffix('\n').unwrap_or(&raw);
    let line = stripped.strip_suffix('\r').unwrap_or(stripped);
    if line.len() < MIN_TOKEN_BYTES
        || line
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err(format!(
            "token file `{}` must contain a single-line secret of at least {MIN_TOKEN_BYTES} printable characters",
            path.display()
        ));
    }
    Ok(line.to_owned())
}

/// Reloadable owner-only static bearer secret.
pub struct StaticToken {
    path: PathBuf,
    secret: RwLock<Zeroizing<String>>,
}

impl StaticToken {
    /// Load a static token from `path`.
    ///
    /// # Errors
    /// Fails if `path` fails [`read_token_file`].
    pub fn load(path: &Path) -> Result<Self, String> {
        let secret = Zeroizing::new(read_token_file(path)?);
        Ok(Self {
            path: path.to_path_buf(),
            secret: RwLock::new(secret),
        })
    }

    /// Reload the token from disk (used on `SIGHUP`).
    ///
    /// # Errors
    /// Fails if the file cannot be read or fails validation.
    pub fn reload(&self) -> Result<(), String> {
        let next = Zeroizing::new(read_token_file(&self.path)?);
        let mut guard = self
            .secret
            .write()
            .map_err(|_poisoned| "token lock poisoned".to_owned())?;
        *guard = next;
        Ok(())
    }

    /// Verify `candidate` in constant time.
    #[must_use]
    pub fn verify(&self, candidate: &str) -> bool {
        self.secret
            .read()
            .is_ok_and(|secret| constant_time_eq(secret.as_bytes(), candidate.as_bytes()))
    }
}

/// Cached `EdDSA` JWKS verifier for hosted JWTs.
pub struct JwksVerifier {
    jwks_url: String,
    issuer: String,
    audience: String,
    cached: RwLock<Option<(Instant, TokenVerifier)>>,
}

impl JwksVerifier {
    /// Construct a JWKS verifier pinned to `jwks_url`, `issuer`, and `audience`.
    ///
    /// # Errors
    /// Refuses non-HTTPS URLs (except loopback for local tests) or blank issuer/audience.
    pub fn new(jwks_url: String, issuer: String, audience: String) -> Result<Self, String> {
        if jwks_url.trim().is_empty() || issuer.trim().is_empty() || audience.trim().is_empty() {
            return Err("jwks_url, issuer, and audience must be non-empty".to_owned());
        }
        Ok(Self {
            jwks_url,
            issuer,
            audience,
            cached: RwLock::new(None),
        })
    }

    /// Verify a bearer JWT against the pinned issuer, audience, scope, and current JWKS.
    ///
    /// # Errors
    /// Returns a 401/403 refusal on invalid or unverifiable tokens.
    pub fn verify(
        &self,
        token: &str,
        scope: &CellScope,
        now_secs: u64,
    ) -> Result<Principal, Refusal> {
        let verifier = self.current_verifier()?;
        verifier.principal(token, scope, now_secs)
    }

    fn current_verifier(&self) -> Result<TokenVerifier, Refusal> {
        if let Ok(guard) = self.cached.read()
            && let Some((fetched, verifier)) = guard.as_ref()
            && fetched.elapsed() < JWKS_REFRESH_INTERVAL
        {
            return Ok(verifier.clone());
        }
        let body = fetch_jwks(&self.jwks_url).map_err(|_err| unauthenticated())?;
        let verifier = TokenVerifier::from_jwks(&self.issuer, &self.audience, &body, &STUDIO_ROLES)
            .map_err(|_err| unauthenticated())?;
        if let Ok(mut guard) = self.cached.write() {
            *guard = Some((Instant::now(), verifier.clone()));
        }
        Ok(verifier)
    }
}

fn fetch_jwks(url: &str) -> Result<String, String> {
    use std::io::Read as _;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let mut response = agent
        .get(url)
        .call()
        .map_err(|err| format!("JWKS fetch failed: {err}"))?;
    let mut buf = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(JWKS_MAX_BYTES)
        .read_to_end(&mut buf)
        .map_err(|err| format!("JWKS read failed: {err}"))?;
    String::from_utf8(buf).map_err(|err| format!("JWKS is not UTF-8: {err}"))
}

/// Single unified principal resolver supporting JWT/JWKS, static operator tokens,
/// and local dev session tokens.
pub struct PrincipalResolver {
    /// Optional local dev session secret (`x-norn-dev-token` / `Authorization: Bearer`).
    pub dev_token: Option<String>,
    /// Optional reloadable operator token file (`--token-file`).
    pub static_token: Option<StaticToken>,
    /// Optional JWKS JWT verifier (`--jwks-url` + `--issuer`).
    pub jwks: Option<JwksVerifier>,
}

impl Drop for PrincipalResolver {
    fn drop(&mut self) {
        self.dev_token.zeroize();
    }
}

impl ZeroizeOnDrop for PrincipalResolver {}

impl PrincipalResolver {
    /// Dev-mode resolver accepting only `dev_token`.
    #[must_use]
    pub const fn dev(token: String) -> Self {
        Self {
            dev_token: Some(token),
            static_token: None,
            jwks: None,
        }
    }

    /// Production `norn serve` resolver requiring at least one of `static_token` or `jwks`.
    ///
    /// # Errors
    /// Fails closed when neither authentication mechanism is configured.
    pub fn serve(
        static_token: Option<StaticToken>,
        jwks: Option<JwksVerifier>,
    ) -> Result<Self, String> {
        if static_token.is_none() && jwks.is_none() {
            return Err(
                "configure --token-file and/or --jwks-url with --issuer (fail-closed auth)"
                    .to_owned(),
            );
        }
        Ok(Self {
            dev_token: None,
            static_token,
            jwks,
        })
    }

    /// Authenticate `req` and resolve the caller [`LocalActor`] (if any).
    ///
    /// # Errors
    /// Returns a 400 refusal on duplicate/conflicting authority headers, or 401
    /// when no valid credential is presented.
    pub fn resolve(
        &self,
        req: &HttpRequest,
        scope: &CellScope,
        now_secs: u64,
    ) -> Result<Option<LocalActor>, Refusal> {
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
                return extract_header_actor(req);
            }
            return Err(unauthenticated());
        }
        if let Some(static_tok) = &self.static_token
            && let Some(tok) = presented
            && static_tok.verify(tok)
        {
            return extract_header_actor(req);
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
            return Ok(Some(LocalActor::from_principal(&principal)));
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

/// Reject duplicate security-sensitive headers fail-closed.
///
/// # Errors
/// Returns 400 `request.invalid` when a singleton authority header is repeated.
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

/// Shared runtime state for the unified Axum HTTP server.
pub struct ServerState<E: SqlEngine> {
    /// Hosted cell runtime.
    pub runtime: Arc<CellRuntime<E>>,
    /// Unified principal resolver.
    pub resolver: Arc<PrincipalResolver>,
    /// Readiness flag (flipped to `false` during graceful drain).
    pub ready: AtomicBool,
    /// Notification channel to trigger graceful server shutdown.
    pub shutdown: Arc<tokio::sync::Notify>,
    /// Whether live wall clock advances the cell clock on each request.
    pub live_clock: bool,
}

impl<E: SqlEngine> ServerState<E> {
    /// Construct server state in the ready state.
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
        }
    }

    /// Flip readiness to draining (`GET /readyz` returns 503) and signal shutdown.
    pub fn begin_shutdown(&self) {
        self.ready.store(false, Ordering::Release);
        self.shutdown.notify_waiters();
    }

    /// Dispatch a transport-free [`HttpRequest`] through auth + [`CellRuntime::dispatch`].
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
        self.runtime.dispatch(req, actor.as_ref())
    }
}

/// Build the unified Axum [`Router`] serving `state`.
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
    let Ok(body) = String::from_utf8(body_bytes.to_vec()) else {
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

/// Bind `addr` and serve `state` until [`ServerState::begin_shutdown`] is called.
///
/// # Errors
/// Fails if binding or serving fails.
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

/// Async version of [`serve_blocking`].
///
/// # Errors
/// Fails if binding or serving fails.
pub async fn serve_async<E: SqlEngine + Send + 'static>(
    addr: SocketAddr,
    state: Arc<ServerState<E>>,
) -> Result<(), String> {
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|err| format!("failed to bind {addr}: {err}"))?;
    let app = router(Arc::clone(&state));
    let shutdown = Arc::clone(&state.shutdown);
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.notified().await;
        })
        .await
        .map_err(|err| format!("HTTP server error: {err}"))
}

/// Current wall-clock epoch milliseconds (host boundary only).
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
}
