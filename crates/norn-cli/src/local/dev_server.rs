use std::io::{BufReader, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use clap::Args;
use norn_api::live::LiveSession;
use norn_api::local_cell::{LocalActor, LocalCell, ProofStep};
use norn_api::route_table::RouteEffect;
use norn_api::timer_service::TimerHooks;

use crate::authoring::CommandOutput;

use super::boot_dev_cell;
use super::dev_auth::DevAuth;
use super::http_wire::{
    HttpRequest, HttpResponse, method_not_allowed, read_http_request, write_http_response,
};
use super::pack::PackInput;
use super::serve::{contained, log};
use super::serve_live::{
    LiveCaller, LiveHub, LiveRuntime, SUBSCRIBE_PATH, complete_handshake, is_websocket_upgrade,
    prepare_upgrade, serve_live_socket, upgrade_required_response,
};
use super::serve_wal::WalCheckpointer;

pub(super) use norn_api::http_server::wall_clock_ms;
pub(super) use norn_api::timer_service::HostClock;

const IO_TIMEOUT: Duration = Duration::from_secs(30);
const PROVE_PACE: Duration = Duration::from_secs(1);
const COUNT_POLL: Duration = Duration::from_millis(250);
const MAINT_POLL_CAP: Duration = Duration::from_secs(1);
const DEV_WORKERS: usize = 8;
const MAX_PENDING_CONNECTIONS: usize = 128;

#[doc = " Optional app pack source/artifacts for `norn dev`."]
#[derive(Debug, Args)]
pub(crate) struct DevPackArgs {
    #[doc = " Authoring source (`.ts` file or directory) to compile and install on startup."]
    #[arg(long, conflicts_with = "artifacts")]
    pub(crate) source: Option<PathBuf>,
    #[doc = " Compiled JSON artifact file or directory to install on startup."]
    #[arg(long, conflicts_with = "source")]
    pub(crate) artifacts: Option<PathBuf>,
}

#[doc = " Arguments for `norn dev`."]
#[derive(Debug, Args)]
pub(crate) struct DevArgs {
    #[command(flatten)]
    pub(crate) pack: DevPackArgs,
    #[doc = " Base pack(s) (JSON, `TypeScript`, or `std`/`foundation`) installed before the app pack."]
    #[arg(long = "base")]
    pub(crate) base: Vec<PathBuf>,
    #[command(flatten)]
    pub(crate) foundation: crate::authoring::base_packs::FoundationArgs,
    #[doc = " Explicit organization scope (`scope.orgId`)."]
    #[arg(long)]
    pub(crate) org: String,
    #[doc = " Explicit environment scope (`scope.environmentId`)."]
    #[arg(long)]
    pub(crate) env: String,
    #[doc = " Optional `SQLite` database file path (in-memory when omitted)."]
    #[arg(long)]
    pub(crate) db: Option<PathBuf>,
    #[doc = " Loopback bind address (`127.0.0.1:<port>` or `[::1]:<port>`)."]
    #[arg(long, default_value = "127.0.0.1:4040")]
    pub(crate) bind: String,
    #[doc = " Optional fixed initial clock timestamp in epoch milliseconds."]
    #[arg(long)]
    pub(crate) clock_ms: Option<u64>,
    #[doc = " Optional sovereign identity, OIDC provider registry, service grants, and SCIM 2.0 JSON config file (or `NORN_IDENTITY_CONFIG`)."]
    #[arg(long = "identity-config")]
    pub(crate) identity_config: Option<PathBuf>,
}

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

pub(super) struct RoutedResponse {
    pub(super) response: HttpResponse,
    pub(super) committed: bool,
    pub(super) writer: Option<String>,
}

impl RoutedResponse {
    pub(super) const fn plain(response: HttpResponse) -> Self {
        Self {
            response,
            committed: false,
            writer: None,
        }
    }
}

pub(super) struct ServeHooks<'a> {
    pub(super) dispatch: &'a (dyn Fn(&HttpRequest) -> RoutedResponse + Sync),
    pub(super) live_auth: &'a (dyn Fn(&HttpRequest) -> Result<LiveCaller, HttpResponse> + Sync),
    pub(super) wal: Option<&'a WalCheckpointer>,
}

enum MaintenanceEvent {
    Checkpoint,
    Stop,
}

struct ConnectionCtx<'env, 'scope> {
    cell: &'env LocalCell,
    clock: &'env HostClock,
    hooks: &'env ServeHooks<'env>,
    live_hub: Arc<LiveHub>,
    maint_sender: mpsc::SyncSender<MaintenanceEvent>,
    scope: &'scope std::thread::Scope<'scope, 'env>,
    stop: &'env AtomicBool,
}

fn announce_commit(
    cell: &LocalCell,
    live_hub: &LiveHub,
    writer: Option<&str>,
    (wal, maint_sender): (
        Option<&WalCheckpointer>,
        &mpsc::SyncSender<MaintenanceEvent>,
    ),
) {
    live_hub.notify_commit(cell, writer);
    if let Some(wal) = wal
        && wal.record_write()
    {
        let _triggered = maint_sender.try_send(MaintenanceEvent::Checkpoint);
    }
}

fn record_committed_write(ctx: &ConnectionCtx<'_, '_>, writer: Option<&str>) {
    ctx.cell.wake_timers();
    announce_commit(
        ctx.cell,
        &ctx.live_hub,
        writer,
        (ctx.hooks.wal, &ctx.maint_sender),
    );
}

fn run_maintenance_loop(
    cell: &LocalCell,
    wal: Option<&WalCheckpointer>,
    maint_receiver: &mpsc::Receiver<MaintenanceEvent>,
) {
    loop {
        if let Some(wal) = wal {
            let _checked = wal.maybe_checkpoint(cell);
        }
        match maint_receiver.recv_timeout(MAINT_POLL_CAP) {
            Ok(MaintenanceEvent::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(MaintenanceEvent::Checkpoint) | Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

fn run_count_loop(
    cell: &LocalCell,
    clock: &HostClock,
    live_hub: &LiveHub,
    ended: &mpsc::Receiver<()>,
) {
    let mut told = None;
    loop {
        let now = match clock {
            HostClock::Live => wall_clock_ms().unwrap_or(0),
            HostClock::Still(_) => 0,
        };
        let pause = match cell.prove_next_records(Duration::ZERO, now) {
            Ok(ProofStep::Counted) => {
                live_hub.notify_counted();
                Duration::ZERO
            }
            Ok(ProofStep::More) => Duration::ZERO,
            Ok(ProofStep::Paced) => PROVE_PACE,
            Ok(ProofStep::Rested) => COUNT_POLL,
            Err(refusal) => {
                let cause = refusal.extra.and_then(|extra| extra.cause);
                if let Some(cause) = cause.as_ref().filter(|_| cause != told) {
                    log(&format!("warning: {cause}"));
                }
                told = cause;
                COUNT_POLL
            }
        };
        if ended.recv_timeout(pause) != Err(mpsc::RecvTimeoutError::Timeout) {
            break;
        }
    }
}

pub(super) fn serve_listener(
    listener: &TcpListener,
    cell: &LocalCell,
    clock: &HostClock,
    hooks: &ServeHooks<'_>,
    stop: &AtomicBool,
) -> Result<(), String> {
    let (tx, rx) = mpsc::sync_channel::<(TcpStream, Instant)>(MAX_PENDING_CONNECTIONS);
    let (maint_sender, maint_receiver) = mpsc::sync_channel::<MaintenanceEvent>(4);
    let live_hub = Arc::new(LiveHub::default());
    let rx = Mutex::new(rx);
    std::thread::scope(|scope| {
        let maint_spawn = std::thread::Builder::new()
            .name("norn-serve-wal".to_owned())
            .spawn_scoped(scope, move || {
                run_maintenance_loop(cell, hooks.wal, &maint_receiver);
            });
        if let Err(err) = maint_spawn
            && hooks.wal.is_some()
        {
            return Err(format!("failed to start WAL maintenance thread: {err}"));
        }
        let (count_sender, count_ended) = mpsc::channel::<()>();
        let count_hub = Arc::clone(&live_hub);
        let counting = std::thread::Builder::new()
            .name("norn-serve-count".to_owned())
            .spawn_scoped(scope, move || {
                run_count_loop(cell, clock, &count_hub, &count_ended);
            });
        if let Err(err) = counting {
            let _stopped = maint_sender.try_send(MaintenanceEvent::Stop);
            return Err(format!("failed to start the record count thread: {err}"));
        }
        let running = matches!(clock, HostClock::Live).then(|| cell.timers().open());
        if running.is_some() {
            let hub = Arc::clone(&live_hub);
            let sender = maint_sender.clone();
            let driver = std::thread::Builder::new()
                .name("norn-timers".to_owned())
                .spawn_scoped(scope, move || {
                    cell.drive_timers(&TimerHooks {
                        wall: &wall_clock_ms,
                        committed: &|| announce_commit(cell, &hub, None, (hooks.wal, &sender)),
                        log: &super::serve::log,
                    });
                });
            if let Err(err) = driver {
                let _stopped = maint_sender.try_send(MaintenanceEvent::Stop);
                return Err(format!("failed to start the timer thread: {err}"));
            }
        }
        let mut spawned = 0_usize;
        for idx in 0..DEV_WORKERS {
            let rx = &rx;
            let ctx = ConnectionCtx {
                cell,
                clock,
                hooks,
                live_hub: Arc::clone(&live_hub),
                maint_sender: maint_sender.clone(),
                scope,
                stop,
            };
            if std::thread::Builder::new()
                .name(format!("norn-dev-http-{idx}"))
                .spawn_scoped(scope, move || {
                    loop {
                        let next = rx.lock().ok().and_then(|guard| guard.recv().ok());
                        let Some((stream, deadline)) = next else {
                            break;
                        };
                        let _handled = contained("answering a request", || {
                            handle_connection_by_deadline(stream, &ctx, deadline)
                        });
                    }
                })
                .is_ok()
            {
                spawned = spawned.saturating_add(1);
            }
        }
        let inline_ctx = ConnectionCtx {
            cell,
            clock,
            hooks,
            live_hub: Arc::clone(&live_hub),
            maint_sender: maint_sender.clone(),
            scope,
            stop,
        };
        for stream in listener.incoming().flatten() {
            if stop.load(Ordering::Acquire) {
                break;
            }
            let Some(deadline) = Instant::now().checked_add(IO_TIMEOUT) else {
                continue;
            };
            if spawned == 0 {
                let _handled = handle_connection_by_deadline(stream, &inline_ctx, deadline);
            } else {
                let _queued = tx.try_send((stream, deadline));
            }
        }
        drop(running);
        drop(tx);
        drop(inline_ctx);
        let _stopped = maint_sender.try_send(MaintenanceEvent::Stop);
        drop(maint_sender);
        drop(count_sender);
        Ok(())
    })
}

fn handle_connection_by_deadline(
    stream: TcpStream,
    ctx: &ConnectionCtx<'_, '_>,
    deadline: Instant,
) -> std::io::Result<()> {
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        return Ok(());
    };
    stream.set_read_timeout(Some(remaining))?;
    stream.set_write_timeout(Some(remaining))?;
    stream.set_nodelay(true)?;
    let (parsed, leftover) = {
        let mut reader = BufReader::new(&stream);
        let parsed = read_http_request(&mut reader, deadline);
        let leftover = reader.buffer().to_vec();
        (parsed, leftover)
    };
    let request = match parsed {
        Ok(request) => request,
        Err(resp) => return write_http_response(&stream, &resp),
    };
    if matches!(ctx.clock, HostClock::Live)
        && let Some(now_ms) = wall_clock_ms()
    {
        let _advanced = ctx.cell.advance_clock_to(now_ms);
    }
    if request.path == SUBSCRIBE_PATH
        && request.method == "GET"
        && is_websocket_upgrade(&request.headers)
    {
        return handle_live_upgrade(stream, leftover, &request, ctx);
    }
    let routed = (ctx.hooks.dispatch)(&request);
    if routed.committed {
        record_committed_write(ctx, routed.writer.as_deref());
    }
    write_http_response(&stream, &routed.response)
}

fn handle_live_upgrade(
    mut stream: TcpStream,
    initial_bytes: Vec<u8>,
    request: &HttpRequest,
    ctx: &ConnectionCtx<'_, '_>,
) -> std::io::Result<()> {
    let caller = match (ctx.hooks.live_auth)(request) {
        Ok(caller) => caller,
        Err(resp) => return write_http_response(&stream, &resp),
    };
    let (accept, protocol) = match prepare_upgrade(ctx.cell, request) {
        Ok(pair) => pair,
        Err(resp) => return write_http_response(&stream, &resp),
    };
    let session = match LiveSession::admitted(protocol, caller.actor.clone(), ctx.cell) {
        Ok(session) => session,
        Err(refusal) => return write_http_response(&stream, &HttpResponse::refusal(&refusal)),
    };
    let answer = (accept.as_str(), protocol);
    let permit = match complete_handshake(&mut stream, &ctx.live_hub, answer, &session) {
        Ok(permit) => permit,
        Err(resp) => return write_http_response(&stream, &resp),
    };
    let cell = ctx.cell;
    let hub = Arc::clone(&ctx.live_hub);
    let stop = ctx.stop;
    let live_clock = matches!(ctx.clock, HostClock::Live);
    let live_auth = ctx.hooks.live_auth;
    let query = request.query.clone();
    let spawned = std::thread::Builder::new()
        .name("norn-live-ws".to_owned())
        .spawn_scoped(ctx.scope, move || {
            let authenticate = |token: &str| {
                let bearer = format!("Bearer {token}");
                live_auth(&HttpRequest {
                    method: "GET".to_owned(),
                    path: SUBSCRIBE_PATH.to_owned(),
                    query: query.clone(),
                    headers: [("authorization".to_owned(), vec![bearer])].into(),
                    body: String::new(),
                })
                .ok()
            };
            let runtime = LiveRuntime {
                cell,
                hub: &hub,
                stop,
                live_clock,
                authenticate: &authenticate,
            };
            let opened = (caller, protocol, session);
            serve_live_socket(&runtime, stream, initial_bytes, opened, permit);
        });
    if let Err(err) = spawned {
        log(&format!(
            "norn serve: no worker for a live connection, it is closed: {err}"
        ));
    }
    Ok(())
}

pub(super) fn commit_observed(
    before_commit: Option<u64>,
    after_commit: Option<u64>,
    before_defs: Option<u64>,
    after_defs: Option<u64>,
    status: u16,
    route_commits: bool,
) -> bool {
    let seq_advanced = matches!(
        (before_commit, after_commit),
        (Some(before), Some(after)) if after > before
    );
    let defs_advanced = match (before_defs, after_defs) {
        (Some(before), Some(after)) => after > before,
        (None, Some(_)) => true,
        (Some(_) | None, None) => false,
    };
    let ok_mutating = route_commits && (200..300).contains(&status);
    seq_advanced || defs_advanced || ok_mutating
}

fn route_may_commit(req: &HttpRequest) -> bool {
    norn_api::route_table::effect(&req.method, &req.path) == Some(RouteEffect::Commits)
        || !matches!(req.method.as_str(), "GET" | "HEAD" | "OPTIONS")
}

pub(super) fn route_request_outcome(
    cell: &LocalCell,
    req: &HttpRequest,
    actor: Option<&LocalActor>,
) -> RoutedResponse {
    if req.path == SUBSCRIBE_PATH {
        if req.method != "GET" {
            return RoutedResponse::plain(method_not_allowed("GET"));
        }
        return RoutedResponse::plain(upgrade_required_response());
    }
    RoutedResponse {
        writer: actor.map(|actor| actor.user_id.clone()),
        ..observe_dispatch(cell, req, || cell.dispatch(req, actor))
    }
}

pub(super) fn observe_dispatch(
    cell: &LocalCell,
    req: &HttpRequest,
    dispatch: impl FnOnce() -> HttpResponse,
) -> RoutedResponse {
    let may_commit = route_may_commit(req);
    let (before_commit, before_defs) = if may_commit {
        (
            cell.head_commit_seq(),
            cell.active_definitions_version().ok().flatten(),
        )
    } else {
        (None, None)
    };
    let response = dispatch();
    let committed = if may_commit {
        let after_commit = cell.head_commit_seq();
        let after_defs = cell.active_definitions_version().ok().flatten();
        let route_commits =
            norn_api::route_table::effect(&req.method, &req.path) == Some(RouteEffect::Commits);
        commit_observed(
            before_commit,
            after_commit,
            before_defs,
            after_defs,
            response.status,
            route_commits,
        )
    } else {
        false
    };
    RoutedResponse {
        response,
        committed,
        writer: None,
    }
}

fn configure_dev_identity(
    cell: LocalCell,
    identity_path: Option<PathBuf>,
    clock_ms: Option<u64>,
) -> Result<
    (
        LocalCell,
        norn_api::http_server::PrincipalResolver,
        String,
        bool,
    ),
    String,
> {
    if let Some(path) = identity_path {
        let now_ms = clock_ms.or_else(wall_clock_ms).unwrap_or(0);
        let loaded = super::serve::load_sovereign_identity_from_path(&path, cell.scope(), now_ms)?;
        let resolver = loaded.principal_resolver();
        let cell = cell.with_sovereign_identity(&loaded);
        let banner = format!("sovereign identity={}", path.display());
        return Ok((cell, resolver, banner, false));
    }
    let auth = DevAuth::from_env_or_generate()?;
    let kind = if auth.is_ephemeral() {
        "ephemeral"
    } else {
        "NORN_DEV_TOKEN"
    };
    let banner = format!("{kind} token={}", auth.token());
    Ok((cell, auth.into_resolver(), banner, true))
}

pub(crate) fn execute_dev(args: &DevArgs) -> CommandOutput {
    let addr = match parse_bind(&args.bind, false) {
        Ok(addr) => addr,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    let identity_path = args
        .identity_config
        .clone()
        .or_else(super::dev_auth::identity_config_from_env);
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let app_pack = dev_app_pack(&args.pack, &cwd);
    let base = crate::authoring::base_packs::expand_foundation_base(
        args.foundation.foundation,
        &args.base,
    );
    let cell = match boot_dev_cell(
        (&args.org, &args.env),
        args.clock_ms,
        args.db.as_deref(),
        &base,
        app_pack.as_ref(),
    ) {
        Ok(cell) => cell,
        Err(failure) => return failure.into_output(),
    };
    let (cell, resolver, banner_auth, accepts_unverified) =
        match configure_dev_identity(cell, identity_path, args.clock_ms) {
            Ok(configured) => configured,
            Err(err) => return CommandOutput::usage_or_io_error(&err),
        };
    let clock = if args.clock_ms.is_some() {
        match cell.refuse_timers() {
            Ok(none) => HostClock::Still(none),
            Err(refusal) => {
                return CommandOutput::usage_or_io_error(&super::format_refusal(&refusal));
            }
        }
    } else {
        HostClock::Live
    };
    let listener = match TcpListener::bind(addr) {
        Ok(listener) => listener,
        Err(err) => {
            return CommandOutput::usage_or_io_error(&format!("failed to bind {addr}: {err}"));
        }
    };
    let bound = listener.local_addr().unwrap_or(addr);
    let mut stderr = std::io::stderr().lock();
    let _written = writeln!(
        stderr,
        "norn dev listening on http://{bound} (org={}, env={}, {banner_auth})",
        args.org, args.env,
    );
    let refusals = cell.access_refusals(accepts_unverified);
    let laws = cell.laws_only_actions_decide();
    for refusal in refusals.into_iter().chain(cell.marked_parts()).chain(laws) {
        let _written = writeln!(stderr, "warning: {refusal}");
    }
    drop(stderr);
    let dispatch = |req: &HttpRequest| {
        if req.path == "/healthz" || req.path == "/readyz" {
            return RoutedResponse::plain(cell.dispatch(req, None));
        }
        if norn_api::route_table::is_scim_path(&req.path) {
            return RoutedResponse::plain(cell.dispatch(req, None));
        }
        let now_secs = Duration::from_millis(cell.clock_ms()).as_secs();
        match resolver.resolve_caller(req, cell.scope(), now_secs) {
            Ok(caller) => route_request_outcome(&cell, req, caller.actor.as_ref()),
            Err(refusal) => RoutedResponse::plain(HttpResponse::refusal(&refusal)),
        }
    };
    let live_auth = |req: &HttpRequest| {
        let now_secs = Duration::from_millis(cell.clock_ms()).as_secs();
        let caller = resolver
            .resolve_caller(req, cell.scope(), now_secs)
            .map_err(|refusal| HttpResponse::refusal(&refusal))?;
        let jwt_authorization = caller
            .via_jwt
            .then(|| req.header("authorization").map(str::to_owned))
            .flatten();
        Ok(LiveCaller {
            actor: caller.actor,
            jwt_authorization,
        })
    };
    let hooks = ServeHooks {
        dispatch: &dispatch,
        live_auth: &live_auth,
        wal: None,
    };
    match serve_listener(&listener, &cell, &clock, &hooks, &AtomicBool::new(false)) {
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
    let now_secs = Duration::from_millis(cell.clock_ms()).as_secs();
    match resolver.resolve_caller(req, cell.scope(), now_secs) {
        Ok(caller) => route_request_outcome(cell, req, caller.actor.as_ref()).response,
        Err(refusal) => HttpResponse::refusal(&refusal),
    }
}
