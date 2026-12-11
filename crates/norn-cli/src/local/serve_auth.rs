//! Fail-closed stable authentication for `norn serve`.
//!
//! Two mechanisms, either or both: an operator-owned static token read from
//! an owner-only file (compared in constant time, reloaded on `SIGHUP`, never
//! rotated by a restart), and Studio-signed host JWTs verified against a
//! pinned issuer's JWKS by the shared [`TokenVerifier`]. A request carrying
//! neither a valid token nor a valid host JWT is refused before routing.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};
use std::time::Duration;

use norn_api::local_cell::LocalActor;
use norn_api::principal::{Principal, STUDIO_ROLES, TokenVerifier};
use norn_api::scope::CellScope;

use super::dev_auth::{constant_time_eq, extract_actor, single_header};
use super::http_wire::{HttpResponse, synthetic_refusal_with_hint};

/// The shortest static token `norn serve` accepts, in bytes.
pub(super) const MIN_TOKEN_BYTES: usize = 16;
const MAX_TOKEN_BYTES: usize = 4096;
/// The audience Studio signs host tokens for.
pub(super) const HOST_AUDIENCE: &str = "norn-host";
const MAX_JWKS_BYTES: u64 = 256 * 1024;
const JWKS_MAX_AGE_SECS: u64 = 300;
const JWKS_MAX_STALE_SECS: u64 = 900;
const JWKS_RETRY_SECS: u64 = 60;
const JWKS_TIMEOUT: Duration = Duration::from_secs(10);
const AUTH_HINT: &str = "Send Authorization: Bearer <token or host JWT>, or X-Norn-Dev-Token: <token> with X-Norn-Actor and X-Norn-Roles.";

/// Refuse to start without an authentication mechanism, and refuse a
/// half-configured issuer.
pub(super) fn check_auth_config(
    token_file: bool,
    jwks_url: Option<&str>,
    issuer: Option<&str>,
) -> Result<(), String> {
    match (jwks_url, issuer) {
        (Some(_), None) | (None, Some(_)) => {
            Err("--jwks-url and --issuer must be passed together".to_owned())
        }
        (None, None) if !token_file => Err(
            "norn serve refuses to start unauthenticated: pass --token-file and/or --jwks-url with --issuer"
                .to_owned(),
        ),
        (Some(_), Some(_)) | (None, None) => Ok(()),
    }
}

/// The token a token file holds: one line, a trailing newline trimmed.
pub(super) fn parse_token(raw: &str) -> Result<String, String> {
    let line = raw.strip_suffix('\n').unwrap_or(raw);
    let token = line.strip_suffix('\r').unwrap_or(line);
    if token.is_empty()
        || token
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return Err(
            "must hold one non-empty line without whitespace or control characters".to_owned(),
        );
    }
    if token.len() < MIN_TOKEN_BYTES || token.len() > MAX_TOKEN_BYTES {
        return Err(format!(
            "must hold {MIN_TOKEN_BYTES} to {MAX_TOKEN_BYTES} bytes; generate one with `openssl rand -hex 32`"
        ));
    }
    Ok(token.to_owned())
}

/// Read the operator's token file fail-closed: a regular file (never a
/// symlink or directory) that, on Unix, only its owner can read or write.
pub(super) fn read_token_file(path: &Path) -> Result<String, String> {
    let shown = path.display();
    let meta =
        std::fs::symlink_metadata(path).map_err(|err| format!("--token-file {shown}: {err}"))?;
    if !meta.file_type().is_file() {
        return Err(format!(
            "--token-file {shown} must be a regular file, not a symlink or directory"
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(format!(
                "--token-file {shown} has mode {mode:03o}; only its owner may read it (chmod 600)"
            ));
        }
    }
    let limit = u64::try_from(MAX_TOKEN_BYTES).map_or(u64::MAX, |max| max.saturating_add(2));
    let mut raw = String::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(limit).read_to_string(&mut raw))
        .map_err(|err| format!("--token-file {shown}: {err}"))?;
    parse_token(&raw).map_err(|why| format!("--token-file {shown} {why}"))
}

/// The operator's static token, reloadable from its file.
pub(super) struct StaticToken {
    path: PathBuf,
    secret: RwLock<String>,
}

impl StaticToken {
    pub(super) fn load(path: &Path) -> Result<Self, String> {
        Ok(Self {
            path: path.to_path_buf(),
            secret: RwLock::new(read_token_file(path)?),
        })
    }

    /// Re-read the file; a failed read keeps the previous token in force.
    pub(super) fn reload(&self) -> Result<(), String> {
        let fresh = read_token_file(&self.path)?;
        let mut secret = self
            .secret
            .write()
            .map_err(|_poisoned| "token lock poisoned".to_owned())?;
        *secret = fresh;
        Ok(())
    }

    pub(super) fn verify(&self, candidate: &str) -> bool {
        self.secret
            .read()
            .is_ok_and(|secret| constant_time_eq(secret.as_bytes(), candidate.as_bytes()))
    }
}

struct Keys {
    verifier: TokenVerifier,
    fetched: u64,
    attempted: u64,
}

/// A pinned issuer's host-token keys, refetched when they age or when a
/// token fails to verify (at most once per [`JWKS_RETRY_SECS`]); keys past
/// [`JWKS_MAX_STALE_SECS`] verify nothing.
pub(super) struct HostTokens {
    jwks_url: String,
    issuer: String,
    audience: String,
    agent: ureq::Agent,
    keys: Mutex<Keys>,
}

impl HostTokens {
    /// Pin `issuer` and fetch its JWKS now; an unreachable or unusable JWKS
    /// refuses to start.
    pub(super) fn connect(
        jwks_url: &str,
        issuer: &str,
        audience: &str,
        now: u64,
    ) -> Result<Self, String> {
        let endpoint =
            crate::cell::Endpoint::parse(jwks_url).map_err(|err| format!("--jwks-url: {err}"))?;
        if !endpoint.is_https() && !endpoint.is_loopback_http() {
            return Err("--jwks-url must use https (plain http only to loopback)".to_owned());
        }
        let agent: ureq::Agent = endpoint
            .configure(ureq::Agent::config_builder())
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_global(Some(JWKS_TIMEOUT))
            .build()
            .into();
        let verifier = fetch_verifier(&agent, jwks_url, issuer, audience)?;
        Ok(Self {
            jwks_url: jwks_url.to_owned(),
            issuer: issuer.to_owned(),
            audience: audience.to_owned(),
            agent,
            keys: Mutex::new(Keys {
                verifier,
                fetched: now,
                attempted: now,
            }),
        })
    }

    fn take_attempt(&self, now: u64, aged_only: bool) -> bool {
        let Ok(mut keys) = self.keys.lock() else {
            return false;
        };
        let aged = now.saturating_sub(keys.fetched) >= JWKS_MAX_AGE_SECS;
        let due = (aged || !aged_only) && now.saturating_sub(keys.attempted) >= JWKS_RETRY_SECS;
        if due {
            keys.attempted = now;
        }
        due
    }

    fn refresh(&self, now: u64) {
        let fetched = fetch_verifier(&self.agent, &self.jwks_url, &self.issuer, &self.audience);
        match (fetched, self.keys.lock()) {
            (Ok(verifier), Ok(mut keys)) => {
                keys.verifier = verifier;
                keys.fetched = now;
            }
            (Err(err), _) => super::serve::log(&format!("norn serve: JWKS refresh failed: {err}")),
            (Ok(_), Err(_)) => {}
        }
    }

    fn verify(&self, token: &str, scope: &CellScope, now: u64) -> Option<Principal> {
        let keys = self.keys.lock().ok()?;
        if now.saturating_sub(keys.fetched) > JWKS_MAX_STALE_SECS {
            return None;
        }
        keys.verifier.principal(token, scope, now).ok()
    }

    /// The principal a host token names for `scope` at `now` (Unix seconds).
    fn principal(&self, token: &str, scope: &CellScope, now: u64) -> Option<Principal> {
        if self.take_attempt(now, true) {
            self.refresh(now);
        }
        if let Some(principal) = self.verify(token, scope, now) {
            return Some(principal);
        }
        if self.take_attempt(now, false) {
            self.refresh(now);
            return self.verify(token, scope, now);
        }
        None
    }
}

fn fetch_verifier(
    agent: &ureq::Agent,
    url: &str,
    issuer: &str,
    audience: &str,
) -> Result<TokenVerifier, String> {
    let mut response = agent
        .get(url)
        .call()
        .map_err(|_err| "the JWKS request failed".to_owned())?;
    if !response.status().is_success() {
        return Err(format!("the JWKS answered {}", response.status()));
    }
    let mut body = String::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_JWKS_BYTES)
        .read_to_string(&mut body)
        .map_err(|_err| "the JWKS body could not be read".to_owned())?;
    TokenVerifier::from_jwks(issuer, audience, &body, &STUDIO_ROLES)
        .map_err(|refusal| format!("the JWKS is unusable: {}", refusal.message))
}

/// `norn serve`'s request authenticator.
pub(super) struct ServeAuth {
    pub(super) token: Option<StaticToken>,
    pub(super) host: Option<HostTokens>,
}

impl ServeAuth {
    /// The caller a request authenticates as. The operator token, sent as
    /// `X-Norn-Dev-Token` or as a bearer, takes the actor `norn dev` takes
    /// for its session token ([`extract_actor`]): none unless the simulated
    /// actor headers name one, which header validation already refuses next
    /// to `Authorization`. Any other bearer must be a host JWT for this cell,
    /// and its actor comes only from the verified claims.
    pub(super) fn authenticate(
        &self,
        headers: &BTreeMap<String, Vec<String>>,
        scope: &CellScope,
        now: u64,
    ) -> Result<Option<LocalActor>, HttpResponse> {
        let (candidate, host_token_allowed) = match single_header(headers, "x-norn-dev-token") {
            Some(token) => (token, false),
            None => (bearer(headers).ok_or_else(unauthorized)?, true),
        };
        if self
            .token
            .as_ref()
            .is_some_and(|token| token.verify(candidate))
        {
            return Ok(extract_actor(headers));
        }
        let principal = self
            .host
            .as_ref()
            .filter(|_| host_token_allowed)
            .and_then(|host| host.principal(candidate, scope, now))
            .ok_or_else(unauthorized)?;
        let mut actor = LocalActor::new(principal.subject_id, principal.roles);
        actor.attributes = principal.attributes;
        Ok(Some(actor))
    }

    /// Re-read the token file on `SIGHUP`, keeping the old token on failure.
    pub(super) fn reload(&self) -> Result<(), String> {
        self.token.as_ref().map_or(Ok(()), StaticToken::reload)
    }
}

fn bearer(headers: &BTreeMap<String, Vec<String>>) -> Option<&str> {
    single_header(headers, "authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
}

fn unauthorized() -> HttpResponse {
    synthetic_refusal_with_hint(
        401,
        "authz.token_required",
        "permission",
        "authentication required",
        "missing or invalid credentials: send the operator token or a host JWT for this cell.",
        Some(AUTH_HINT),
    )
}
