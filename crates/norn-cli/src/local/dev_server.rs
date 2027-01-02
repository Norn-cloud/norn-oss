use std::io::Write as _;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use clap::Args;
use norn_api::auth_lease::LeaseEnd;
use norn_api::http_server::PrincipalResolver;
use norn_api::local_cell::{LocalCell, ProofStep};
use norn_api::route_table::RouteEffect;
use norn_api::runtime::{HttpRequest, HttpResponse};
use norn_api::signed_in::SignedIn;
use norn_api::socket_host::{self, Job, Limits, MOST_REQUESTS, Reply};
use norn_api::timer_service::TimerHooks;

use crate::authoring::CommandOutput;

use super::boot_dev_cell;
use super::dev_auth::DevAuth;
use super::pack::PackInput;
use super::serve::{contained, log};
use super::serve_live::{LiveHub, SUBSCRIBE_PATH, open_live_socket, upgrade_required_response};
use super::serve_wal::WalCheckpointer;

pub(super) use norn_api::http_server::wall_clock_ms;
pub(super) use norn_api::timer_service::HostClock;

const PROVE_PACE: Duration = Duration::from_secs(1);
const COUNT_POLL: Duration = Duration::from_millis(250);
const MAINT_POLL_CAP: Duration = Duration::from_secs(1);
const DEV_WORKERS: usize = 8;
const MOST_SOCKET_THREADS: usize = 4;
const OTHER_FILES: u64 = 256;
const MOST_CONNECTIONS: u64 = 32_768;
const FEWEST_CONNECTIONS: u64 = 64;

fn live_workers_wanted() -> usize {
    std::thread::available_parallelism().map_or(2, |cores| cores.get().clamp(2, 8))
}

#[cfg(unix)]
fn open_files() -> u64 {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

    let limit = getrlimit(Resource::Nofile);
    let wanted = MOST_CONNECTIONS.saturating_add(OTHER_FILES);
    let wanted = limit.maximum.map_or(wanted, |most| most.min(wanted));
    let allowed = limit.current.unwrap_or(wanted);
    if allowed >= wanted {
        return allowed;
    }
    let raised = Rlimit {
        current: Some(wanted),
        maximum: limit.maximum,
    };
    setrlimit(Resource::Nofile, raised).map_or(allowed, |()| wanted)
}

#[cfg(not(unix))]
const fn open_files() -> u64 {
    1_024
}

fn connection_limit() -> Result<usize, String> {
    let files = open_files();
    let most = files.saturating_sub(OTHER_FILES).min(MOST_CONNECTIONS);
    if most < FEWEST_CONNECTIONS {
        let needed = OTHER_FILES.saturating_add(FEWEST_CONNECTIONS);
        return Err(format!(
            "this process may open {files} files, and the server needs at least {needed}; raise the limit with `ulimit -n`"
        ));
    }
    Ok(usize::try_from(most).unwrap_or(usize::MAX))
}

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
    pub(super) resolver: &'a Arc<PrincipalResolver>,
    pub(super) wal: Option<&'a WalCheckpointer>,
}

enum MaintenanceEvent {
    Checkpoint,
    Stop,
}

struct ConnectionCtx<'env> {
    cell: &'env LocalCell,
    clock: &'env HostClock,
    hooks: &'env ServeHooks<'env>,
    live_hub: Arc<LiveHub>,
    maint_sender: mpsc::SyncSender<MaintenanceEvent>,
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

fn record_committed_write(ctx: &ConnectionCtx<'_>, writer: Option<&str>) {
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
        cell.close_idle_reads();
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
    let (tx, rx) = mpsc::sync_channel::<Job>(MOST_REQUESTS);
    let limits = Limits {
        connections: connection_limit()?,
        threads: live_workers_wanted().min(MOST_SOCKET_THREADS),
    };
    let (maint_sender, maint_receiver) = mpsc::sync_channel::<MaintenanceEvent>(4);
    let live_hub = Arc::new(LiveHub::new(hooks.resolver, limits.connections));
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
        let mut live_workers = 0_usize;
        for idx in 0..live_workers_wanted() {
            let hub = Arc::clone(&live_hub);
            let live_clock = matches!(clock, HostClock::Live);
            live_workers = live_workers.saturating_add(usize::from(
                std::thread::Builder::new()
                    .name(format!("norn-live-{idx}"))
                    .spawn_scoped(scope, move || hub.serve_room(cell, live_clock))
                    .is_ok(),
            ));
        }
        let hub = Arc::clone(&live_hub);
        let renewing = std::thread::Builder::new()
            .name("norn-live-renew".to_owned())
            .spawn_scoped(scope, move || hub.serve_renewals(cell.scope()));
        if live_workers == 0 || renewing.is_err() {
            live_hub.end();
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
            };
            if std::thread::Builder::new()
                .name(format!("norn-dev-http-{idx}"))
                .spawn_scoped(scope, move || {
                    loop {
                        let next = rx.lock().ok().and_then(|guard| guard.recv().ok());
                        let Some(job) = next else {
                            break;
                        };
                        let _handled = contained("answering a request", || answer_job(job, &ctx));
                    }
                })
                .is_ok()
            {
                spawned = spawned.saturating_add(1);
            }
        }
        let served = if spawned == 0 {
            Err("failed to start a thread that answers requests".to_owned())
        } else {
            let floor = (Arc::clone(&live_hub), tx);
            socket_host::serve(listener, floor, &limits, stop, || live_hub.end())
                .map_err(|err| format!("failed to serve connections: {err}"))
        };
        live_hub.end();
        drop(running);
        let _stopped = maint_sender.try_send(MaintenanceEvent::Stop);
        drop(maint_sender);
        drop(count_sender);
        served
    })
}

fn answer_job(job: Job, ctx: &ConnectionCtx<'_>) {
    if Instant::now() >= job.expires {
        job.turn_away();
        return;
    }
    if matches!(ctx.clock, HostClock::Live)
        && let Some(now_ms) = wall_clock_ms()
    {
        let _advanced = ctx.cell.advance_clock_to(now_ms);
    }
    let request = &job.request;
    let reply = if job.asks_live() {
        open_live_socket((ctx.cell, &ctx.live_hub), request).map_or_else(Reply::Answer, Reply::Live)
    } else {
        let routed = (ctx.hooks.dispatch)(request);
        if routed.committed {
            record_committed_write(ctx, routed.writer.as_deref());
        }
        Reply::Answer(routed.response)
    };
    job.answer(reply);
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
    who: &SignedIn,
) -> RoutedResponse {
    if req.path == SUBSCRIBE_PATH {
        if req.method != "GET" {
            return RoutedResponse::plain(HttpResponse::method_not_allowed("GET"));
        }
        return RoutedResponse::plain(upgrade_required_response());
    }
    RoutedResponse {
        writer: who.actor().map(|actor| actor.user_id.clone()),
        ..observe_dispatch(cell, req, || who.ask(|actor| cell.dispatch(req, actor)))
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
    let kind = if auth.is_ephemeral() {
        "ephemeral"
    } else {
        "NORN_DEV_TOKEN"
    };
    let _written = writeln!(
        stderr,
        "norn dev listening on http://{bound} (org={}, env={}, {kind} token={})",
        args.org,
        args.env,
        auth.token()
    );
    let refusals = cell.access_refusals(true);
    let laws = cell.laws_only_actions_decide();
    for refusal in refusals.into_iter().chain(cell.marked_parts()).chain(laws) {
        let _written = writeln!(stderr, "warning: {refusal}");
    }
    drop(stderr);
    let resolver = Arc::new(auth.into_resolver());
    let dispatch = |req: &HttpRequest| {
        if req.path == "/healthz" || req.path == "/readyz" {
            return RoutedResponse::plain(cell.dispatch(req, None));
        }
        let now_secs = Duration::from_millis(cell.clock_ms()).as_secs();
        match resolver.lease(req, cell.scope(), (now_secs, LeaseEnd::WithLeeway)) {
            Ok(lease) => route_request_outcome(&cell, req, lease.who()),
            Err(refusal) => RoutedResponse::plain(HttpResponse::refusal(&refusal)),
        }
    };
    let hooks = ServeHooks {
        dispatch: &dispatch,
        resolver: &resolver,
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
    match resolver.lease(req, cell.scope(), (now_secs, LeaseEnd::WithLeeway)) {
        Ok(lease) => route_request_outcome(cell, req, lease.who()).response,
        Err(refusal) => HttpResponse::refusal(&refusal),
    }
}
