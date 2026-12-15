//! `norn dev`: thin wrapper launching [`norn_api::http_server`] over `LocalCell`.

use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::Args;
use norn_api::http_server::{ServerState, serve_blocking};
#[cfg(test)]
use norn_api::{HttpRequest, HttpResponse, local_cell::LocalCell};

use crate::authoring::CommandOutput;

use super::boot_local_cell;
use super::dev_auth::DevAuth;
use super::pack::PackInput;

pub(super) use norn_api::http_server::wall_clock_ms;

/// Optional app pack source/artifacts for `norn dev`.
#[derive(Debug, Args)]
pub(crate) struct DevPackArgs {
    /// Authoring source (`.ts` file or directory) to compile and install on startup.
    #[arg(long, conflicts_with = "artifacts")]
    pub(crate) source: Option<PathBuf>,
    /// Compiled JSON artifact file or directory to install on startup.
    #[arg(long, conflicts_with = "source")]
    pub(crate) artifacts: Option<PathBuf>,
}

/// Arguments for `norn dev`.
#[derive(Debug, Args)]
pub(crate) struct DevArgs {
    #[command(flatten)]
    pub(crate) pack: DevPackArgs,
    /// Base pack(s) (JSON, `TypeScript`, or `std`/`foundation`) installed before the app pack.
    #[arg(long = "base")]
    pub(crate) base: Vec<PathBuf>,
    #[command(flatten)]
    pub(crate) foundation: crate::authoring::base_packs::FoundationArgs,
    /// Explicit organization scope (`scope.orgId`).
    #[arg(long)]
    pub(crate) org: String,
    /// Explicit environment scope (`scope.environmentId`).
    #[arg(long)]
    pub(crate) env: String,
    /// Optional `SQLite` database file path (in-memory when omitted).
    #[arg(long)]
    pub(crate) db: Option<PathBuf>,
    /// Loopback bind address (`127.0.0.1:<port>` or `[::1]:<port>`).
    #[arg(long, default_value = "127.0.0.1:4040")]
    pub(crate) bind: String,
    /// Optional fixed initial clock timestamp in epoch milliseconds.
    #[arg(long)]
    pub(crate) clock_ms: Option<u64>,
}

/// Parse `--bind`, refusing non-loopback addresses unless `allow_non_loopback` is set.
pub(super) fn parse_bind(bind: &str, allow_non_loopback: bool) -> Result<SocketAddr, String> {
    let addr: SocketAddr = bind
        .parse()
        .map_err(|err| format!("invalid --bind address `{bind}`: {err}"))?;
    if !addr.ip().is_loopback() && !allow_non_loopback {
        return Err(format!(
            "refusing non-loopback bind `{bind}`: listen on 127.0.0.1 or [::1] (norn serve also takes --allow-non-loopback behind TLS)"
        ));
    }
    Ok(addr)
}

/// The app pack `norn dev` installs: `--source` or `--artifacts`, else the app
/// rooted at `dir` when it holds a `norn.json` manifest.
pub(super) fn dev_app_pack(pack: &DevPackArgs, dir: &Path) -> Option<PackInput> {
    if let Some(source) = &pack.source {
        return Some(PackInput::Source(source.clone()));
    }
    if let Some(artifacts) = &pack.artifacts {
        return Some(PackInput::Artifacts(artifacts.clone()));
    }
    dir.join("norn.json")
        .is_file()
        .then(|| PackInput::Source(dir.to_path_buf()))
}

/// Execute `norn dev` via the unified [`norn_api::http_server`] Axum server.
pub(crate) fn execute_dev(args: &DevArgs) -> CommandOutput {
    let addr = match parse_bind(&args.bind, false) {
        Ok(addr) => addr,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    let auth = match DevAuth::from_env_or_generate() {
        Ok(auth) => auth,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let app_pack = dev_app_pack(&args.pack, &cwd);
    let base = crate::authoring::base_packs::expand_foundation_base(
        args.foundation.foundation,
        &args.base,
    );
    let cell = match boot_local_cell(
        &args.org,
        &args.env,
        args.clock_ms,
        args.db.as_deref(),
        &base,
        app_pack.as_ref(),
    ) {
        Ok(cell) => cell,
        Err(failure) => return failure.into_output(),
    };
    let mut stderr = std::io::stderr().lock();
    let kind = if auth.is_ephemeral() {
        "ephemeral"
    } else {
        "NORN_DEV_TOKEN"
    };
    let _written = writeln!(
        stderr,
        "norn dev listening on http://{addr} (org={}, env={}, {kind} token={})",
        args.org,
        args.env,
        auth.token()
    );
    drop(stderr);
    let state = Arc::new(ServerState::new(
        Arc::new(cell),
        Arc::new(auth.into_resolver()),
        args.clock_ms.is_none(),
    ));
    match serve_blocking(addr, state) {
        Ok(()) => CommandOutput::ok(String::new()),
        Err(err) => CommandOutput::usage_or_io_error(&err),
    }
}

#[cfg(test)]
pub(super) fn dispatch_http_request(
    cell: &LocalCell,
    auth: &DevAuth,
    req: &HttpRequest,
) -> HttpResponse {
    if req.path == "/healthz" || req.path == "/readyz" {
        return cell.dispatch(req, None);
    }
    let resolver = auth.to_resolver();
    let now_secs = std::time::Duration::from_millis(cell.clock_ms()).as_secs();
    match resolver.resolve(req, cell.scope(), now_secs) {
        Ok(actor) => cell.dispatch(req, actor.as_ref()),
        Err(refusal) => HttpResponse::refusal(&refusal),
    }
}
