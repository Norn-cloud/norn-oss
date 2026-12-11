//! `norn dev`: loopback-only HTTP/1.1 local development cell over `LocalCell`.
//!
//! Refuses non-loopback bind addresses fail-closed, bounds request head and body
//! sizes (`MAX_BODY_BYTES = 2 MiB`), enforces a whole-request deadline, requires
//! a per-server local session secret (`NORN_DEV_TOKEN` or cryptographically
//! random ephemeral token) on every HTTP request, rejects duplicate or
//! conflicting authority/scope headers fail-closed (`400`), and dispatches
//! directly to the real `norn-api` services.

use std::collections::BTreeMap;
use std::io::{BufReader, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use clap::Args;
use norn_api::actions::{ActionAnswer, ActionQuery};
use norn_api::cell_definitions::{APPLY_PATH, PLAN_PATH};
use norn_api::local_cell::LocalCell;
use norn_api::object_query::ObjectQueryParams;
use norn_api::refusal::Refusal;
use norn_api::routes::DefinitionsQuery;
use norn_api::scope::ScopeQuery;
use serde_json::{Map, Value, json};

use crate::authoring::CommandOutput;

use super::boot_local_cell;
use super::dev_auth::{
    DEV_TOKEN_ENV, DevAuth, authenticate_dev_session, extract_actor, single_header,
    validate_request_headers,
};
use super::http_wire::{
    HttpRequest, HttpResponse, attach_bad_request_hint, bad_request_with_hint, disclosed_ok,
    encoded_json_response, method_not_allowed, parse_query, percent_decode_path, read_http_request,
    refusal_response, synthetic_refusal, write_http_response,
};
use super::pack::PackInput;

const IO_TIMEOUT: Duration = Duration::from_secs(30);
const TIMER_POLL_CAP: Duration = Duration::from_secs(1);
const DEV_WORKERS: usize = 4;
const MAX_PENDING_CONNECTIONS: usize = 64;

#[allow(
    clippy::disallowed_methods,
    reason = "the local dev server is the trusted host boundary that supplies live wall time"
)]
fn wall_clock_ms() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
}

fn current_wake_ms(cell: &LocalCell, live_clock: bool) -> u64 {
    if live_clock {
        wall_clock_ms().map_or_else(|| cell.clock_ms(), |wall| cell.advance_clock_to(wall))
    } else {
        cell.clock_ms()
    }
}

fn wake_due_timers(cell: &LocalCell, live_clock: bool) -> bool {
    let now_ms = current_wake_ms(cell, live_clock);
    if let Ok(Some(due)) = cell.next_due_timer()
        && due <= now_ms
    {
        return cell.run_due_timers_at(now_ms).is_ok();
    }
    true
}

fn timer_wake_sleep(cell: &LocalCell, live_clock: bool) -> Duration {
    let now_ms = current_wake_ms(cell, live_clock);
    match cell.next_due_timer() {
        Ok(Some(due)) if due <= now_ms => Duration::from_millis(10),
        Ok(Some(due)) => Duration::from_millis(due.saturating_sub(now_ms)).min(TIMER_POLL_CAP),
        Ok(None) | Err(_) => TIMER_POLL_CAP,
    }
}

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
    /// Optional fixed initial clock timestamp in epoch milliseconds (deterministic test/dev mode).
    #[arg(long)]
    pub(crate) clock_ms: Option<u64>,
}

/// Parse `--bind` and enforce loopback-only binding fail-closed.
pub(super) fn parse_loopback_bind(bind: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = bind
        .parse()
        .map_err(|err| format!("invalid --bind address `{bind}`: {err}"))?;
    if !addr.ip().is_loopback() {
        return Err(format!(
            "refusing non-loopback bind `{bind}`: norn dev only listens on loopback addresses (127.0.0.1 or [::1])"
        ));
    }
    Ok(addr)
}

/// The app pack `norn dev` installs: `--source` or `--artifacts`, else the app
/// rooted at `dir` when it holds a `norn.json` manifest (bare `norn dev`).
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

/// Execute `norn dev`: verify loopback bind, generate/load session token, boot
/// the local cell, and serve HTTP/1.1.
pub(crate) fn execute_dev(args: &DevArgs) -> CommandOutput {
    let addr = match parse_loopback_bind(&args.bind) {
        Ok(addr) => addr,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    let auth = match DevAuth::from_env_or_generate() {
        Ok(auth) => auth,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    let app_pack = dev_app_pack(&args.pack, Path::new("."));
    let effective_base = crate::authoring::base_packs::expand_foundation_base(
        args.foundation.foundation,
        &args.base,
    );
    let live_clock = args.clock_ms.is_none();
    let start_clock_ms = args.clock_ms.or_else(wall_clock_ms);
    let cell = match boot_local_cell(
        &args.org,
        &args.env,
        start_clock_ms,
        args.db.as_deref(),
        &effective_base,
        app_pack.as_ref(),
    ) {
        Ok(cell) => cell,
        Err(failure) => return failure.into_output(),
    };
    let listener = match TcpListener::bind(addr) {
        Ok(listener) => listener,
        Err(err) => {
            return CommandOutput::usage_or_io_error(&format!("failed to bind `{addr}`: {err}"));
        }
    };
    let bound = listener.local_addr().unwrap_or(addr);
    let mode = if args.db.is_some() {
        "sqlite"
    } else {
        "in-memory"
    };
    let token_banner = if auth.is_from_env() {
        "<from NORN_DEV_TOKEN environment>"
    } else {
        auth.token()
    };
    let mut stderr = std::io::stderr().lock();
    let _written = writeln!(
        stderr,
        "norn dev listening on http://{bound} (org={}, env={}, storage={mode})",
        args.org, args.env
    );
    let _written = writeln!(
        stderr,
        "norn dev trust model: loopback-only; every request requires X-Norn-Dev-Token or Authorization: Bearer <token>; X-Norn-Actor + X-Norn-Roles simulate callers only after token auth"
    );
    let _written = writeln!(stderr, "{DEV_TOKEN_ENV}={token_banner}");
    drop(stderr);
    serve_listener_with_clock(&listener, &cell, &auth, live_clock);
    CommandOutput::ok(String::new())
}

fn serve_listener_with_clock(
    listener: &TcpListener,
    cell: &LocalCell,
    auth: &DevAuth,
    live_clock: bool,
) {
    let (tx, rx) = mpsc::sync_channel::<(TcpStream, Instant)>(MAX_PENDING_CONNECTIONS);
    let (stop_tx, stop_rx) = mpsc::sync_channel::<()>(1);
    let rx = Mutex::new(rx);
    std::thread::scope(|scope| {
        let _timer_thread = std::thread::Builder::new()
            .name("norn-dev-timers".to_owned())
            .spawn_scoped(scope, move || {
                loop {
                    let wait = if wake_due_timers(cell, live_clock) {
                        timer_wake_sleep(cell, live_clock)
                    } else {
                        TIMER_POLL_CAP
                    };
                    match stop_rx.recv_timeout(wait) {
                        Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
            });
        let mut spawned = 0_usize;
        for idx in 0..DEV_WORKERS {
            let rx = &rx;
            if std::thread::Builder::new()
                .name(format!("norn-dev-http-{idx}"))
                .spawn_scoped(scope, move || {
                    loop {
                        let next = rx.lock().ok().and_then(|guard| guard.recv().ok());
                        let Some((stream, deadline)) = next else {
                            break;
                        };
                        let _woke = wake_due_timers(cell, live_clock);
                        let _handled = handle_connection_by_deadline(&stream, cell, auth, deadline);
                    }
                })
                .is_ok()
            {
                spawned = spawned.saturating_add(1);
            }
        }
        if spawned == 0 {
            drop(tx);
            for stream in listener.incoming().flatten() {
                let _woke = wake_due_timers(cell, live_clock);
                let _handled = handle_connection(&stream, cell, auth);
            }
            drop(stop_tx);
            return;
        }
        for stream in listener.incoming().flatten() {
            if let Some(deadline) = Instant::now().checked_add(IO_TIMEOUT) {
                let _queued = tx.try_send((stream, deadline));
            }
        }
        drop(tx);
        drop(stop_tx);
    });
}

/// Handle one bounded HTTP/1.1 request on `stream` under the default 30s whole-request deadline.
pub(super) fn handle_connection(
    stream: &TcpStream,
    cell: &LocalCell,
    auth: &DevAuth,
) -> std::io::Result<()> {
    handle_connection_with_timeout(stream, cell, auth, IO_TIMEOUT)
}

/// Handle one bounded HTTP/1.1 request on `stream` under an explicit whole-request `timeout`.
pub(super) fn handle_connection_with_timeout(
    stream: &TcpStream,
    cell: &LocalCell,
    auth: &DevAuth,
    timeout: Duration,
) -> std::io::Result<()> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| std::io::Error::other("request deadline overflow"))?;
    handle_connection_by_deadline(stream, cell, auth, deadline)
}

fn handle_connection_by_deadline(
    stream: &TcpStream,
    cell: &LocalCell,
    auth: &DevAuth,
    deadline: Instant,
) -> std::io::Result<()> {
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        return Ok(());
    };
    if remaining.is_zero() {
        return Ok(());
    }
    stream.set_read_timeout(Some(remaining))?;
    stream.set_write_timeout(Some(remaining))?;
    stream.set_nodelay(true)?;
    let mut reader = BufReader::new(stream);
    let response = match read_http_request(&mut reader, deadline) {
        Ok(request) => dispatch_http_request(cell, auth, &request),
        Err(resp) => resp,
    };
    write_http_response(stream, &response)
}

/// Dispatch one parsed HTTP/1.1 request against `cell` after validating headers
/// and authenticating the local session secret.
pub(super) fn dispatch_http_request(
    cell: &LocalCell,
    auth: &DevAuth,
    req: &HttpRequest,
) -> HttpResponse {
    if let Err(resp) = validate_request_headers(&req.headers) {
        return resp;
    }
    if let Err(resp) = authenticate_dev_session(&req.headers, auth) {
        return resp;
    }
    if req.path == "/" {
        if req.method != "GET" {
            return method_not_allowed("GET");
        }
        return index_response(cell);
    }
    if req.path == "/health" {
        if req.method != "GET" {
            return method_not_allowed("GET");
        }
        return health_response(cell);
    }
    if req.path == "/openapi.json" {
        if req.method != "GET" {
            return method_not_allowed("GET");
        }
        return openapi_response(cell);
    }
    if req.path == "/v1/capabilities" {
        if req.method != "GET" {
            return method_not_allowed("GET");
        }
        return capabilities_response(cell);
    }
    if req.path == "/v1/defs" || req.path == "/v1/definitions" {
        if req.method != "GET" {
            return method_not_allowed("GET");
        }
        return route_defs(cell, req);
    }
    if req.path == norn_api::label_routes::LABELS_PATH {
        if req.method != "GET" {
            return method_not_allowed("GET");
        }
        return route_labels(cell, req);
    }
    if req.path == PLAN_PATH {
        if req.method != "POST" {
            return method_not_allowed("POST");
        }
        return route_plan(cell, req);
    }
    if req.path == APPLY_PATH {
        if req.method != "POST" {
            return method_not_allowed("POST");
        }
        return route_apply(cell, req);
    }
    if req.path == "/v1/actions" {
        let _woke = wake_due_timers(cell, false);
        return route_action_catalog(cell, req);
    }
    if let Some(action_seg) = req.path.strip_prefix("/v1/actions/") {
        if req.method != "POST" {
            return method_not_allowed("POST");
        }
        let _woke = wake_due_timers(cell, false);
        return route_action(cell, req, action_seg);
    }
    if let Some(obj_rest) = req.path.strip_prefix("/v1/objects/") {
        let _woke = wake_due_timers(cell, false);
        return route_objects(cell, req, obj_rest);
    }
    if let Some(raw_view) = req.path.strip_prefix(norn_api::view_routes::VIEW_PREFIX) {
        let _woke = wake_due_timers(cell, false);
        return route_view(cell, req, raw_view);
    }
    synthetic_refusal(
        404,
        "route.not_found",
        "visibility",
        "unknown route",
        &format!("route `{}` is not served by norn dev", req.path),
    )
}

fn dev_routes_catalog(org: &str, env: &str) -> Value {
    json!([
        { "method": "GET", "path": "/", "description": "Dev server discovery index" },
        { "method": "GET", "path": "/health", "description": "Cell health and bound scope" },
        { "method": "GET", "path": "/openapi.json", "description": "OpenAPI schema for Norn core contracts and local dev routes" },
        { "method": "GET", "path": "/v1/capabilities", "description": "Discoverable local cell capabilities and routes" },
        { "method": "GET", "path": format!("/v1/definitions?orgId={org}&environmentId={env}"), "description": "Read active definitions (alias: /v1/defs)" },
        { "method": "GET", "path": format!("/v1/labels?orgId={org}&environmentId={env}&locale={{bcp47}}"), "description": "Resolve layered localized labels with deterministic ETag and RTL metadata" },
        { "method": "GET", "path": format!("/v1/objects/{{type}}?orgId={org}&environmentId={env}"), "description": "Query objects of a type" },
        { "method": "GET", "path": format!("/v1/objects/{{type}}/{{id}}?orgId={org}&environmentId={env}"), "description": "Fetch one object by id" },
        { "method": "POST", "path": format!("/v1/objects/{{type}}/{{id}}/reveal?orgId={org}&environmentId={env}"), "description": "Reveal one marked property with an audited ledger receipt" },
        { "method": "GET", "path": format!("/v1/views/{{viewId}}?orgId={org}&environmentId={env}&limit={{limit}}"), "description": "Execute a Norn.view under the caller's clearance" },
        { "method": "GET", "path": format!("/v1/actions?orgId={org}&environmentId={env}&objectKind={{type}}&objectId={{id}}"), "description": "List the actions the caller may call, with their form and confirmation metadata" },
        { "method": "POST", "path": format!("/v1/actions/{{actionId}}:call?orgId={org}&environmentId={env}"), "description": "Invoke a governed action" },
        { "method": "POST", "path": format!("{PLAN_PATH}?orgId={org}&environmentId={env}"), "description": "Plan a definitions update" },
        { "method": "POST", "path": format!("{APPLY_PATH}?orgId={org}&environmentId={env}"), "description": "Apply a definitions update" },
    ])
}

fn dev_auth_metadata() -> Value {
    json!({
        "tokenHeaders": [
            "Authorization: Bearer <NORN_DEV_TOKEN>",
            "X-Norn-Dev-Token: <NORN_DEV_TOKEN>",
        ],
        "actorHeaders": [
            "X-Norn-Actor: <actor>",
            "X-Norn-Roles: <role1,role2>",
        ],
        "note": "Send Authorization: Bearer <NORN_DEV_TOKEN> or X-Norn-Dev-Token on every request. Use X-Norn-Dev-Token (not Authorization) when also sending X-Norn-Actor and X-Norn-Roles.",
    })
}

fn index_response(cell: &LocalCell) -> HttpResponse {
    let org = cell.scope().org_id.as_str();
    let env = cell.scope().environment_id.as_str();
    let body = json!({
        "format": "norn/dev-index@1",
        "status": "ok",
        "scope": { "orgId": org, "environmentId": env },
        "auth": dev_auth_metadata(),
        "routes": dev_routes_catalog(org, env),
        "examples": {
            "health": "curl -H \"Authorization: Bearer $NORN_DEV_TOKEN\" 'http://127.0.0.1:4040/health'",
            "capabilities": "curl -H \"Authorization: Bearer $NORN_DEV_TOKEN\" 'http://127.0.0.1:4040/v1/capabilities'",
            "openapi": "curl -H \"Authorization: Bearer $NORN_DEV_TOKEN\" 'http://127.0.0.1:4040/openapi.json'",
            "definitions": format!("curl -H \"X-Norn-Dev-Token: $NORN_DEV_TOKEN\" -H 'X-Norn-Actor: dev' -H 'X-Norn-Roles: owner' 'http://127.0.0.1:4040/v1/definitions?orgId={org}&environmentId={env}'"),
            "objects": format!("curl -H \"X-Norn-Dev-Token: $NORN_DEV_TOKEN\" -H 'X-Norn-Actor: dev' -H 'X-Norn-Roles: owner' 'http://127.0.0.1:4040/v1/objects/<Type>?orgId={org}&environmentId={env}'"),
        },
    });
    HttpResponse::json(200, body.to_string())
}

fn health_response(cell: &LocalCell) -> HttpResponse {
    let org = cell.scope().org_id.as_str();
    let env = cell.scope().environment_id.as_str();
    let mut obj = Map::new();
    obj.insert("ok".to_owned(), Value::Bool(true));
    obj.insert("status".to_owned(), Value::from("ok"));
    obj.insert("org".to_owned(), Value::from(org));
    obj.insert("env".to_owned(), Value::from(env));
    obj.insert(
        "scope".to_owned(),
        json!({ "orgId": org, "environmentId": env }),
    );
    HttpResponse::json(200, Value::Object(obj).to_string())
}

fn openapi_response(cell: &LocalCell) -> HttpResponse {
    let org = cell.scope().org_id.as_str();
    let env = cell.scope().environment_id.as_str();
    match norn_api::openapi::openapi_json() {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(mut doc) => {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert(
                        "x-norn-dev".to_owned(),
                        json!({
                            "scope": { "orgId": org, "environmentId": env },
                            "routes": dev_routes_catalog(org, env),
                        }),
                    );
                }
                HttpResponse::json(200, doc.to_string())
            }
            Err(_) => HttpResponse::json(200, raw),
        },
        Err(err) => refusal_response(&Refusal::host(err)),
    }
}

fn capabilities_response(cell: &LocalCell) -> HttpResponse {
    let org = cell.scope().org_id.as_str();
    let env = cell.scope().environment_id.as_str();
    let active_version = cell.active_definitions_version().ok().flatten();
    let body = json!({
        "format": "norn/dev-capabilities@1",
        "scope": { "orgId": org, "environmentId": env },
        "activeDefinitionsVersion": active_version,
        "openapi": "/openapi.json",
        "auth": dev_auth_metadata(),
        "routes": dev_routes_catalog(org, env),
    });
    HttpResponse::json(200, body.to_string())
}

fn scope_hint(cell: &LocalCell) -> String {
    let org = cell.scope().org_id.as_str();
    let env = cell.scope().environment_id.as_str();
    format!(
        "Include ?orgId={org}&environmentId={env} (or X-Norn-Org-Id / X-Norn-Environment-Id headers), and pass X-Norn-Actor and X-Norn-Roles with X-Norn-Dev-Token."
    )
}

fn route_defs(cell: &LocalCell, req: &HttpRequest) -> HttpResponse {
    let (scope, query_map) = match extract_scope_and_query(cell, req) {
        Ok(pair) => pair,
        Err(err_response) => return err_response,
    };
    let version = match query_map.get("version") {
        None => None,
        Some(raw) => match raw.parse::<u64>() {
            Ok(ver) => Some(ver),
            Err(_err) => {
                return bad_request_with_hint(
                    "request.invalid",
                    "version must be a u64",
                    "Pass an unsigned integer ?version=<u64> or omit version to read the active definitions.",
                );
            }
        },
    };
    let actor = extract_actor(&req.headers);
    let defs_query = DefinitionsQuery {
        org_id: scope.org_id,
        environment_id: scope.environment_id,
        version,
    };
    match cell.get_defs(&defs_query, actor.as_ref()) {
        Ok(defs) => encoded_json_response(200, serde_json::to_string(&defs)),
        Err(refusal) => attach_bad_request_hint(refusal_response(&refusal), &scope_hint(cell)),
    }
}

fn route_labels(cell: &LocalCell, req: &HttpRequest) -> HttpResponse {
    let (scope, query_map) = match extract_scope_and_query(cell, req) {
        Ok(pair) => pair,
        Err(err_response) => return err_response,
    };
    let version = match query_map.get("version") {
        None => None,
        Some(raw) => match raw.parse::<u64>() {
            Ok(ver) => Some(ver),
            Err(_err) => {
                return bad_request_with_hint(
                    "request.invalid",
                    "version must be a u64",
                    "Pass an unsigned integer ?version=<u64> or omit version to read active labels.",
                );
            }
        },
    };
    let actor = extract_actor(&req.headers);
    let query = norn_api::label_routes::LabelsQuery {
        org_id: scope.org_id,
        environment_id: scope.environment_id,
        locale: query_map.get("locale").cloned().unwrap_or_default(),
        version,
    };
    let if_none_match = req
        .headers
        .get("if-none-match")
        .and_then(|vals| vals.first())
        .map(String::as_str);
    match cell.get_labels(&query, actor.as_ref()) {
        Ok(catalog) => {
            if norn_api::label_routes::etag_matches(if_none_match, &catalog.etag) {
                return HttpResponse::with_etag(304, String::new(), catalog.etag);
            }
            match serde_json::to_string(&catalog) {
                Ok(body) => HttpResponse::with_etag(200, body, catalog.etag),
                Err(err) => refusal_response(&Refusal::host(err)),
            }
        }
        Err(refusal) => attach_bad_request_hint(refusal_response(&refusal), &scope_hint(cell)),
    }
}

fn route_plan(cell: &LocalCell, req: &HttpRequest) -> HttpResponse {
    let (scope, _query_map) = match extract_scope_and_query(cell, req) {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    let actor = extract_actor(&req.headers);
    match cell.plan_definitions(&scope, actor.as_ref(), &req.body) {
        Ok(plan) => encoded_json_response(200, serde_json::to_string(&plan)),
        Err(refusal) => attach_bad_request_hint(refusal_response(&refusal), &scope_hint(cell)),
    }
}

fn route_apply(cell: &LocalCell, req: &HttpRequest) -> HttpResponse {
    let (scope, _query_map) = match extract_scope_and_query(cell, req) {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    let actor = extract_actor(&req.headers);
    match cell.apply_definitions(&scope, actor.as_ref(), &req.body) {
        Ok(applied) => encoded_json_response(200, serde_json::to_string(&applied)),
        Err(refusal) => attach_bad_request_hint(refusal_response(&refusal), &scope_hint(cell)),
    }
}

fn route_action(cell: &LocalCell, req: &HttpRequest, raw_segment: &str) -> HttpResponse {
    let (scope, query_map) = match extract_scope_and_query(cell, req) {
        Ok(pair) => pair,
        Err(err_response) => return err_response,
    };
    let version = match query_map.get("version") {
        None => None,
        Some(raw) => match raw.parse::<u64>() {
            Ok(ver) => Some(ver),
            Err(_err) => {
                return bad_request_with_hint(
                    "request.invalid",
                    "version must be a u64",
                    "Pass an unsigned integer ?version=<u64> or omit version to target active definitions.",
                );
            }
        },
    };
    let stripped = raw_segment.strip_suffix(":call").unwrap_or(raw_segment);
    if stripped.is_empty() || stripped.contains('/') {
        return bad_request_with_hint(
            "request.invalid",
            "actionId path segment is invalid",
            "Call POST /v1/actions/{actionId}:call with a non-empty actionId.",
        );
    }
    let action_id = match percent_decode_path(stripped) {
        Ok(id) => id,
        Err(err) => {
            return bad_request_with_hint(
                "request.invalid",
                &err,
                "Percent-encode special characters in the {actionId} path segment.",
            );
        }
    };
    let actor = extract_actor(&req.headers);
    let query = ActionQuery {
        org_id: scope.org_id,
        environment_id: scope.environment_id,
        version,
    };
    match cell.call_action(&query, actor.as_ref(), &action_id, &req.body) {
        Ok(ActionAnswer::Receipt(receipt)) => {
            encoded_json_response(200, serde_json::to_string(&receipt))
        }
        Ok(ActionAnswer::Pending(pending)) => {
            encoded_json_response(202, serde_json::to_string(&pending))
        }
        Err(refusal) => attach_bad_request_hint(
            refusal_response(&refusal),
            "Send JSON body {\"input\":{...},\"idempotencyKey\":\"...\"} with X-Norn-Actor, X-Norn-Roles, and ?orgId=...&environmentId=...",
        ),
    }
}

fn route_objects(cell: &LocalCell, req: &HttpRequest, rest: &str) -> HttpResponse {
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        [raw_type] if !raw_type.is_empty() => {
            if req.method != "GET" {
                return method_not_allowed("GET");
            }
            let (scope, query_map) = match extract_scope_and_query(cell, req) {
                Ok(pair) => pair,
                Err(err_response) => return err_response,
            };
            let actor = extract_actor(&req.headers);
            let object_type = match percent_decode_path(raw_type) {
                Ok(ty) => ty,
                Err(err) => {
                    return bad_request_with_hint(
                        "request.invalid",
                        &err,
                        "Percent-encode special characters in the {type} path segment.",
                    );
                }
            };
            let params = ObjectQueryParams {
                limit: query_map.get("limit").cloned(),
                sort: query_map.get("sort").cloned(),
                filter: query_map.get("filter").cloned(),
                after: query_map.get("after").cloned(),
            };
            match cell.query_objects(&scope, actor.as_ref(), &object_type, &params) {
                Ok(page) => disclosed_ok(&page),
                Err(refusal) => {
                    attach_bad_request_hint(refusal_response(&refusal), &scope_hint(cell))
                }
            }
        }
        [raw_type, raw_id] if !raw_type.is_empty() && !raw_id.is_empty() => {
            if req.method != "GET" {
                return method_not_allowed("GET");
            }
            let (scope, _query_map) = match extract_scope_and_query(cell, req) {
                Ok(pair) => pair,
                Err(err_response) => return err_response,
            };
            let actor = extract_actor(&req.headers);
            let (object_type, id) =
                match (percent_decode_path(raw_type), percent_decode_path(raw_id)) {
                    (Ok(ty), Ok(id)) => (ty, id),
                    (Err(err), _) | (_, Err(err)) => {
                        return bad_request_with_hint(
                            "request.invalid",
                            &err,
                            "Percent-encode special characters in /v1/objects/{type}/{id}.",
                        );
                    }
                };
            match cell.get_object(&scope, actor.as_ref(), &object_type, &id) {
                Ok(record) => disclosed_ok(&record),
                Err(refusal) => {
                    attach_bad_request_hint(refusal_response(&refusal), &scope_hint(cell))
                }
            }
        }
        [raw_type, raw_id, "reveal"] if !raw_type.is_empty() && !raw_id.is_empty() => {
            route_object_reveal(cell, req, raw_type, raw_id)
        }
        _ => synthetic_refusal(
            404,
            "route.not_found",
            "visibility",
            "unknown object route",
            "expected /v1/objects/{type}, /v1/objects/{type}/{id}, or /v1/objects/{type}/{id}/reveal",
        ),
    }
}

fn route_view(cell: &LocalCell, req: &HttpRequest, raw_view: &str) -> HttpResponse {
    if req.method != "GET" {
        return method_not_allowed("GET");
    }
    let (scope, query_map) = match extract_scope_and_query(cell, req) {
        Ok(pair) => pair,
        Err(err_response) => return err_response,
    };
    let view_id = match percent_decode_path(raw_view) {
        Ok(id) if !id.is_empty() && !raw_view.contains('/') => id,
        Ok(_) | Err(_) => {
            return bad_request_with_hint(
                "request.invalid",
                "the view id is not one percent-encoded path segment",
                "Percent-encode the view id in /v1/views/{viewId}.",
            );
        }
    };
    let actor = extract_actor(&req.headers);
    let limit = query_map.get("limit").map(String::as_str);
    match cell.query_view(&scope, actor.as_ref(), &view_id, limit) {
        Ok(rows) => encoded_json_response(200, serde_json::to_string(&rows)),
        Err(refusal) => attach_bad_request_hint(refusal_response(&refusal), &scope_hint(cell)),
    }
}

fn route_action_catalog(cell: &LocalCell, req: &HttpRequest) -> HttpResponse {
    if req.method != "GET" {
        return method_not_allowed("GET");
    }
    let (scope, query_map) = match extract_scope_and_query(cell, req) {
        Ok(pair) => pair,
        Err(err_response) => return err_response,
    };
    let query = norn_api::action_catalog::ActionCatalogQuery {
        org_id: scope.org_id,
        environment_id: scope.environment_id,
        object_kind: query_map.get("objectKind").cloned(),
        object_id: query_map.get("objectId").cloned(),
    };
    let actor = extract_actor(&req.headers);
    match cell.list_actions(&query, actor.as_ref()) {
        Ok(catalog) => encoded_json_response(200, serde_json::to_string(&catalog)),
        Err(refusal) => attach_bad_request_hint(refusal_response(&refusal), &scope_hint(cell)),
    }
}

fn route_object_reveal(
    cell: &LocalCell,
    req: &HttpRequest,
    raw_type: &str,
    raw_id: &str,
) -> HttpResponse {
    if req.method != "POST" {
        return method_not_allowed("POST");
    }
    let (scope, _query_map) = match extract_scope_and_query(cell, req) {
        Ok(pair) => pair,
        Err(err_response) => return err_response,
    };
    let actor = extract_actor(&req.headers);
    let (object_type, id) = match (percent_decode_path(raw_type), percent_decode_path(raw_id)) {
        (Ok(ty), Ok(id)) => (ty, id),
        (Err(err), _) | (_, Err(err)) => {
            return bad_request_with_hint(
                "request.invalid",
                &err,
                "Percent-encode special characters in /v1/objects/{type}/{id}/reveal.",
            );
        }
    };
    let request: norn_api::privacy::NornRevealRequest = match serde_json::from_str(&req.body) {
        Ok(request) => request,
        Err(err) => {
            return bad_request_with_hint(
                "request.invalid",
                &format!("the request body is not a reveal: {err}"),
                "Send JSON body {\"property\":\"...\",\"idempotencyKey\":\"...\",\"purpose\":\"...\"}.",
            );
        }
    };
    match cell.reveal_object_property(&scope, actor.as_ref(), &object_type, &id, &request) {
        Ok(revealed) => encoded_json_response(200, serde_json::to_string(&revealed)),
        Err(refusal) => attach_bad_request_hint(refusal_response(&refusal), &scope_hint(cell)),
    }
}

fn extract_scope_and_query(
    cell: &LocalCell,
    req: &HttpRequest,
) -> Result<(ScopeQuery, BTreeMap<String, String>), HttpResponse> {
    let hint = scope_hint(cell);
    let query_map = parse_query(&req.query)
        .map_err(|err| bad_request_with_hint("request.invalid", &err, &hint))?;
    let header_org = single_header(&req.headers, "x-norn-org-id")
        .or_else(|| single_header(&req.headers, "x-norn-org"))
        .map(str::to_owned);
    let header_env = single_header(&req.headers, "x-norn-environment-id")
        .or_else(|| single_header(&req.headers, "x-norn-env"))
        .map(str::to_owned);
    let query_org = query_map.get("orgId").cloned();
    let query_env = query_map.get("environmentId").cloned();
    if let (Some(q), Some(h)) = (&query_org, &header_org)
        && q != h
    {
        return Err(bad_request_with_hint(
            "request.invalid",
            "conflicting orgId query parameter and header",
            &hint,
        ));
    }
    if let (Some(q), Some(h)) = (&query_env, &header_env)
        && q != h
    {
        return Err(bad_request_with_hint(
            "request.invalid",
            "conflicting environmentId query parameter and header",
            &hint,
        ));
    }
    let org_id = query_org.or(header_org);
    let environment_id = query_env.or(header_env);
    if org_id.is_none() || environment_id.is_none() {
        let missing = match (&org_id, &environment_id) {
            (None, None) => "orgId and environmentId",
            (None, Some(_)) => "orgId",
            (Some(_), None) => "environmentId",
            (Some(_), Some(_)) => "",
        };
        return Err(bad_request_with_hint(
            "scope.missing",
            &format!("missing required scope parameter(s): {missing}"),
            &hint,
        ));
    }
    Ok((
        ScopeQuery {
            org_id,
            environment_id,
        },
        query_map,
    ))
}
