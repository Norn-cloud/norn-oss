//! `norn serve`: thin BYOC wrapper over [`norn_api::http_server`].

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{Args, Subcommand};
use norn_api::http_server::{ServerState, serve_blocking};
use norn_api::local_cell::LocalCell;

use crate::authoring::CommandOutput;

use super::dev_server::{DevPackArgs, parse_bind};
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
    /// Durable state directory (`cell.db` and `backups/`).
    #[arg(long, required = true)]
    data_dir: Option<PathBuf>,
    /// Optional operator pack-seal JSON file.
    #[arg(long)]
    pack_seal: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct ServeAuthArgs {
    /// Owner-only (0600) file holding the operator's legacy static bearer token (deprecated; prefer --oidc-issuer).
    #[arg(long)]
    token_file: Option<PathBuf>,
    /// OIDC issuer URL for automatic `.well-known/openid-configuration` JWKS discovery.
    #[arg(long)]
    oidc_issuer: Option<String>,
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

/// Write one diagnostic line to stderr.
pub(super) fn log(line: &str) {
    let mut stderr = std::io::stderr().lock();
    let _written = writeln!(stderr, "{line}");
}

/// Create `<data-dir>` and `<data-dir>/backups/` if missing, returning `<data-dir>/cell.db`.
pub(super) fn prepare_data_dir(data_dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(data_dir.join(BACKUPS_DIR))
        .map_err(|err| format!("failed to create `{}`: {err}", data_dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _set = std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(data_dir.join(CELL_DB))
}

/// Execute `norn serve` via the unified [`norn_api::http_server`] Axum server.
pub(crate) fn execute_serve(args: &ServeArgs) -> CommandOutput {
    if let Some(action) = &args.action {
        return match action {
            ServeAction::InitSystemd(init) => execute_init_systemd(init),
            ServeAction::Backup(backup) => execute_backup(backup),
        };
    }
    let run = &args.run;
    let (Some(org), Some(env), Some(data_dir)) = (&run.org, &run.env, &run.storage.data_dir) else {
        return CommandOutput::usage_or_io_error("--org, --env, and --data-dir are required");
    };
    let addr = match parse_bind(&run.bind, run.allow_non_loopback) {
        Ok(addr) => addr,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    if let Err(err) = check_auth_config(
        run.auth.token_file.is_some(),
        run.auth.jwks_url.as_deref(),
        run.auth.issuer.as_deref(),
        run.auth.oidc_issuer.as_deref(),
    ) {
        return CommandOutput::usage_or_io_error(&err);
    }
    let token = match &run.auth.token_file {
        Some(path) => match StaticToken::load(path) {
            Ok(tok) => Some(tok),
            Err(err) => return CommandOutput::usage_or_io_error(&err),
        },
        None => None,
    };
    let host = if let Some(oidc_issuer) = &run.auth.oidc_issuer {
        match HostTokens::from_oidc_issuer(oidc_issuer.clone(), run.auth.audience.clone()) {
            Ok(jwks) => Some(jwks),
            Err(err) => return CommandOutput::usage_or_io_error(&err),
        }
    } else {
        match (&run.auth.jwks_url, &run.auth.issuer) {
            (Some(url), Some(issuer)) => {
                match HostTokens::new(url.clone(), issuer.clone(), run.auth.audience.clone()) {
                    Ok(jwks) => Some(jwks),
                    Err(err) => return CommandOutput::usage_or_io_error(&err),
                }
            }
            _ => None,
        }
    };
    if token.is_some() && host.is_none() {
        log(
            "warning: --token-file is deprecated legacy service auth (non-approving); migrate to --oidc-issuer or --jwks-url",
        );
    }
    let resolver = match (ServeAuth { token, host }).into_resolver() {
        Ok(resolver) => Arc::new(resolver),
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    let db_path = match prepare_data_dir(data_dir) {
        Ok(path) => path,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    let seal = match &run.storage.pack_seal {
        Some(path) => match super::serve_seal::load(path) {
            Ok(seal) => Some(seal),
            Err(err) => return CommandOutput::usage_or_io_error(&err),
        },
        None => None,
    };
    let app_pack = match (&run.pack.source, &run.pack.artifacts) {
        (Some(source), _) => Some(PackInput::Source(source.clone())),
        (None, Some(artifacts)) => Some(PackInput::Artifacts(artifacts.clone())),
        (None, None) => None,
    };
    let cell = match super::boot_durable_cell(
        (org, env),
        None,
        &db_path,
        &run.base,
        app_pack.as_ref(),
        seal,
    ) {
        Ok(cell) => Arc::new(cell),
        Err(failure) => return failure.into_output(),
    };
    let state = Arc::new(ServerState::new(Arc::clone(&cell), resolver, true));
    #[cfg(unix)]
    if let Err(err) = signals::spawn_handler(Arc::clone(&state)) {
        return CommandOutput::usage_or_io_error(&err);
    }
    log(&format!(
        "norn serve listening on http://{addr} (org={org}, env={env})"
    ));
    if let Err(err) = serve_blocking(addr, state) {
        return CommandOutput::usage_or_io_error(&err);
    }
    match finish(&cell) {
        Ok(output) => output,
        Err(err) => CommandOutput::usage_or_io_error(&err),
    }
}

/// Checkpoint and truncate the SQLite WAL on clean shutdown.
pub(super) fn finish(cell: &LocalCell) -> Result<CommandOutput, String> {
    cell.checkpoint_wal()
        .map_err(|refusal| super::format_refusal(&refusal))?;
    Ok(CommandOutput::ok(String::new()))
}

#[cfg(unix)]
mod signals {
    use std::sync::Arc;

    use nix::sys::signal::{SigSet, Signal};
    use norn_api::http_server::ServerState;
    use norn_api::local_cell::NativeEngine;

    pub(super) fn spawn_handler(state: Arc<ServerState<NativeEngine>>) -> Result<(), String> {
        let mut set = SigSet::empty();
        for signal in [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP] {
            set.add(signal);
        }
        set.thread_block()
            .map_err(|err| format!("failed to block shutdown signals: {err}"))?;
        std::thread::Builder::new()
            .name("norn-serve-signals".to_owned())
            .spawn(move || {
                while set.wait() == Ok(Signal::SIGHUP) {
                    if let Some(token) = &state.resolver.static_token {
                        if let Err(err) = token.reload() {
                            super::log(&format!("token reload failed: {err}"));
                        } else {
                            super::log("reloaded token file");
                        }
                    }
                }
                state.begin_shutdown();
            })
            .map_err(|err| format!("failed to start signal thread: {err}"))?;
        Ok(())
    }
}

#[cfg(test)]
pub(super) struct ServeState {
    resolver: norn_api::http_server::PrincipalResolver,
    ready: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl ServeState {
    pub(super) fn new(auth: ServeAuth, _bound: std::net::SocketAddr) -> Self {
        Self {
            resolver: auth
                .into_resolver()
                .unwrap_or_else(|_| norn_api::http_server::PrincipalResolver::dev(String::new())),
            ready: std::sync::atomic::AtomicBool::new(true),
        }
    }

    pub(super) fn begin_shutdown(&self) {
        self.ready
            .store(false, std::sync::atomic::Ordering::Release);
    }
}

#[cfg(test)]
pub(super) fn dispatch_serve(
    cell: &LocalCell,
    state: &ServeState,
    req: &norn_api::HttpRequest,
) -> norn_api::HttpResponse {
    if req.path == "/healthz" {
        return cell.dispatch(req, None);
    }
    if req.path == "/readyz" {
        if !state.ready.load(std::sync::atomic::Ordering::Acquire) {
            return norn_api::HttpResponse::json(
                503,
                serde_json::json!({ "ready": false, "reason": "shutting_down" }).to_string(),
            );
        }
        return cell.dispatch(req, None);
    }
    let now_secs = std::time::Duration::from_millis(cell.clock_ms()).as_secs();
    match state.resolver.resolve(req, cell.scope(), now_secs) {
        Ok(actor) => cell.dispatch(req, actor.as_ref()),
        Err(refusal) => norn_api::HttpResponse::refusal(&refusal),
    }
}
