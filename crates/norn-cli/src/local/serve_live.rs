use std::collections::{BTreeMap, VecDeque};
use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD},
};
use norn_api::local_cell::{LocalActor, LocalCell};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use super::dev_server::{route_request_outcome, wall_clock_ms};
use super::http_wire::{HttpRequest, HttpResponse, parse_query, single_header, synthetic_refusal};

pub(super) const SUBSCRIBE_PATH: &str = "/v1/subscribe";
const PROTOCOL: &str = "norn.live.v1";
const MAX_SUBSCRIPTIONS: usize = 8;
const MAX_MESSAGE: usize = 4096;
const MAX_PATH: usize = 512;
const MAX_LIVE_SOCKETS: usize = 64;
const STOP_CHECK: Duration = Duration::from_millis(100);
const MAX_WAITING_FRAMES: usize = 16;
const SHUTDOWN_POLL_SLICE: Duration = Duration::from_millis(50);
const FRAME_IO_TIMEOUT: Duration = Duration::from_secs(5);
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiveRefusal {
    InvalidId,
    NotSubscribable,
    TooManySubscriptions,
    UnknownMessage,
}

impl LiveRefusal {
    const fn code(self) -> &'static str {
        match self {
            Self::InvalidId => "live.invalid_id",
            Self::NotSubscribable => "live.not_subscribable",
            Self::TooManySubscriptions => "live.too_many_subscriptions",
            Self::UnknownMessage => "live.unknown_message",
        }
    }

    fn message(self) -> String {
        match self {
            Self::InvalidId => "a subscription id is 1 to 64 letters, digits or _.:-".to_owned(),
            Self::NotSubscribable => {
                "a subscription names one of this cell's GET routes".to_owned()
            }
            Self::TooManySubscriptions => {
                format!("at most {MAX_SUBSCRIPTIONS} subscriptions per socket")
            }
            Self::UnknownMessage => "messages are subscribe or unsubscribe".to_owned(),
        }
    }

    fn frame(self, id: Option<&str>) -> LiveServerMessage {
        LiveServerMessage::refused(id, self.code(), self.message())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum LiveServerMessage {
    Snapshot {
        id: String,
        status: u16,
        digest: String,
        body: Option<Box<RawValue>>,
    },
    Refused {
        id: Option<String>,
        code: String,
        message: String,
    },
}

impl LiveServerMessage {
    fn refused(id: Option<&str>, code: &str, message: impl Into<String>) -> Self {
        Self::Refused {
            id: id.map(str::to_owned),
            code: code.to_owned(),
            message: message.into(),
        }
    }

    fn snapshot(id: &str, status: u16, digest: &str, body: String) -> Self {
        Self::Snapshot {
            id: id.to_owned(),
            status,
            digest: digest.to_owned(),
            body: RawValue::from_string(body).ok(),
        }
    }

    fn to_text(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

fn jwt_expires_at_ms(authorization: &str) -> Option<u64> {
    #[derive(Deserialize)]
    struct Claims {
        exp: u64,
    }

    let token = authorization
        .strip_prefix("Bearer ")
        .or_else(|| authorization.strip_prefix("bearer "))?;
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let claims: Claims = serde_json::from_slice(&bytes).ok()?;
    Some(claims.exp.saturating_mul(1000))
}

fn jwt_expired(authorization: &str, now_ms: u64) -> bool {
    jwt_expires_at_ms(authorization).is_some_and(|at| at <= now_ms)
}

pub(super) struct LiveRuntime<'a> {
    pub(super) cell: &'a LocalCell,
    pub(super) hub: &'a LiveHub,
    pub(super) stop: &'a AtomicBool,
    pub(super) on_commit: &'a dyn Fn(),
}

pub(super) struct LiveCaller {
    pub(super) actor: Option<LocalActor>,
    pub(super) jwt_authorization: Option<String>,
}

#[derive(Default)]
struct Pending {
    committed: bool,
    closed: bool,
    frames: VecDeque<FrameRead>,
}

#[derive(Default)]
struct Mailbox {
    pending: Mutex<Pending>,
    arrived: Condvar,
    taken: Condvar,
}

impl Mailbox {
    fn lock(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        self.lock().committed = true;
        self.arrived.notify_one();
    }

    fn close(&self) {
        self.lock().closed = true;
        self.taken.notify_one();
    }

    fn deliver(&self, frame: FrameRead) -> bool {
        let mut pending = self
            .taken
            .wait_while(self.lock(), |pending| {
                !pending.closed && pending.frames.len() >= MAX_WAITING_FRAMES
            })
            .unwrap_or_else(PoisonError::into_inner);
        if pending.closed {
            return false;
        }
        pending.frames.push_back(frame);
        drop(pending);
        self.arrived.notify_one();
        true
    }

    fn take(&self) -> Option<FrameRead> {
        let (mut pending, _waited) = self
            .arrived
            .wait_timeout_while(self.lock(), STOP_CHECK, |pending| {
                !pending.committed && pending.frames.is_empty()
            })
            .unwrap_or_else(PoisonError::into_inner);
        pending.committed = false;
        let frame = pending.frames.pop_front();
        drop(pending);
        self.taken.notify_one();
        frame
    }
}

#[derive(Default)]
struct Sockets {
    opened: u64,
    open: BTreeMap<u64, Arc<Mailbox>>,
}

#[derive(Default)]
pub(super) struct LiveHub {
    epoch: AtomicU64,
    sockets: Mutex<Sockets>,
}

impl LiveHub {
    pub(super) fn notify_commit(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        let sockets = self.sockets.lock().unwrap_or_else(PoisonError::into_inner);
        for mailbox in sockets.open.values() {
            mailbox.wake();
        }
    }

    pub(super) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    fn try_acquire(self: &Arc<Self>) -> Option<SocketPermit> {
        let mut sockets = self.sockets.lock().unwrap_or_else(PoisonError::into_inner);
        if sockets.open.len() >= MAX_LIVE_SOCKETS {
            return None;
        }
        let mailbox = Arc::new(Mailbox::default());
        let id = sockets.opened;
        sockets.opened = id.saturating_add(1);
        sockets.open.insert(id, Arc::clone(&mailbox));
        drop(sockets);
        Some(SocketPermit {
            hub: Arc::clone(self),
            id,
            mailbox,
        })
    }
}

pub(super) struct SocketPermit {
    hub: Arc<LiveHub>,
    id: u64,
    mailbox: Arc<Mailbox>,
}

impl Drop for SocketPermit {
    fn drop(&mut self) {
        self.mailbox.close();
        self.hub
            .sockets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .open
            .remove(&self.id);
    }
}

pub(super) fn upgrade_required_response() -> HttpResponse {
    synthetic_refusal(
        426,
        "live.upgrade_required",
        "invalid",
        "live reads are a WebSocket",
        &format!("open a WebSocket with the {PROTOCOL} protocol"),
    )
}

pub(super) fn is_websocket_upgrade(headers: &BTreeMap<String, Vec<String>>) -> bool {
    single_header(headers, "upgrade")
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("websocket"))
}

pub(super) fn prepare_upgrade(
    cell: &LocalCell,
    req: &HttpRequest,
) -> Result<(String, bool), HttpResponse> {
    if !is_websocket_upgrade(&req.headers) {
        return Err(upgrade_required_response());
    }
    let has_connection_upgrade = req.headers.get("connection").is_some_and(|values| {
        values.iter().any(|val| {
            val.split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade"))
        })
    });
    let version_ok = single_header(&req.headers, "sec-websocket-version")
        .is_some_and(|version| version.trim() == "13");
    let Some(key) = single_header(&req.headers, "sec-websocket-key")
        .map(str::trim)
        .filter(|key| !key.is_empty())
    else {
        return Err(upgrade_required_response());
    };
    if !has_connection_upgrade || !version_ok {
        return Err(upgrade_required_response());
    }
    check_optional_scope(cell, req)?;
    let wants_protocol = req
        .headers
        .get("sec-websocket-protocol")
        .is_some_and(|vals| {
            vals.iter()
                .any(|val| val.split(',').any(|p| p.trim() == PROTOCOL))
        });
    Ok((ws_accept_key(key), wants_protocol))
}

fn check_optional_scope(cell: &LocalCell, req: &HttpRequest) -> Result<(), HttpResponse> {
    let query = parse_query(&req.query).map_err(|err| {
        synthetic_refusal(
            400,
            "request.invalid",
            "invalid",
            "the request is malformed",
            &err,
        )
    })?;
    let query_org = query.get("orgId").map(String::as_str);
    let header_org = single_header(&req.headers, "x-norn-org-id")
        .or_else(|| single_header(&req.headers, "x-norn-org"));
    if let (Some(q), Some(h)) = (query_org, header_org)
        && q != h
    {
        return Err(synthetic_refusal(
            400,
            "request.invalid",
            "invalid",
            "the request is malformed",
            "conflicting orgId query parameter and header",
        ));
    }
    let query_env = query.get("environmentId").map(String::as_str);
    let header_env = single_header(&req.headers, "x-norn-environment-id")
        .or_else(|| single_header(&req.headers, "x-norn-env"));
    if let (Some(q), Some(h)) = (query_env, header_env)
        && q != h
    {
        return Err(synthetic_refusal(
            400,
            "request.invalid",
            "invalid",
            "the request is malformed",
            "conflicting environmentId query parameter and header",
        ));
    }
    let org = query_org.or(header_org);
    let env = query_env.or(header_env);
    let scope = cell.scope();
    if org.is_some_and(|value| value != scope.org_id)
        || env.is_some_and(|value| value != scope.environment_id)
    {
        return Err(synthetic_refusal(
            403,
            norn_api::refusal::codes::AUTHZ_DENIED,
            "permission",
            "the request is not authorized",
            "the requested scope does not match this cell",
        ));
    }
    Ok(())
}

pub(super) fn complete_handshake(
    stream: &mut TcpStream,
    hub: &Arc<LiveHub>,
    accept: &str,
    echo_protocol: bool,
) -> Result<SocketPermit, HttpResponse> {
    let Some(permit) = hub.try_acquire() else {
        return Err(synthetic_refusal(
            503,
            "live.too_many_readers",
            "limit",
            "too many live readers",
            "close an existing live socket before opening another",
        ));
    };
    let proto_line = if echo_protocol {
        format!("sec-websocket-protocol: {PROTOCOL}\r\n")
    } else {
        String::new()
    };
    let head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: {accept}\r\n{proto_line}\r\n"
    );
    if stream.write_all(head.as_bytes()).is_err() || stream.flush().is_err() {
        return Err(synthetic_refusal(
            500,
            "host.io",
            "host",
            "WebSocket upgrade write failed",
            "client disconnected during upgrade",
        ));
    }
    Ok(permit)
}

pub(super) fn serve_live_socket(
    runtime: &LiveRuntime<'_>,
    stream: TcpStream,
    initial_bytes: Vec<u8>,
    caller: &LiveCaller,
    permit: SocketPermit,
) {
    let _write_timeout = stream.set_write_timeout(Some(FRAME_IO_TIMEOUT));
    let _nodelay = stream.set_nodelay(true);
    let Ok(incoming) = stream.try_clone() else {
        return;
    };
    let mut conn = BufferedStream {
        stream: incoming,
        prefix: initial_bytes,
        offset: 0,
    };
    let mailbox = Arc::clone(&permit.mailbox);
    let stop = runtime.stop;
    let mut stream = stream;
    std::thread::scope(move |scope| {
        let reader = std::thread::Builder::new()
            .name("norn-live-read".to_owned())
            .spawn_scoped(scope, move || read_frames(&mut conn, stop, &mailbox));
        if reader.is_ok() {
            write_answers(runtime, caller, &mut stream, &permit.mailbox);
        }
        let _closed = stream.shutdown(Shutdown::Both);
        drop(permit);
    });
}

fn read_frames(conn: &mut BufferedStream, stop: &AtomicBool, mailbox: &Mailbox) {
    while !stop.load(Ordering::Acquire) {
        let frame = read_ws_frame(conn, MAX_MESSAGE, stop).unwrap_or(FrameRead::Eof);
        if matches!(frame, FrameRead::Idle) {
            continue;
        }
        let ended = !matches!(frame, FrameRead::Frame { .. });
        if !mailbox.deliver(frame) || ended {
            break;
        }
    }
}

fn write_answers(
    runtime: &LiveRuntime<'_>,
    caller: &LiveCaller,
    stream: &mut TcpStream,
    mailbox: &Mailbox,
) {
    let mut subs: BTreeMap<String, Subscription> = BTreeMap::new();
    let mut seen_epoch = runtime.hub.epoch();
    let mut fragmented: Option<Vec<u8>> = None;

    loop {
        if runtime.stop.load(Ordering::Acquire) {
            let _closed = write_ws_close(stream, 1001, "server shutting down");
            break;
        }
        if caller_expired(caller) {
            let _closed = write_ws_close(stream, 4401, "token expired");
            break;
        }
        let current_epoch = runtime.hub.epoch();
        if current_epoch != seen_epoch {
            seen_epoch = current_epoch;
            if !evaluate_all(runtime, caller, &mut subs, stream) {
                break;
            }
        }
        let Some(frame) = mailbox.take() else {
            continue;
        };
        match frame {
            FrameRead::Idle => {}
            FrameRead::Shutdown => {
                let _closed = write_ws_close(stream, 1001, "server shutting down");
                break;
            }
            FrameRead::Eof | FrameRead::TimedOut => break,
            FrameRead::TooLarge => {
                let _closed = write_ws_close(stream, 1009, "message too large");
                break;
            }
            FrameRead::ProtocolError => {
                let _closed = write_ws_close(stream, 1002, "protocol error");
                break;
            }
            FrameRead::Frame {
                fin,
                opcode,
                payload,
            } => {
                if !handle_frame(
                    runtime,
                    caller,
                    &mut subs,
                    &mut fragmented,
                    stream,
                    (fin, opcode, payload),
                ) {
                    break;
                }
            }
        }
    }
}

struct Subscription {
    pathname: String,
    query: String,
    digest: String,
}

fn caller_expired(caller: &LiveCaller) -> bool {
    caller.jwt_authorization.as_deref().is_some_and(|auth| {
        let now_ms = wall_clock_ms().unwrap_or(u64::MAX);
        jwt_expired(auth, now_ms)
    })
}

fn handle_frame(
    runtime: &LiveRuntime<'_>,
    caller: &LiveCaller,
    subs: &mut BTreeMap<String, Subscription>,
    fragmented: &mut Option<Vec<u8>>,
    stream: &mut TcpStream,
    (fin, opcode, payload): (bool, u8, Vec<u8>),
) -> bool {
    match opcode {
        0x8 => {
            let _closed = write_ws_close(stream, 1000, "");
            false
        }
        0x9 => write_ws_frame(stream, 0xA, &payload).is_ok(),
        0xA => true,
        0x2 => {
            let _closed = write_ws_close(stream, 1003, "text frames only");
            false
        }
        0x1 => {
            if fragmented.is_some() {
                let _closed = write_ws_close(stream, 1002, "unexpected text frame");
                return false;
            }
            if fin {
                handle_text_message(runtime, caller, subs, stream, &payload)
            } else {
                *fragmented = Some(payload);
                true
            }
        }
        0x0 => {
            let Some(buf) = fragmented.as_mut() else {
                let _closed = write_ws_close(stream, 1002, "unexpected continuation frame");
                return false;
            };
            if buf.len().saturating_add(payload.len()) > MAX_MESSAGE {
                let _closed = write_ws_close(stream, 1009, "message too large");
                return false;
            }
            buf.extend_from_slice(&payload);
            if fin {
                let complete = fragmented.take().unwrap_or_default();
                handle_text_message(runtime, caller, subs, stream, &complete)
            } else {
                true
            }
        }
        _ => {
            let _closed = write_ws_close(stream, 1002, "unsupported opcode");
            false
        }
    }
}

fn handle_text_message(
    runtime: &LiveRuntime<'_>,
    caller: &LiveCaller,
    subs: &mut BTreeMap<String, Subscription>,
    stream: &mut TcpStream,
    payload: &[u8],
) -> bool {
    if payload.len() > MAX_MESSAGE {
        let _closed = write_ws_close(stream, 1009, "message too large");
        return false;
    }
    let Ok(raw) = std::str::from_utf8(payload) else {
        let _closed = write_ws_close(stream, 1007, "not JSON");
        return false;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        let _closed = write_ws_close(stream, 1007, "not JSON");
        return false;
    };
    let id = parsed
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| is_valid_subscription_id(id))
        .map(str::to_owned);
    let Some(id) = id else {
        return send_live_message(stream, &LiveRefusal::InvalidId.frame(None));
    };
    match parsed.get("type").and_then(Value::as_str) {
        Some("unsubscribe") => {
            subs.remove(&id);
            true
        }
        Some("subscribe") => {
            let Some((pathname, query)) = parsed
                .get("path")
                .and_then(Value::as_str)
                .and_then(subscribable)
            else {
                return send_live_message(stream, &LiveRefusal::NotSubscribable.frame(Some(&id)));
            };
            if !subs.contains_key(&id) && subs.len() >= MAX_SUBSCRIPTIONS {
                return send_live_message(
                    stream,
                    &LiveRefusal::TooManySubscriptions.frame(Some(&id)),
                );
            }
            subs.insert(
                id.clone(),
                Subscription {
                    pathname,
                    query,
                    digest: String::new(),
                },
            );
            evaluate_one(runtime, caller, &id, subs, stream)
        }
        Some(_) | None => send_live_message(stream, &LiveRefusal::UnknownMessage.frame(Some(&id))),
    }
}

fn is_valid_subscription_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.:-".contains(&byte))
}

fn subscribable(path: &str) -> Option<(String, String)> {
    if path.len() > MAX_PATH || !path.starts_with("/v1/") || path.starts_with(SUBSCRIBE_PATH) {
        return None;
    }
    let (pathname, query) = path.split_once('?').unwrap_or((path, ""));
    let pathname = pathname
        .split_once('#')
        .map_or(pathname, |(before, _)| before);
    if pathname.contains("..") {
        return None;
    }
    Some((
        pathname.to_owned(),
        query
            .split_once('#')
            .map_or(query, |(before, _)| before)
            .to_owned(),
    ))
}

fn evaluate_one(
    runtime: &LiveRuntime<'_>,
    caller: &LiveCaller,
    id: &str,
    subs: &mut BTreeMap<String, Subscription>,
    stream: &mut TcpStream,
) -> bool {
    if caller_expired(caller) {
        let _closed = write_ws_close(stream, 4401, "token expired");
        return false;
    }
    let Some(sub) = subs.get_mut(id) else {
        return true;
    };
    evaluate_subscription(runtime, caller, id, sub, stream)
}

fn evaluate_all(
    runtime: &LiveRuntime<'_>,
    caller: &LiveCaller,
    subs: &mut BTreeMap<String, Subscription>,
    stream: &mut TcpStream,
) -> bool {
    if caller_expired(caller) {
        let _closed = write_ws_close(stream, 4401, "token expired");
        return false;
    }
    for (id, sub) in subs {
        if !evaluate_subscription(runtime, caller, id, sub, stream) {
            return false;
        }
    }
    true
}

fn evaluate_subscription(
    runtime: &LiveRuntime<'_>,
    caller: &LiveCaller,
    id: &str,
    sub: &mut Subscription,
    stream: &mut TcpStream,
) -> bool {
    let req = HttpRequest {
        method: "GET".to_owned(),
        path: sub.pathname.clone(),
        query: sub.query.clone(),
        headers: BTreeMap::new(),
        body: String::new(),
    };
    let routed = route_request_outcome(runtime.cell, &req, caller.actor.as_ref());
    if routed.committed {
        (runtime.on_commit)();
    }
    let reply = routed.response;
    if reply.status == 401 || caller_expired(caller) {
        let _closed = write_ws_close(stream, 4401, "token expired");
        return false;
    }
    let next_digest = snapshot_digest(reply.status, &reply.body);
    if sub.digest == next_digest {
        return true;
    }
    sub.digest.clone_from(&next_digest);
    send_live_message(
        stream,
        &LiveServerMessage::snapshot(id, reply.status, &next_digest, reply.body),
    )
}

fn snapshot_digest(status: u16, body: &str) -> String {
    let full = norn_api::uploads::sha256_hex(format!("{status}\n{body}").as_bytes());
    full.get(..24).unwrap_or(&full).to_owned()
}

fn send_live_message(stream: &mut TcpStream, msg: &LiveServerMessage) -> bool {
    msg.to_text()
        .is_ok_and(|text| write_ws_frame(stream, 0x1, text.as_bytes()).is_ok())
}

struct BufferedStream {
    stream: TcpStream,
    prefix: Vec<u8>,
    offset: usize,
}

enum ExactRead {
    Complete,
    Eof,
    Shutdown,
    TimedOut,
}

impl BufferedStream {
    fn read_first_byte(&mut self) -> std::io::Result<Option<u8>> {
        if let Some(&byte) = self.prefix.get(self.offset) {
            self.offset = self.offset.saturating_add(1);
            return Ok(Some(byte));
        }
        self.stream.set_read_timeout(Some(STOP_CHECK))?;
        let mut buf = [0_u8; 1];
        loop {
            match self.stream.read(&mut buf) {
                Ok(0) => return Ok(None),
                Ok(_) => {
                    let [byte] = buf;
                    return Ok(Some(byte));
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
    }

    fn read_exact_until(
        &mut self,
        dest: &mut [u8],
        deadline: Instant,
        stop: &AtomicBool,
    ) -> std::io::Result<ExactRead> {
        let mut filled = 0_usize;
        if let Some(remaining) = self.prefix.get(self.offset..)
            && !remaining.is_empty()
        {
            let take = remaining.len().min(dest.len());
            if let (Some(src), Some(dst)) = (remaining.get(..take), dest.get_mut(..take)) {
                dst.copy_from_slice(src);
                self.offset = self.offset.saturating_add(take);
                filled = take;
            }
        }
        while filled < dest.len() {
            if stop.load(Ordering::Acquire) {
                return Ok(ExactRead::Shutdown);
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(ExactRead::TimedOut);
            };
            if remaining.is_zero() {
                return Ok(ExactRead::TimedOut);
            }
            let slice = remaining.min(SHUTDOWN_POLL_SLICE);
            self.stream.set_read_timeout(Some(slice))?;
            let Some(rest) = dest.get_mut(filled..) else {
                break;
            };
            match self.stream.read(rest) {
                Ok(0) => return Ok(ExactRead::Eof),
                Ok(read_bytes) => {
                    filled = filled.saturating_add(read_bytes);
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => {}
                Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    if stop.load(Ordering::Acquire) {
                        return Ok(ExactRead::Shutdown);
                    }
                    if Instant::now() >= deadline {
                        return Ok(ExactRead::TimedOut);
                    }
                }
                Err(err) => return Err(err),
            }
        }
        Ok(ExactRead::Complete)
    }
}

enum FrameRead {
    Idle,
    Eof,
    Shutdown,
    TimedOut,
    TooLarge,
    ProtocolError,
    Frame {
        fin: bool,
        opcode: u8,
        payload: Vec<u8>,
    },
}

fn read_exact_or_stop(
    conn: &mut BufferedStream,
    dest: &mut [u8],
    deadline: Instant,
    stop: &AtomicBool,
) -> std::io::Result<Option<FrameRead>> {
    match conn.read_exact_until(dest, deadline, stop)? {
        ExactRead::Complete => Ok(None),
        ExactRead::Eof => Ok(Some(FrameRead::Eof)),
        ExactRead::Shutdown => Ok(Some(FrameRead::Shutdown)),
        ExactRead::TimedOut => Ok(Some(FrameRead::TimedOut)),
    }
}

fn read_ws_frame(
    conn: &mut BufferedStream,
    max_len: usize,
    stop: &AtomicBool,
) -> std::io::Result<FrameRead> {
    let b0 = match conn.read_first_byte() {
        Ok(Some(byte)) => byte,
        Ok(None) => return Ok(FrameRead::Eof),
        Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            return Ok(FrameRead::Idle);
        }
        Err(err) => return Err(err),
    };
    let Some(deadline) = Instant::now().checked_add(FRAME_IO_TIMEOUT) else {
        return Ok(FrameRead::TimedOut);
    };
    let mut b1_buf = [0_u8; 1];
    if let Some(early) = read_exact_or_stop(conn, &mut b1_buf, deadline, stop)? {
        return Ok(early);
    }
    let [b1] = b1_buf;

    let fin = (b0 & 0x80) != 0;
    let rsv = b0 & 0x70;
    let opcode = b0 & 0x0f;
    let masked = (b1 & 0x80) != 0;
    let len7 = b1 & 0x7f;

    if rsv != 0 || !masked {
        return Ok(FrameRead::ProtocolError);
    }
    let payload_len = match len7 {
        0..=125 => usize::from(len7),
        126 => {
            let mut ext = [0_u8; 2];
            if let Some(early) = read_exact_or_stop(conn, &mut ext, deadline, stop)? {
                return Ok(early);
            }
            usize::from(u16::from_be_bytes(ext))
        }
        _ => {
            let mut ext = [0_u8; 8];
            if let Some(early) = read_exact_or_stop(conn, &mut ext, deadline, stop)? {
                return Ok(early);
            }
            let raw = u64::from_be_bytes(ext);
            let Ok(len) = usize::try_from(raw) else {
                return Ok(FrameRead::TooLarge);
            };
            len
        }
    };
    if opcode >= 0x8 && (!fin || payload_len > 125) {
        return Ok(FrameRead::ProtocolError);
    }
    if payload_len > max_len {
        return Ok(FrameRead::TooLarge);
    }
    let mut mask = [0_u8; 4];
    if let Some(early) = read_exact_or_stop(conn, &mut mask, deadline, stop)? {
        return Ok(early);
    }
    let mut payload = vec![0_u8; payload_len];
    if let Some(early) = read_exact_or_stop(conn, &mut payload, deadline, stop)? {
        return Ok(early);
    }
    for (idx, byte) in payload.iter_mut().enumerate() {
        if let Some(&mask_byte) = mask.get(idx & 0x3) {
            *byte ^= mask_byte;
        }
    }
    Ok(FrameRead::Frame {
        fin,
        opcode,
        payload,
    })
}

fn write_ws_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut header = Vec::with_capacity(10);
    header.push(0x80 | (opcode & 0x0f));
    if let Ok(len) = u8::try_from(payload.len())
        && len <= 125
    {
        header.push(len);
    } else if let Ok(len) = u16::try_from(payload.len()) {
        header.push(126);
        header.extend_from_slice(&len.to_be_bytes());
    } else {
        let len = u64::try_from(payload.len()).unwrap_or(u64::MAX);
        header.push(127);
        header.extend_from_slice(&len.to_be_bytes());
    }
    stream.write_all(&header)?;
    stream.write_all(payload)?;
    stream.flush()
}

fn write_ws_close(stream: &mut TcpStream, code: u16, reason: &str) -> std::io::Result<()> {
    let mut payload = Vec::with_capacity(2_usize.saturating_add(reason.len().min(123)));
    payload.extend_from_slice(&code.to_be_bytes());
    let reason_bytes = reason.as_bytes();
    let take = reason_bytes.len().min(123);
    if let Some(slice) = reason_bytes.get(..take) {
        payload.extend_from_slice(slice);
    }
    write_ws_frame(stream, 0x8, &payload)
}

pub(super) fn ws_accept_key(key: &str) -> String {
    let mut input = Vec::with_capacity(key.len().saturating_add(WS_GUID.len()));
    input.extend_from_slice(key.as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    BASE64_STANDARD.encode(sha1_digest(&input))
}

fn sha1_digest(input: &[u8]) -> [u8; 20] {
    let bit_len = u64::try_from(input.len())
        .unwrap_or(u64::MAX)
        .wrapping_mul(8);
    let mut padded = Vec::with_capacity(input.len().saturating_add(72));
    padded.extend_from_slice(input);
    padded.push(0x80);
    while (padded.len() & 0x3f) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut state: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let (chunks, _) = padded.as_chunks::<64>();
    for chunk in chunks {
        let mut schedule = [0_u32; 80];
        let (words, _) = chunk.as_chunks::<4>();
        for (slot, &bytes) in schedule.iter_mut().zip(words) {
            *slot = u32::from_be_bytes(bytes);
        }
        for idx in 16_usize..80_usize {
            let mixed = schedule.get(idx.saturating_sub(3)).copied().unwrap_or(0)
                ^ schedule.get(idx.saturating_sub(8)).copied().unwrap_or(0)
                ^ schedule.get(idx.saturating_sub(14)).copied().unwrap_or(0)
                ^ schedule.get(idx.saturating_sub(16)).copied().unwrap_or(0);
            if let Some(slot) = schedule.get_mut(idx) {
                *slot = mixed.rotate_left(1);
            }
        }
        let [mut first, mut second, mut third, mut fourth, mut fifth] = state;
        for (idx, &word) in schedule.iter().enumerate() {
            let (combine, constant) = match idx {
                0..=19 => ((second & third) | ((!second) & fourth), 0x5A82_7999_u32),
                20..=39 => (second ^ third ^ fourth, 0x6ED9_EBA1_u32),
                40..=59 => (
                    (second & third) | (second & fourth) | (third & fourth),
                    0x8F1B_BCDC_u32,
                ),
                _ => (second ^ third ^ fourth, 0xCA62_C1D6_u32),
            };
            let next = first
                .rotate_left(5)
                .wrapping_add(combine)
                .wrapping_add(fifth)
                .wrapping_add(constant)
                .wrapping_add(word);
            fifth = fourth;
            fourth = third;
            third = second.rotate_left(30);
            second = first;
            first = next;
        }
        let [h0, h1, h2, h3, h4] = state;
        state = [
            h0.wrapping_add(first),
            h1.wrapping_add(second),
            h2.wrapping_add(third),
            h3.wrapping_add(fourth),
            h4.wrapping_add(fifth),
        ];
    }
    let mut out = [0_u8; 20];
    let (out_chunks, _) = out.as_chunks_mut::<4>();
    for (slot, word) in out_chunks.iter_mut().zip(state) {
        *slot = word.to_be_bytes();
    }
    out
}
