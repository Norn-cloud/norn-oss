//! A bounded HTTP/1.1 transport for the dev host over the same dispatch the
//! Durable Object host uses (`norn_cell_do::server`). It carries method, path,
//! query, the `Authorization` header and a bounded body, nothing else.
//!
//! DEV-KEEPALIVE-1: a connection stays open for the client's next
//! request until the client closes it, asks `connection: close` or idles past
//! [`IDLE`]. Bun's `fetch` reuses a pooled connection even after a
//! `connection: close` answer, so a host that closed after one answer reset
//! that client's next request. Each connection gets its own thread, and at
//! most [`WORKERS`] requests are answered at once (DEV-CONCURRENT-1), so a long
//! request (a load) never holds the others back.
use std::io::{BufRead, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Duration;

use crate::server::{self, Request, Response};
use norn_api::analytics_routes::{EngineQuestions, Transport};
use norn_api::host::DevHost;
use norn_api::refusal::Refusal;
use norn_cell::engine::NativeEngine;

use super::policy::{DevMetrics, DevPrincipals};

/// Longest accepted body, in bytes; the action route's own bound is lower.
const MAX_BODY_BYTES: usize = 512 * 1024;
/// How long a connection waits for a request (the first or the next) before
/// it closes.
const IDLE: Duration = Duration::from_secs(10);
/// Most connections held open at once. Past it a connection is answered once
/// and closed, up to [`MAX_THREADS`]; beyond [`MAX_THREADS`], accepted sockets
/// are closed immediately so a flood cannot grow OS threads without bound.
const MAX_CONNECTIONS: usize = 32;
/// Hard ceiling on live connection threads spawned by the accept loop.
const MAX_THREADS: usize = MAX_CONNECTIONS * 2;
/// Body read chunk size: keeps incremental allocation small and re-arms the
/// request deadline on every syscall.
const BODY_CHUNK: usize = 8 * 1024;
/// Requests the dev host answers at once (DEV-CONCURRENT-1).
const WORKERS: usize = 4;

/// The serving state shared with the session: `None` until the first
/// revision is installed.
pub(crate) type Serving = Arc<RwLock<Option<DevHost<NativeEngine>>>>;

/// The project's connections: configured from the `NORN_*`
/// environment of `norn dev` (the development KEK is admitted), opened over
/// the project's cell file on the first authorized connection request
/// (CONN-AUTHZ-1), so an unprovisioned cell file stays fresh.
pub(crate) type DevConnections = crate::connections::Routes<NativeEngine>;

/// The dev host's connection routes over the cell file at `cell_path`.
///
/// # Errors
/// A malformed or refused connection configuration (a set
/// `NORN_EGRESS_PROXY`, EGRESS-PROXY-1): `norn dev` refuses to start.
pub(crate) fn dev_connections(cell_path: std::path::PathBuf) -> Result<DevConnections, String> {
    let config = crate::connections::Config::from_env(true)?;
    Ok(crate::connections::Routes::new(
        Ok(config),
        move || {
            NativeEngine::open(&cell_path, norn_cell::StoreOptions::default())
                .map_err(|error| error.to_string())
        },
        std::sync::Arc::new(crate::connections::egress::SystemLookup),
    ))
}

/// What every connection answers with.
struct Handler<'a> {
    serving: &'a Serving,
    principals: &'a DevPrincipals,
    questions: &'a DevMetrics,
    engine: Option<&'a dyn Transport>,
    connections: &'a DevConnections,
    /// DEV-CONCURRENT-1: how many requests are being answered, at most
    /// [`WORKERS`]. Each request runs on its connection's thread from start to
    /// answer, so its verified caller stays its own
    /// ([`crate::policy::CallerSlot`]); the cell is shared under its own lock,
    /// which a load takes one commit at a time (INGEST-YIELD-1).
    /// Ordering contract: requests on one connection are answered in the
    /// order they arrive. Across connections, requests are answered
    /// concurrently, once fully read; the cell orders their steps. A client
    /// that waits for an answer before sending its next request (every dev
    /// client) sees its causal order kept.
    answering: (Mutex<usize>, Condvar),
}

/// One of the [`WORKERS`] turns to answer a request, given back when dropped.
struct Turn<'a>(&'a (Mutex<usize>, Condvar));

impl<'a> Turn<'a> {
    fn take(gate: &'a (Mutex<usize>, Condvar)) -> Self {
        let (count, freed) = gate;
        let mut answering = count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *answering >= WORKERS {
            answering = freed
                .wait(answering)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *answering = answering.saturating_add(1);
        Self(gate)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let (count, freed) = self.0;
        let mut answering = count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *answering = answering.saturating_sub(1);
        freed.notify_one();
    }
}

impl Handler<'_> {
    fn answer(&self, parsed: &Parsed) -> Response {
        let _turn = Turn::take(&self.answering);
        dispatch(
            parsed,
            self.serving,
            self.principals,
            self.questions,
            self.engine,
            self.connections,
        )
    }
}

/// Serve `listener` until the process exits.
pub(crate) fn serve(
    listener: &TcpListener,
    serving: &Serving,
    principals: &DevPrincipals,
    questions: &DevMetrics,
    engine: Option<&dyn Transport>,
    connections: &DevConnections,
) {
    let handler = Handler {
        serving,
        principals,
        questions,
        engine,
        connections,
        answering: (Mutex::new(0), Condvar::new()),
    };
    let open = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for stream in listener.incoming().flatten() {
            let (handler, open) = (&handler, &open);
            let Some(slot) = Slot::take(open) else {
                drop(stream);
                continue;
            };
            let _ignored = std::thread::Builder::new()
                .name("norn-dev-http".to_owned())
                .spawn_scoped(scope, move || {
                    let _ignored = connection(&stream, handler, slot.within_bound);
                    drop(slot);
                });
        }
    });
}

/// One open connection, counted against [`MAX_THREADS`] (and persistent up to
/// [`MAX_CONNECTIONS`]) until dropped.
struct Slot<'a> {
    open: &'a AtomicUsize,
    within_bound: bool,
}

impl<'a> Slot<'a> {
    fn take(open: &'a AtomicUsize) -> Option<Self> {
        let previous = open
            .try_update(Ordering::AcqRel, Ordering::Acquire, |held| {
                (held < MAX_THREADS).then(|| held.saturating_add(1))
            })
            .ok()?;
        Some(Self {
            open,
            within_bound: previous < MAX_CONNECTIONS,
        })
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.open.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Answer `stream`'s requests in order; with `persistent` false, only its first.
fn connection(stream: &TcpStream, handler: &Handler<'_>, persistent: bool) -> std::io::Result<()> {
    stream.set_read_timeout(Some(IDLE))?;
    stream.set_write_timeout(Some(IDLE))?;
    stream.set_nodelay(true)?;
    let mut reader = BufReader::new(stream);
    for served in 0_usize.. {
        if served > 0 {
            reader.get_ref().set_read_timeout(Some(IDLE))?;
            if reader.fill_buf().map_or(true, <[u8]>::is_empty) {
                return Ok(());
            }
        }
        let (response, open, etag) = match read_request(&mut reader) {
            Ok(parsed) => {
                let answered = handler.answer(&parsed);
                let validator = server::labels_validator(
                    &parsed.path,
                    parsed.if_none_match.as_deref(),
                    &answered,
                );
                let response = match validator {
                    Some((_, true)) => Response {
                        status: 304,
                        body: String::new(),
                    },
                    Some((_, false)) | None => answered,
                };
                let etag = validator.map(|(etag, _)| etag);
                (response, persistent && parsed.keep_alive, etag)
            }
            Err(refused) => (refusal(&refused), false, None),
        };
        write_response(stream, &response, open, etag.as_deref())?;
        if !open {
            break;
        }
    }
    Ok(())
}

fn write_response(
    mut stream: &TcpStream,
    response: &Response,
    open: bool,
    etag: Option<&str>,
) -> std::io::Result<()> {
    let reason = match response.status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        422 => "Unprocessable Content",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Status",
    };
    stream.write_all(&encode_response(
        response.status,
        reason,
        &response.body,
        open,
        etag,
    ))?;
    stream.flush()
}

/// DEV-ONE-WRITE-1: the whole answer, head and body, as one buffer.
/// Written in pieces onto a Nagle socket, each answer waited for the client's
/// delayed ACK, an 88 ms floor per call; one `write_all` (and
/// `TCP_NODELAY`, set per connection) sends it at once.
/// A labels answer carries its `ETag` and is revalidated (`no-cache`) rather
/// than never stored.
fn encode_response(
    status: u16,
    reason: &str,
    body: &str,
    open: bool,
    etag: Option<&str>,
) -> Vec<u8> {
    let caching = etag.map_or_else(
        || "cache-control: no-store\r\n".to_owned(),
        |etag| format!("cache-control: no-cache\r\netag: {etag}\r\n"),
    );
    let (body, length) = if status == 304 {
        ("", String::new())
    } else {
        (body, format!("content-length: {}\r\n", body.len()))
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\n{caching}{length}connection: {}\r\n\r\n",
        if open { "keep-alive" } else { "close" },
    );
    let mut bytes = Vec::with_capacity(head.len().saturating_add(body.len()));
    bytes.extend_from_slice(head.as_bytes());
    bytes.extend_from_slice(body.as_bytes());
    bytes
}

struct Parsed {
    method: String,
    path: String,
    query: String,
    authorization: Option<String>,
    if_none_match: Option<String>,
    body: String,
    /// The client keeps the connection for another request: HTTP/1.1
    /// without `connection: close`, or HTTP/1.0 with `connection: keep-alive`.
    keep_alive: bool,
}

/// Arm the read timeout with what is left of `deadline`, so one request
/// cannot take longer than [`IDLE`] however slowly its bytes trickle in.
fn arm(reader: &BufReader<&TcpStream>, deadline: std::time::Instant) -> Result<(), Refusal> {
    let left = deadline.saturating_duration_since(std::time::Instant::now());
    if left.is_zero() {
        return Err(Refusal::invalid(
            "the request was not complete within the host bound",
        ));
    }
    reader
        .get_ref()
        .set_read_timeout(Some(left))
        .map_err(|error| Refusal::invalid(format!("unreadable request: {error}")))
}

fn read_request(reader: &mut BufReader<&TcpStream>) -> Result<Parsed, Refusal> {
    let deadline = std::time::Instant::now()
        .checked_add(IDLE)
        .ok_or_else(|| Refusal::invalid("the host clock cannot bound this request"))?;
    let head = crate::http_head::read_head(
        reader,
        |reader| arm(reader, deadline),
        Refusal::invalid,
        "the request head is missing or exceeds the host bound",
        false,
    )?;
    if head.length > MAX_BODY_BYTES {
        return Err(Refusal::new(
            http::StatusCode::PAYLOAD_TOO_LARGE,
            "request.too_large",
            "the request body exceeds the host bound",
            "a dev host request body is at most 512 KiB",
        ));
    }
    let mut body = Vec::with_capacity(head.length.min(BODY_CHUNK));
    let mut scratch = [0_u8; BODY_CHUNK];
    while body.len() < head.length {
        arm(reader, deadline)?;
        let want = head.length.saturating_sub(body.len()).min(BODY_CHUNK);
        let Some(buf) = scratch.get_mut(..want) else {
            break;
        };
        match reader.read(buf) {
            Ok(0) => {
                return Err(Refusal::invalid(
                    "the body is shorter than content-length: unexpected eof",
                ));
            }
            Ok(n) => {
                if let Some(chunk) = buf.get(..n) {
                    body.extend_from_slice(chunk);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => {
                return Err(Refusal::invalid(format!(
                    "the body is shorter than content-length: {error}"
                )));
            }
        }
    }
    let body = String::from_utf8(body)
        .map_err(|error| Refusal::invalid(format!("the body is not UTF-8: {error}")))?;
    let (path, query) = head
        .target
        .split_once('?')
        .unwrap_or((head.target.as_str(), ""));
    Ok(Parsed {
        path: path.to_owned(),
        query: query.to_owned(),
        method: head.method,
        authorization: head.authorization,
        if_none_match: head.if_none_match,
        body,
        keep_alive: head.keep_alive,
    })
}

fn dispatch(
    parsed: &Parsed,
    serving: &Serving,
    principals: &DevPrincipals,
    questions: &DevMetrics,
    engine: Option<&dyn Transport>,
    connections: &DevConnections,
) -> Response {
    let Ok(guard) = serving.read() else {
        return refusal(&Refusal::host("the serving state is poisoned"));
    };
    let Some(host) = guard.as_ref() else {
        return refusal(&Refusal::new(
            http::StatusCode::CONFLICT,
            "defs.not_provisioned",
            "the project has no admitted revision yet",
            "fix the refused change shown by norn dev; the first admitted revision is served",
        ));
    };
    let now = super::now_ms().checked_div(1000).unwrap_or_default();
    let request = Request {
        method: &parsed.method,
        path: &parsed.path,
        query: &parsed.query,
        authorization: parsed.authorization.as_deref(),
        now,
        body: &parsed.body,
    };
    if let Some(response) = connections.route(host, principals, &request, super::now_ms()) {
        return response;
    }
    answer(host, principals, questions, engine, &request)
}

/// One request against the serving cell: what the transport answers once it
/// has parsed the request. Tests drive the dev host through this.
pub(crate) fn answer(
    host: &DevHost<NativeEngine>,
    principals: &DevPrincipals,
    questions: &DevMetrics,
    engine: Option<&dyn Transport>,
    request: &Request<'_>,
) -> Response {
    if changes_definitions(request.path) {
        return refusal(&Refusal::new(
            http::StatusCode::CONFLICT,
            "defs.dev_sources_only",
            "norn dev installs definitions from the project's sources",
            "save the project's sources; norn dev admits and installs every change itself",
        ));
    }
    if let Some(response) = crate::connect::observations(host, principals, request) {
        return response;
    }
    let kinds = super::policy::dev_kinds();
    let questions = match questions.questions_at(host, request.now.saturating_mul(1_000)) {
        Ok(questions) => questions,
        Err(refused) => return refusal(&refused),
    };
    let Some(engine) = engine else {
        return server::handle_all(host, principals, Some(&questions), kinds, request);
    };
    if let Some(response) = server::analytics(host, principals, engine, None, request) {
        return response;
    }
    let on_engine = EngineQuestions::new(&questions, engine, host.scope());
    server::handle_all(host, principals, Some(&on_engine), kinds, request)
}

/// The routes that change the installed definitions: the hosted plan/apply
/// pair and the retained-definition install and retire. Admit only checks a
/// definition and stays served.
fn changes_definitions(path: &str) -> bool {
    path == norn_api::cell_definitions::PLAN_PATH
        || path == norn_api::cell_definitions::APPLY_PATH
        || path == "/v1/definitions:install"
        || path
            .strip_prefix("/v1/definitions/")
            .is_some_and(|rest| rest.ends_with(":retire"))
}

fn refusal(refused: &Refusal) -> Response {
    Response {
        status: refused.status,
        body: serde_json::to_string(refused).unwrap_or_else(|_error| String::from("{}")),
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "transport scenarios over a real socket"
)]
mod keepalive_tests {
    //! DEV-KEEPALIVE-1 at the real entry point: a client that sends
    //! its next request on the connection it already has is answered, never
    //! reset, and `connection: close` still ends the connection.
    use super::*;
    use norn_api::scope::CellScope;

    /// A dev host with no admitted revision: every request is answered 409.
    fn host() -> (u16, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let connections = dev_connections(dir.path().join("cell.sqlite")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let scope = CellScope {
                org_id: "local".into(),
                environment_id: "dev".into(),
            };
            let serving: Serving = Arc::new(RwLock::new(None));
            let principals = DevPrincipals::new(vec![("t".repeat(32), "local:dev".into())]);
            let questions = DevMetrics::new([5; 32], scope);
            serve(
                &listener,
                &serving,
                &principals,
                &questions,
                None,
                &connections,
            );
        });
        (port, dir)
    }

    /// One answer read off `reader`: its status, `connection` header and body.
    fn answer(reader: &mut BufReader<TcpStream>) -> (u16, String, String) {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let status = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        let (mut length, mut connection) = (0, String::new());
        loop {
            line.clear();
            reader.read_line(&mut line).unwrap();
            let Some((name, value)) = line.trim_end().split_once(':') else {
                break;
            };
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            } else if name.eq_ignore_ascii_case("connection") {
                value.trim().clone_into(&mut connection);
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        (status, connection, String::from_utf8(body).unwrap())
    }

    fn request(stream: &mut TcpStream, sku: u32, close: bool) {
        let body = format!(r#"{{"input":{{"sku":"SKU-{sku}"}},"idempotencyKey":"add-{sku}"}}"#);
        let connection = if close { "connection: close\r\n" } else { "" };
        write!(
            stream,
            "POST /v1/actions/shop.product.add?orgId=local&environmentId=dev HTTP/1.1\r\nhost: 127.0.0.1\r\n{connection}content-length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    }

    /// Send a raw request head (and body) and read the single answer.
    fn raw(port: u16, head: &str, body: &str) -> (u16, String, Vec<u8>) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        write!(stream, "{head}\r\n\r\n{body}").unwrap();
        let (status, connection, _) = answer(&mut reader);
        let mut rest = Vec::new();
        if let Err(_closed) = reader.read_to_end(&mut rest) {}
        (status, connection, rest)
    }

    #[test]
    fn a_repeated_or_malformed_content_length_is_refused_and_closes() {
        crate::property::assert_hegel(5, |case| {
            let n = case.draw(norn_testkit::hegel::generators::integers::<u16>());
            let (port, _dir) = host();
            let target = "POST /v1/actions/shop.product.add?orgId=local&environmentId=dev HTTP/1.1\r\nhost: x";
            let (status, connection, rest) = raw(
                port,
                &format!("{target}\r\ncontent-length: 2\r\ncontent-length: {n}"),
                "",
            );
            assert_eq!((status, connection.as_str()), (400, "close"));
            assert_eq!(rest.len(), 0, "nothing after the refusal");
            for bad in [
                format!("+{n}"),
                format!("2 {n}"),
                format!("0x{n}"),
                String::new(),
            ] {
                let (status, connection, _) =
                    raw(port, &format!("{target}\r\ncontent-length: {bad}"), "");
                assert_eq!((status, connection.as_str()), (400, "close"), "{bad:?}");
            }
        });
    }

    #[test]
    fn close_wins_over_keep_alive_in_either_order() {
        crate::property::assert_hegel(8, |case| {
            let close_first = case.draw(norn_testkit::hegel::generators::booleans());
            let split_headers = case.draw(norn_testkit::hegel::generators::booleans());
            let extra = case.draw(norn_testkit::hegel::generators::integers::<u8>().max_value(3));
            let (first, second) = if close_first {
                ("close", "keep-alive")
            } else {
                ("keep-alive", "close")
            };
            let mut connection = if split_headers {
                format!("connection: {first}\r\nconnection: {second}")
            } else {
                format!("connection: {first}, {second}")
            };
            for i in 0..extra {
                connection.push_str("\r\nx-probe-");
                connection.push(char::from(b'a'.saturating_add(i)));
                connection.push_str(": 1");
            }
            let (port, _dir) = host();
            let target = "POST /v1/actions/shop.product.add?orgId=local&environmentId=dev HTTP/1.1\r\nhost: x\r\ncontent-length: 2";
            let (status, answered, rest) = raw(port, &format!("{target}\r\n{connection}"), "{}");
            assert_eq!(
                (status, answered.as_str()),
                (409, "close"),
                "{connection:?}"
            );
            assert_eq!(rest.len(), 0, "{connection:?}: the connection ends");
        });
    }
}
