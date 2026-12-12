//! `norn serve`: a self-hosted (BYOC) cell with the same routes as `norn dev`
//! and a production lifecycle.
//!
//! - Durable state: `<data-dir>/cell.db` in `SQLite` WAL mode with
//!   `synchronous = FULL`; definitions persist across restarts, and
//!   `--source`/`--artifacts` only seed or upgrade them.
//! - Fail-closed auth: an owner-only `--token-file` and/or a pinned
//!   `--jwks-url` + `--issuer`; the server refuses to start with neither.
//! - Loopback by default: a non-loopback `--bind` needs `--allow-non-loopback`.
//! - Probes: unauthenticated `GET /healthz` (liveness) and `GET /readyz`
//!   (store reachable, app definitions installed past the `--base`
//!   provisioning, not draining). An empty cell
//!   still serves every governed route, so an operator can bootstrap it
//!   through `/v1/definitions:stage*` or `definitions:apply`.
//! - Lifecycle: `SIGHUP` reloads the token file; `SIGINT`/`SIGTERM` flip
//!   readiness, stop accepting, drain in-flight requests, checkpoint and
//!   truncate the WAL, and exit `0`.

use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::{Args, Subcommand};
use norn_api::local_cell::LocalCell;
use serde_json::{Value, json};

use crate::authoring::CommandOutput;

use super::dev_auth::validate_request_headers;
use super::dev_server::{DevPackArgs, parse_bind, route_request, serve_listener, wall_clock_ms};
use super::http_wire::{HttpRequest, HttpResponse, method_not_allowed};
use super::pack::PackInput;
use super::serve_auth::{HOST_AUDIENCE, HostTokens, ServeAuth, StaticToken, check_auth_config};
use super::serve_units::{BackupArgs, InitSystemdArgs, execute_backup, execute_init_systemd};

/// The default loopback listen address.
pub(super) const DEFAULT_BIND: &str = "127.0.0.1:4040";
/// The cell database file inside `--data-dir`.
pub(super) const CELL_DB: &str = "cell.db";
/// The online backup directory inside `--data-dir`.
pub(super) const BACKUPS_DIR: &str = "backups";

/// Arguments for `norn serve`.
#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
pub(crate) struct ServeArgs {
    #[command(subcommand)]
    action: Option<ServeAction>,
    #[command(flatten)]
    run: ServeRunArgs,
}

#[derive(Debug, Subcommand)]
enum ServeAction {
    /// Print (or write with --out) systemd --user units for a self-hosted cell.
    InitSystemd(InitSystemdArgs),
    /// Copy `<data-dir>/cell.db` into `<data-dir>/backups/` with the online `SQLite` backup API.
    Backup(BackupArgs),
}

#[derive(Debug, Args)]
struct ServeRunArgs {
    #[command(flatten)]
    pack: DevPackArgs,
    /// Base pack(s) (JSON, `TypeScript`, or `std`/`foundation`) installed before the app pack.
    #[arg(long = "base")]
    base: Vec<PathBuf>,
    /// Organization scope (`scope.orgId`).
    #[arg(long, required = true)]
    org: Option<String>,
    /// Environment scope (`scope.environmentId`).
    #[arg(long, required = true)]
    env: Option<String>,
    #[command(flatten)]
    storage: ServeStorage,
    /// Listen address; loopback unless --allow-non-loopback.
    #[arg(long, default_value = DEFAULT_BIND)]
    bind: String,
    /// Permit a non-loopback --bind (put TLS in front of it).
    #[arg(long)]
    allow_non_loopback: bool,
    #[command(flatten)]
    auth: ServeAuthArgs,
}

#[derive(Debug, Args)]
struct ServeStorage {
    /// Durable state directory (`cell.db` and `backups/`), created owner-only when missing.
    #[arg(long, required = true)]
    data_dir: Option<PathBuf>,
    /// Trusted operator JSON with the sealed baseline, root public key and optional approval.
    ///
    /// Before provisioning, set `rootPublicKey` to the unpadded base64url Ed25519
    /// public key, `protected` to a nonempty array of artifact IDs and `baseline`
    /// to the trusted compiled artifact array. Supply the same key and protected
    /// dependency closure after restarts and restores. Existing unsealed databases
    /// require separate migration. Keep this file outside application control.
    ///
    /// To waive guarantees for a reviewed deviation, include `approval` with
    /// `reason` and an unpadded base64url `signature` over `PackSeal::review_bytes`
    /// for the exact cell, revision and proposal. Keep the signing key offline.
    #[arg(long)]
    pack_seal: Option<PathBuf>,
}

/// Authentication flags of `norn serve`: at least one mechanism is required.
#[derive(Debug, Args)]
struct ServeAuthArgs {
    /// Owner-only (0600) file holding the operator's static bearer token.
    #[arg(long)]
    token_file: Option<PathBuf>,
    /// JWKS URL of the issuer whose host JWTs this cell accepts (needs --issuer).
    #[arg(long)]
    jwks_url: Option<String>,
    /// Pinned `iss` of accepted host JWTs (needs --jwks-url).
    #[arg(long)]
    issuer: Option<String>,
    /// Required `aud` of accepted host JWTs.
    #[arg(long, default_value = HOST_AUDIENCE)]
    audience: String,
}

/// Unix seconds now (`0`, which verifies no token, if the clock is unreadable).
fn wall_clock_secs() -> u64 {
    wall_clock_ms().map_or(0, |ms| Duration::from_millis(ms).as_secs())
}

/// Write one diagnostic line to stderr.
pub(super) fn log(line: &str) {
    let mut stderr = std::io::stderr().lock();
    let _written = writeln!(stderr, "{line}");
}

/// Shared server state: auth, readiness and the stop latch.
pub(super) struct ServeState {
    auth: ServeAuth,
    ready: AtomicBool,
    stop: AtomicBool,
    wake: SocketAddr,
}

impl ServeState {
    /// A ready server whose shutdown wakes the accept loop listening at `bound`.
    pub(super) fn new(auth: ServeAuth, bound: SocketAddr) -> Self {
        Self {
            auth,
            ready: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            wake: wake_addr(bound),
        }
    }

    /// Flip readiness to draining, latch the stop and wake the accept loop.
    pub(super) fn begin_shutdown(&self) {
        self.ready.store(false, Ordering::Release);
        self.stop.store(true, Ordering::Release);
        let _woken = TcpStream::connect_timeout(&self.wake, Duration::from_secs(1));
    }

    fn reload(&self) {
        match self.auth.reload() {
            Ok(()) => log("norn serve: reloaded --token-file"),
            Err(err) => log(&format!("norn serve: kept the previous token: {err}")),
        }
    }
}

/// Execute `norn serve` or one of its subcommands.
pub(crate) fn execute_serve(args: &ServeArgs) -> CommandOutput {
    match &args.action {
        Some(ServeAction::InitSystemd(init)) => execute_init_systemd(init),
        Some(ServeAction::Backup(backup)) => execute_backup(backup),
        None => match run(&args.run) {
            Ok(output) => output,
            Err(message) => CommandOutput::usage_or_io_error(&message),
        },
    }
}

fn run(args: &ServeRunArgs) -> Result<CommandOutput, String> {
    #[cfg(unix)]
    let mask = signals::block()?;
    let (Some(org), Some(env), Some(data_dir)) = (&args.org, &args.env, &args.storage.data_dir)
    else {
        return Err("norn serve needs --org, --env and --data-dir".to_owned());
    };
    let addr = parse_bind(&args.bind, args.allow_non_loopback)?;
    check_auth_config(
        args.auth.token_file.is_some(),
        args.auth.jwks_url.as_deref(),
        args.auth.issuer.as_deref(),
    )?;
    let db_path = prepare_data_dir(data_dir)?;
    let auth = configure_auth(&args.auth)?;
    let app_pack = match (&args.pack.source, &args.pack.artifacts) {
        (Some(source), _) => Some(PackInput::Source(source.clone())),
        (None, Some(artifacts)) => Some(PackInput::Artifacts(artifacts.clone())),
        (None, None) => None,
    };
    let cell = match super::boot_durable_cell(
        (org.as_str(), env.as_str()),
        wall_clock_ms(),
        &db_path,
        &args.base,
        app_pack.as_ref(),
        args.storage
            .pack_seal
            .as_deref()
            .map(super::serve_seal::load)
            .transpose()?,
    ) {
        Ok(cell) => cell,
        Err(failure) => return Ok(failure.into_output()),
    };
    if let Some(changes) = cell.pack_seal_deviations().map_err(|e| e.message)?
        && !changes.is_empty()
    {
        log(&format!(
            "pack seal: inherited guarantees waived for {} changed artifacts",
            changes.len()
        ));
    }
    let listener =
        TcpListener::bind(addr).map_err(|err| format!("failed to bind `{addr}`: {err}"))?;
    let bound = listener.local_addr().unwrap_or(addr);
    let state = Arc::new(ServeState::new(auth, bound));
    #[cfg(unix)]
    signals::spawn(mask, Arc::clone(&state))?;
    log(&format!(
        "norn serve listening on http://{bound} (org={org}, env={env}, data-dir={})",
        data_dir.display()
    ));
    log(
        "norn serve: GET /healthz and GET /readyz are unauthenticated; every other route needs Authorization: Bearer <token or host JWT> or X-Norn-Dev-Token",
    );
    let dispatch = |req: &HttpRequest| dispatch_serve(&cell, &state, req);
    serve_listener(&listener, &cell, true, &dispatch, &state.stop);
    state.ready.store(false, Ordering::Release);
    drop(listener);
    finish(&cell)
}

/// Checkpoint and truncate the WAL once every request has drained.
pub(super) fn finish(cell: &LocalCell) -> Result<CommandOutput, String> {
    cell.checkpoint_wal()
        .map_err(|refusal| format!("WAL checkpoint failed at shutdown: {}", refusal.message))?;
    log("norn serve: drained, checkpointed the WAL, stopped");
    Ok(CommandOutput::ok(String::new()))
}

fn configure_auth(args: &ServeAuthArgs) -> Result<ServeAuth, String> {
    let token = args
        .token_file
        .as_deref()
        .map(StaticToken::load)
        .transpose()?;
    let host = if let (Some(jwks_url), Some(issuer)) = (&args.jwks_url, &args.issuer) {
        Some(HostTokens::connect(
            jwks_url,
            issuer,
            &args.audience,
            wall_clock_secs(),
        )?)
    } else {
        None
    };
    Ok(ServeAuth { token, host })
}

/// Create `data_dir` and its `backups/` owner-only when missing; return the
/// cell database path.
pub(super) fn prepare_data_dir(data_dir: &Path) -> Result<PathBuf, String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    let backups = data_dir.join(BACKUPS_DIR);
    builder
        .create(&backups)
        .map_err(|err| format!("--data-dir {}: {err}", backups.display()))?;
    Ok(data_dir.join(CELL_DB))
}

/// The address a shutdown connects to so a blocked accept returns.
fn wake_addr(bound: SocketAddr) -> SocketAddr {
    match bound.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), bound.port())
        }
        IpAddr::V6(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), bound.port())
        }
        IpAddr::V4(_) | IpAddr::V6(_) => bound,
    }
}

fn probe(status: u16, body: &Value) -> HttpResponse {
    HttpResponse::json(status, body.to_string())
}

fn readiness(cell: &LocalCell, ready: &AtomicBool) -> HttpResponse {
    if !ready.load(Ordering::Acquire) {
        return probe(
            503,
            &json!({ "ok": false, "ready": false, "reason": "draining" }),
        );
    }
    match cell.installed_app_definitions_version() {
        Ok(Some(version)) => probe(
            200,
            &json!({ "ok": true, "ready": true, "definitionsVersion": version }),
        ),
        Ok(None) => probe(
            503,
            &json!({ "ok": false, "ready": false, "reason": "no app definitions installed" }),
        ),
        Err(_refusal) => probe(
            503,
            &json!({ "ok": false, "ready": false, "reason": "store unavailable" }),
        ),
    }
}

/// Answer probes unauthenticated; authenticate everything else before routing.
pub(super) fn dispatch_serve(
    cell: &LocalCell,
    state: &ServeState,
    req: &HttpRequest,
) -> HttpResponse {
    let probe_path = matches!(req.path.as_str(), "/healthz" | "/readyz");
    if probe_path && req.method != "GET" {
        return method_not_allowed("GET");
    }
    if req.path == "/healthz" {
        return probe(200, &json!({ "ok": true, "mode": "serve" }));
    }
    if req.path == "/readyz" {
        return readiness(cell, &state.ready);
    }
    if let Err(resp) = validate_request_headers(&req.headers) {
        return resp;
    }
    match state
        .auth
        .authenticate(&req.headers, cell.scope(), wall_clock_secs())
    {
        Ok(actor) => route_request(cell, req, actor.as_ref()),
        Err(resp) => resp,
    }
}

#[cfg(unix)]
mod signals {
    use std::sync::Arc;

    use nix::sys::signal::{SigSet, Signal};

    use super::ServeState;

    /// Block `SIGINT`, `SIGTERM` and `SIGHUP` before any thread starts, so
    /// every thread inherits the mask and only [`spawn`]'s thread takes them.
    pub(super) fn block() -> Result<SigSet, String> {
        let mut set = SigSet::empty();
        for signal in [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP] {
            set.add(signal);
        }
        set.thread_block()
            .map_err(|err| format!("failed to block shutdown signals: {err}"))?;
        Ok(set)
    }

    pub(super) fn spawn(set: SigSet, state: Arc<ServeState>) -> Result<(), String> {
        std::thread::Builder::new()
            .name("norn-serve-signals".to_owned())
            .spawn(move || {
                while set.wait() == Ok(Signal::SIGHUP) {
                    state.reload();
                }
                state.begin_shutdown();
            })
            .map(drop)
            .map_err(|err| format!("failed to start the signal thread: {err}"))
    }
}
