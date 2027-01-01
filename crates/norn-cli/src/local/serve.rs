use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::{Args, Subcommand};
use norn_api::local_cell::LocalCell;
use norn_api::pseudonym_secret::PseudonymSecret;
use serde_json::json;

use crate::authoring::CommandOutput;

use super::dev_server::{
    DevPackArgs, HostClock, RoutedResponse, ServeHooks, parse_bind, route_request_outcome,
    serve_listener, wall_clock_ms,
};
use super::http_wire::{HttpRequest, HttpResponse, method_not_allowed};
use super::pack::PackInput;
use super::serve_auth::{
    HOST_AUDIENCE, HostTokens, PrincipalResolver, ServeAuth, StaticToken, check_serve_auth_config,
};
use super::serve_live::LiveCaller;
use super::serve_units::{BackupArgs, InitSystemdArgs, execute_backup, execute_init_systemd};
use super::serve_wal::{WalCheckpointPolicy, WalCheckpointer};

mod service_plan;
mod service_units;

pub(super) const DEFAULT_BIND: &str = "127.0.0.1:4040";
pub(super) const CELL_DB: &str = "cell.db";
pub(super) const BACKUPS_DIR: &str = "backups";

#[doc = " Arguments for `norn serve`."]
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
    #[doc = " Print (or write with --out) systemd --user units for a self-hosted cell."]
    InitSystemd(InitSystemdArgs),
    #[command(about = "Check that production can run independently of collectors")]
    CheckServices(service_plan::CheckServicesArgs),
    #[doc = " Copy `<data-dir>/cell.db` into `<data-dir>/backups/` with the online `SQLite` backup API."]
    Backup(BackupArgs),
}

#[derive(Debug, Args)]
struct ServeRunArgs {
    #[command(flatten)]
    pack: DevPackArgs,
    #[doc = " Base pack(s) (JSON, `TypeScript`, or `std`/`foundation`) installed before the app pack."]
    #[arg(long = "base")]
    base: Vec<PathBuf>,
    #[doc = " Organization scope (`scope.orgId`)."]
    #[arg(long, required = true)]
    org: Option<String>,
    #[doc = " Environment scope (`scope.environmentId`)."]
    #[arg(long, required = true)]
    env: Option<String>,
    #[command(flatten)]
    storage: ServeStorage,
    #[doc = " Listen address; loopback unless --allow-non-loopback."]
    #[arg(long, default_value = DEFAULT_BIND)]
    bind: String,
    #[doc = " Permit a non-loopback --bind (put TLS in front of it)."]
    #[arg(long)]
    allow_non_loopback: bool,
    #[command(flatten)]
    auth: ServeAuthArgs,
    #[command(flatten)]
    emergency: EmergencyArgs,
}

#[derive(Debug, Args)]
struct EmergencyArgs {
    #[doc = " Let this person in (`user:ada`) for eight hours or until the next stop, although the membership declaration finds no record of them in force. The start writes an audit entry first."]
    #[arg(
        id = "emergency_access",
        long = "emergency-access",
        value_name = "PERSON",
        requires_all = ["emergency_operator", "emergency_reason"]
    )]
    access: Option<String>,
    #[doc = " Who starts the server this way; kept in the audit entry."]
    #[arg(
        id = "emergency_operator",
        long = "emergency-operator",
        value_name = "NAME",
        requires = "emergency_access"
    )]
    operator: Option<String>,
    #[doc = " Why it is needed; kept in the audit entry."]
    #[arg(
        id = "emergency_reason",
        long = "emergency-reason",
        value_name = "TEXT",
        requires = "emergency_access"
    )]
    reason: Option<String>,
}

impl EmergencyArgs {
    fn open(&self, cell: &LocalCell) -> Result<Option<String>, String> {
        let (Some(person), Some(operator), Some(reason)) =
            (&self.access, &self.operator, &self.reason)
        else {
            return Ok(None);
        };
        let now = norn_api::http_server::wall_clock_ms()
            .ok_or_else(|| "the current date isn't known".to_owned())?;
        let _advanced = cell.advance_clock_to(now);
        cell.open_in_emergency(person, operator, reason)
            .map(|entry| {
                Some(format!(
                    "{} has emergency access for eight hours or until this server stops. An audit entry names {} and the reason. Correct the person's record, then start again without --emergency-access",
                    entry.person, entry.operator
                ))
            })
            .map_err(|refusal| super::format_refusal(&refusal))
    }
}

#[derive(Debug, Args)]
struct ServeStorage {
    #[doc = " Durable state directory (`cell.db` and `backups/`)."]
    #[arg(long, required = true)]
    data_dir: Option<PathBuf>,
    #[doc = " Optional operator pack-seal JSON file."]
    #[arg(long)]
    pack_seal: Option<PathBuf>,
    #[doc = " Owner-only (0600) file holding one line of at least 32 characters. With it, pseudonym masks show a stable code; without it the value stays hidden. Another secret gives other codes."]
    #[arg(long)]
    pseudonym_secret_file: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct ServeAuthArgs {
    #[doc = " Owner-only (0600) file holding the operator's legacy static bearer token (deprecated; prefer --oidc-issuer)."]
    #[arg(long)]
    token_file: Option<PathBuf>,
    #[doc = " OIDC issuer URL for automatic `.well-known/openid-configuration` JWKS discovery."]
    #[arg(long)]
    oidc_issuer: Option<String>,
    #[doc = " JWKS URL of the issuer whose host JWTs this cell accepts (needs --issuer)."]
    #[arg(long)]
    jwks_url: Option<String>,
    #[doc = " Pinned `iss` of accepted host JWTs (needs --jwks-url)."]
    #[arg(long)]
    issuer: Option<String>,
    #[doc = " Required `aud` of accepted host JWTs."]
    #[arg(long, default_value = HOST_AUDIENCE)]
    audience: String,
    #[doc = " Sovereign identity, OIDC provider registry, service grants, and SCIM 2.0 JSON config file (or `NORN_IDENTITY_CONFIG`)."]
    #[arg(long = "identity-config")]
    identity_config: Option<PathBuf>,
}

pub(super) struct ServeState {
    resolver: PrincipalResolver,
    ready: AtomicBool,
    stop: AtomicBool,
    #[cfg_attr(
        not(any(unix, test)),
        allow(dead_code, reason = "signal wake socket is used on Unix and tests")
    )]
    wake: SocketAddr,
}

impl ServeState {
    pub(super) fn from_resolver(resolver: PrincipalResolver, bound: SocketAddr) -> Self {
        let wake = match bound.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => {
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), bound.port())
            }
            IpAddr::V6(ip) if ip.is_unspecified() => {
                SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), bound.port())
            }
            IpAddr::V4(_) | IpAddr::V6(_) => bound,
        };
        Self {
            resolver,
            ready: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            wake,
        }
    }

    #[cfg(test)]
    pub(super) fn new(auth: ServeAuth, bound: SocketAddr) -> Self {
        let resolver = auth
            .into_resolver()
            .unwrap_or_else(|_| PrincipalResolver::dev(String::new()));
        Self::from_resolver(resolver, bound)
    }

    #[cfg(any(unix, test))]
    pub(super) fn begin_shutdown(&self) {
        self.ready.store(false, Ordering::Release);
        if !self.stop.swap(true, Ordering::AcqRel) {
            let _woken = TcpStream::connect_timeout(&self.wake, Duration::from_secs(1));
        }
    }

    #[cfg(unix)]
    fn reload(&self) {
        if let Some(token) = &self.resolver.static_token {
            if let Err(err) = token.reload() {
                log(&format!("token reload failed: {err}"));
            } else {
                log("reloaded token file");
            }
        }
    }

    #[cfg(test)]
    pub(super) const fn stop_flag(&self) -> &AtomicBool {
        &self.stop
    }
}

pub(super) fn log(line: &str) {
    let mut stderr = std::io::stderr().lock();
    let _written = writeln!(stderr, "{line}");
}

pub(super) fn contained<T>(part: &str, work: impl FnOnce() -> T) -> Option<T> {
    let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
    if done.is_err() {
        log(&format!(
            "norn serve: {part} stopped unexpectedly, its connection is closed"
        ));
    }
    done.ok()
}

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

fn wall_clock_secs() -> u64 {
    wall_clock_ms().map_or(u64::MAX, |ms| Duration::from_millis(ms).as_secs())
}

pub(super) fn load_sovereign_identity_from_path(
    path: &Path,
    scope: &norn_api::scope::CellScope,
    now_ms: u64,
) -> Result<norn_api::identity::LoadedSovereignIdentity, String> {
    let opened = crate::cell::open_regular_file_no_follow(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = opened
            .metadata()
            .map_err(|err| format!("cannot stat identity config `{}`: {err}", path.display()))?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            return Err(format!(
                "identity config `{}` must be owner-only (0600), found mode {:o}",
                path.display(),
                mode & 0o777
            ));
        }
    }
    let raw = crate::cell::read_file_bounded(
        path,
        opened,
        norn_api::identity::MAX_IDENTITY_CONFIG_BYTES,
        "1 MiB identity config limit",
    )?;
    let cfg = norn_api::identity::parse_sovereign_identity_config_and_zeroize(raw)
        .map_err(|err| err.to_string())?;
    let now_secs = Duration::from_millis(now_ms).as_secs();
    let loaded =
        norn_api::identity::LoadedSovereignIdentity::from_config(&cfg, scope, now_secs, now_ms)
            .map_err(|err| err.to_string())?;
    if loaded.has_oidc_discovery() {
        loaded
            .fetch_discovered_jwks()
            .map_err(|err| err.to_string())?;
    }
    Ok(loaded)
}

pub(super) fn load_sovereign_identity_for_serve(
    path: &Path,
    scope: &norn_api::scope::CellScope,
) -> Result<norn_api::identity::LoadedSovereignIdentity, String> {
    load_sovereign_identity_from_path(path, scope, wall_clock_ms().unwrap_or(0))
}

fn configure_auth(
    args: &ServeAuthArgs,
    scope: &norn_api::scope::CellScope,
) -> Result<
    (
        PrincipalResolver,
        Option<norn_api::identity::LoadedSovereignIdentity>,
    ),
    String,
> {
    let identity_path = args
        .identity_config
        .clone()
        .or_else(super::dev_auth::identity_config_from_env);
    check_serve_auth_config(
        identity_path.is_some(),
        args.token_file.is_some(),
        args.jwks_url.as_deref(),
        args.issuer.as_deref(),
        args.oidc_issuer.as_deref(),
    )?;
    if let Some(path) = identity_path {
        let loaded = load_sovereign_identity_for_serve(&path, scope)?;
        let resolver = loaded.principal_resolver();
        return Ok((resolver, Some(loaded)));
    }
    let token = args
        .token_file
        .as_deref()
        .map(|path| StaticToken::load_scoped(path, scope.clone()))
        .transpose()?;
    let host = if let Some(oidc_issuer) = &args.oidc_issuer {
        Some(
            HostTokens::from_oidc_issuer(oidc_issuer.clone(), args.audience.clone())
                .map(HostTokens::with_environment_scope)?,
        )
    } else {
        match (&args.jwks_url, &args.issuer) {
            (Some(url), Some(issuer)) => Some(
                HostTokens::new(url.clone(), issuer.clone(), args.audience.clone())
                    .map(HostTokens::with_environment_scope)?,
            ),
            _ => None,
        }
    };
    if token.is_some() {
        log(if host.is_none() {
            "warning: --token-file is deprecated legacy service auth (non-approving); migrate to --oidc-issuer or --jwks-url"
        } else {
            "warning: this server accepts signed sign-ins and the shared token. Remove --token-file once no script uses that token"
        });
    }
    let resolver = (ServeAuth { token, host }).into_resolver()?;
    Ok((resolver, None))
}

pub(crate) fn execute_serve(args: &ServeArgs) -> CommandOutput {
    if let Some(action) = &args.action {
        return match action {
            ServeAction::InitSystemd(init) => execute_init_systemd(init),
            ServeAction::Backup(backup) => execute_backup(backup),
            ServeAction::CheckServices(check) => match service_plan::check(check) {
                Ok(stdout) => CommandOutput::ok(stdout),
                Err(message) => CommandOutput::usage_or_io_error(&message),
            },
        };
    }
    run_serve(&args.run)
}

fn run_serve(run: &ServeRunArgs) -> CommandOutput {
    let (Some(org), Some(env), Some(data_dir)) = (&run.org, &run.env, &run.storage.data_dir) else {
        return CommandOutput::usage_or_io_error("--org, --env, and --data-dir are required");
    };
    let addr = match parse_bind(&run.bind, run.allow_non_loopback) {
        Ok(addr) => addr,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    let scope = super::local_scope(org, env);
    let (resolver, sovereign_identity) = match configure_auth(&run.auth, &scope) {
        Ok(pair) => pair,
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
    let pseudonyms = match run
        .storage
        .pseudonym_secret_file
        .as_deref()
        .map(PseudonymSecret::read)
        .transpose()
    {
        Ok(secret) => secret,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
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
        Ok(cell) => cell.with_pseudonym_secret(pseudonyms.as_ref()),
        Err(failure) => return failure.into_output(),
    };
    log(if pseudonyms.is_some() {
        "pseudonym masks use the configured secret"
    } else {
        "fields masked with a pseudonym stay hidden: no --pseudonym-secret-file is set"
    });
    drop(pseudonyms);
    let cell = match sovereign_identity {
        Some(ref identity) => cell.with_sovereign_identity(identity),
        None => cell,
    };
    match run.emergency.open(&cell) {
        Ok(opened) => {
            if let Some(line) = opened {
                log(&format!("warning: {line}"));
            }
        }
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    }
    for rule in cell.ignored_rules() {
        log(&format!(
            "norn serve found an installed rule without effect: {rule}. Correct the policy and install it again; other definition changes are refused until then"
        ));
    }
    let refusals = cell.access_refusals(resolver.accepts_unverified_callers(cell.scope()));
    let laws = cell.laws_only_actions_decide();
    for refusal in refusals.into_iter().chain(cell.marked_parts()).chain(laws) {
        log(&format!("warning: {refusal}"));
    }
    let listener = match TcpListener::bind(addr) {
        Ok(listener) => listener,
        Err(err) => {
            return CommandOutput::usage_or_io_error(&format!("failed to bind {addr}: {err}"));
        }
    };
    let bound = listener.local_addr().unwrap_or(addr);
    let state = Arc::new(ServeState::from_resolver(resolver, bound));
    #[cfg(unix)]
    if let Err(err) = signals::spawn_handler(Arc::clone(&state)) {
        return CommandOutput::usage_or_io_error(&err);
    }
    log(&format!(
        "norn serve listening on http://{bound} (org={org}, env={env})"
    ));
    let wal = WalCheckpointer::new(WalCheckpointPolicy::default_serve());
    let dispatch = |req: &HttpRequest| dispatch_serve_outcome(&cell, &state, req);
    let live_auth = |req: &HttpRequest| authenticate_serve_live(&cell, &state, req);
    let hooks = ServeHooks {
        dispatch: &dispatch,
        live_auth: &live_auth,
        wal: Some(&wal),
    };
    let served = serve_listener(&listener, &cell, &HostClock::Live, &hooks, &state.stop);
    state.ready.store(false, Ordering::Release);
    drop(listener);
    if let Err(err) = served {
        return CommandOutput::usage_or_io_error(&err);
    }
    match finish(&cell) {
        Ok(output) => output,
        Err(err) => CommandOutput::usage_or_io_error(&err),
    }
}

pub(super) fn finish(cell: &LocalCell) -> Result<CommandOutput, String> {
    cell.checkpoint_wal()
        .map_err(|refusal| super::format_refusal(&refusal))?;
    Ok(CommandOutput::ok(String::new()))
}

pub(super) fn authenticate_serve_live(
    cell: &LocalCell,
    state: &ServeState,
    req: &HttpRequest,
) -> Result<LiveCaller, HttpResponse> {
    let resolved = state
        .resolver
        .resolve_caller(req, cell.scope(), wall_clock_secs())
        .map_err(|refusal| HttpResponse::refusal(&refusal))?;
    let jwt_authorization = resolved
        .via_jwt
        .then(|| req.header("authorization").map(str::to_owned))
        .flatten();
    Ok(LiveCaller {
        actor: resolved.actor,
        jwt_authorization,
    })
}

pub(super) fn dispatch_serve_outcome(
    cell: &LocalCell,
    state: &ServeState,
    req: &HttpRequest,
) -> RoutedResponse {
    let probe_path = matches!(req.path.as_str(), "/healthz" | "/readyz");
    if probe_path && req.method != "GET" {
        return RoutedResponse::plain(method_not_allowed("GET"));
    }
    if req.path == "/healthz" {
        return RoutedResponse::plain(cell.dispatch(req, None));
    }
    if req.path == "/readyz" {
        if !state.ready.load(Ordering::Acquire) {
            return RoutedResponse::plain(HttpResponse::json(
                503,
                json!({ "ready": false, "reason": "shutting_down" }).to_string(),
            ));
        }
        return RoutedResponse::plain(cell.dispatch(req, None));
    }
    if norn_api::route_table::is_scim_path(&req.path) {
        return RoutedResponse::plain(cell.dispatch(req, None));
    }
    match state
        .resolver
        .resolve_caller(req, cell.scope(), wall_clock_secs())
    {
        Ok(caller) => route_request_outcome(cell, req, caller.actor.as_ref()),
        Err(refusal) => RoutedResponse::plain(HttpResponse::refusal(&refusal)),
    }
}

#[cfg(test)]
pub(super) fn dispatch_serve(
    cell: &LocalCell,
    state: &ServeState,
    req: &HttpRequest,
) -> HttpResponse {
    dispatch_serve_outcome(cell, state, req).response
}

#[cfg(unix)]
mod signals {
    use std::sync::Arc;

    use nix::sys::signal::{SigSet, Signal};

    use super::ServeState;

    pub(super) fn spawn_handler(state: Arc<ServeState>) -> Result<(), String> {
        let reload = Arc::clone(&state);
        on_signal(move || reload.reload(), move || state.begin_shutdown())
    }

    pub(super) fn on_signal(
        reload: impl Fn() + Send + 'static,
        shutdown: impl FnOnce() + Send + 'static,
    ) -> Result<(), String> {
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
                    reload();
                }
                shutdown();
            })
            .map_err(|err| format!("failed to start signal thread: {err}"))?;
        Ok(())
    }
}
