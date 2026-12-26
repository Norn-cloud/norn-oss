use std::collections::{BTreeMap, VecDeque};
use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD},
};
use flate2::{Compress, Compression, FlushCompress, Status};
pub(super) use norn_api::live::SUBSCRIBE_PATH;
use norn_api::live::{
    CHANGES_PROTOCOL, LiveReads, LiveSession, MAX_MESSAGE, MAX_PERSON_CONNECTIONS, Outgoing,
    PULSE_MS, QUIET_MS, SNAPSHOTS_PROTOCOL, TOO_SLOW, TOO_SLOW_MS,
};
use norn_api::local_cell::{LocalActor, LocalCell};
use serde::Deserialize;

use super::dev_server::wall_clock_ms;
use super::http_wire::{HttpRequest, HttpResponse, parse_query, single_header, synthetic_refusal};
use super::serve::contained;

const COMPRESS_FROM: usize = 512;
const MAX_LIVE_SOCKETS: usize = 64;
const STOP_CHECK: Duration = Duration::from_millis(100);
const SETTLE: Duration = Duration::from_millis(50);
const BETWEEN_TURNS: Duration = Duration::from_millis(1);
const MAX_WAITING_FRAMES: usize = 16;
const SHUTDOWN_POLL_SLICE: Duration = Duration::from_millis(50);
const FRAME_IO_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const PULSE: Duration = Duration::from_millis(PULSE_MS);
const QUIET: Duration = Duration::from_millis(QUIET_MS);
const SIGNED_OUT: (u16, &str) = (4401, "token expired");
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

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
    pub(super) live_clock: bool,
    pub(super) authenticate: &'a dyn Fn(&str) -> Option<LiveCaller>,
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

    fn take(&self, longest: Duration) -> Option<FrameRead> {
        let (mut pending, _waited) = self
            .arrived
            .wait_timeout_while(self.lock(), longest, |pending| {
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
    open: BTreeMap<u64, (Option<String>, Arc<Mailbox>)>,
}

#[derive(Default)]
pub(super) struct LiveHub {
    reads: LiveReads,
    sockets: Mutex<Sockets>,
}

impl LiveHub {
    pub(super) fn notify_commit(&self, cell: &LocalCell, writer: Option<&str>) {
        self.reads.committed(cell, writer);
        let sockets = self.sockets.lock().unwrap_or_else(PoisonError::into_inner);
        let (own, others): (Vec<_>, Vec<_>) = sockets
            .open
            .values()
            .partition(|(person, _)| person.as_deref() == writer);
        for (_, mailbox) in own.into_iter().chain(others) {
            mailbox.wake();
        }
    }

    pub(super) fn notify_counted(&self) {
        self.reads.counted();
        let sockets = self.sockets.lock().unwrap_or_else(PoisonError::into_inner);
        for (_, mailbox) in sockets.open.values() {
            mailbox.wake();
        }
    }

    fn try_acquire(self: &Arc<Self>, person: Option<String>) -> Option<SocketPermit> {
        let mut sockets = self.sockets.lock().unwrap_or_else(PoisonError::into_inner);
        let own = sockets
            .open
            .values()
            .filter(|(held, _)| person.is_some() && *held == person)
            .count();
        if sockets.open.len() >= MAX_LIVE_SOCKETS || own >= MAX_PERSON_CONNECTIONS {
            return None;
        }
        let mailbox = Arc::new(Mailbox::default());
        let id = sockets.opened;
        sockets.opened = id.saturating_add(1);
        sockets.open.insert(id, (person, Arc::clone(&mailbox)));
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
        &format!("open a WebSocket with the {SNAPSHOTS_PROTOCOL} protocol"),
    )
}

pub(super) fn is_websocket_upgrade(headers: &BTreeMap<String, Vec<String>>) -> bool {
    single_header(headers, "upgrade")
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("websocket"))
}

pub(super) fn prepare_upgrade(
    cell: &LocalCell,
    req: &HttpRequest,
) -> Result<(String, Option<&'static str>), HttpResponse> {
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
    let offers = |protocol: &str| {
        req.headers
            .get("sec-websocket-protocol")
            .is_some_and(|values| {
                values
                    .iter()
                    .any(|value| value.split(',').any(|offered| offered.trim() == protocol))
            })
    };
    let protocol = [CHANGES_PROTOCOL, SNAPSHOTS_PROTOCOL]
        .into_iter()
        .find(|protocol| offers(protocol));
    Ok((ws_accept_key(key), protocol))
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
    (accept, protocol): (&str, Option<&str>),
    person: Option<String>,
) -> Result<SocketPermit, HttpResponse> {
    let Some(permit) = hub.try_acquire(person) else {
        return Err(synthetic_refusal(
            503,
            "live.too_many_readers",
            "limit",
            "too many live readers",
            "close an existing live socket before opening another",
        ));
    };
    let proto_line = protocol.map_or_else(String::new, |protocol| {
        format!("sec-websocket-protocol: {protocol}\r\n")
    });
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

struct Hangup(TcpStream);

impl Drop for Hangup {
    fn drop(&mut self) {
        let _closed = self.0.shutdown(Shutdown::Both);
    }
}

pub(super) fn serve_live_socket(
    runtime: &LiveRuntime<'_>,
    stream: TcpStream,
    initial_bytes: Vec<u8>,
    (caller, protocol): (LiveCaller, Option<&'static str>),
    permit: SocketPermit,
) {
    let _write_timeout = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let _nodelay = stream.set_nodelay(true);
    let (Ok(incoming), Ok(ending)) = (stream.try_clone(), stream.try_clone()) else {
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
        let _hangup = Hangup(ending);
        let reader = std::thread::Builder::new()
            .name("norn-live-read".to_owned())
            .spawn_scoped(scope, move || {
                let read = contained("reading a live connection", || {
                    read_frames(&mut conn, stop, &mailbox);
                });
                if read.is_none() {
                    let _delivered = mailbox.deliver(FrameRead::Broken);
                }
            });
        if reader.is_err() {
            close_broken(&mut stream);
        } else {
            let mut socket = Socket {
                runtime,
                session: LiveSession::new(protocol, caller.actor.clone()),
                caller,
                changes: protocol == Some(CHANGES_PROTOCOL),
            };
            let answered = contained("answering a live connection", || {
                write_answers(&mut socket, &mut stream, &permit.mailbox);
            });
            if answered.is_none() {
                close_broken(&mut stream);
            }
        }
        drop(permit);
    });
}

fn close_broken(stream: &mut TcpStream) {
    let _closed = write_ws_close(stream, 1011, "internal error");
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

struct Socket<'a> {
    runtime: &'a LiveRuntime<'a>,
    session: LiveSession,
    caller: LiveCaller,
    changes: bool,
}

impl Socket<'_> {
    fn advance_clock(&self) {
        if self.runtime.live_clock
            && let Some(now_ms) = wall_clock_ms()
        {
            let _advanced = self.runtime.cell.advance_clock_to(now_ms);
        }
    }

    fn renew(&mut self, token: &str) -> Option<Vec<Outgoing>> {
        let runtime = self.runtime;
        let held = self.caller.actor.as_ref().map(|actor| &actor.user_id);
        let caller = (runtime.authenticate)(token)
            .filter(|caller| caller.actor.as_ref().map(|actor| &actor.user_id) == held)?;
        let actor = caller.actor.clone();
        self.caller = caller;
        let reads = &runtime.hub.reads;
        Some(self.session.renew(reads, runtime.cell, actor))
    }

    fn write_text(&mut self, stream: &mut TcpStream, text: &str) -> std::io::Result<()> {
        let packed = (self.changes && text.len() >= COMPRESS_FROM)
            .then(|| deflated(text.as_bytes()))
            .flatten();
        let (opcode, payload) = packed
            .as_deref()
            .map_or((0x1, text.as_bytes()), |packed| (0x2, packed));
        write_ws_frame(stream, opcode, payload)?;
        self.session
            .sent(payload.len())
            .map_or(Ok(()), |ask| write_ws_frame(stream, 0x1, ask.as_bytes()))
    }
}

pub(super) trait Connection {
    fn signed_in(&self) -> bool;
    fn write(&mut self, text: &str) -> bool;
    fn close(&mut self, code: u16, reason: &str);
    fn renew(&mut self, token: &str) -> Option<Vec<Outgoing>>;
}

struct Open<'c, 'r> {
    socket: &'c mut Socket<'r>,
    stream: &'c mut TcpStream,
}

impl Connection for Open<'_, '_> {
    fn signed_in(&self) -> bool {
        !caller_expired(&self.socket.caller)
    }

    fn write(&mut self, text: &str) -> bool {
        self.socket.write_text(self.stream, text).is_ok()
    }

    fn close(&mut self, code: u16, reason: &str) {
        let _closed = write_ws_close(self.stream, code, reason);
    }

    fn renew(&mut self, token: &str) -> Option<Vec<Outgoing>> {
        self.socket.renew(token)
    }
}

fn write_answers(socket: &mut Socket<'_>, stream: &mut TcpStream, mailbox: &Mailbox) {
    let runtime = socket.runtime;
    let mut seen_epoch = runtime.hub.reads.epoch();
    let mut pulsed = Instant::now();
    let mut fragmented: Option<Vec<u8>> = None;
    let mut settle: Option<Instant> = None;
    let mut looked = Instant::now();
    let mut kept_up = Instant::now();

    loop {
        if runtime.stop.load(Ordering::Acquire) {
            let _closed = write_ws_close(stream, 1001, "server shutting down");
            break;
        }
        if caller_expired(&socket.caller) {
            let _closed = write_ws_close(stream, SIGNED_OUT.0, SIGNED_OUT.1);
            break;
        }
        let current_epoch = runtime.hub.reads.epoch();
        let now = Instant::now();
        if socket.session.keeps_up() {
            kept_up = now;
        } else if now.duration_since(kept_up) >= Duration::from_millis(TOO_SLOW_MS) {
            let _closed = write_ws_close(stream, TOO_SLOW.0, TOO_SLOW.1);
            break;
        }
        let pulse = now.duration_since(pulsed) >= PULSE;
        let committed = current_epoch != seen_epoch;
        let settled = settle.is_some_and(|at| at <= now);
        let quiet = socket.session.behind() && now.duration_since(looked) >= QUIET;
        if (committed || pulse || settled || quiet) && socket.session.keeps_up() {
            socket.advance_clock();
            let reads = &runtime.hub.reads;
            let out = if pulse {
                pulsed = now;
                socket.session.pulse(reads, runtime.cell)
            } else if committed {
                socket.session.begin_likely(reads, runtime.cell)
            } else if quiet {
                socket.session.refresh_behind(reads, runtime.cell)
            } else {
                socket.session.refresh_oldest(reads, runtime.cell)
            };
            if !send_live_messages(&mut Open { socket, stream }, out) {
                break;
            }
            while let Some(out) = socket.session.next_likely(reads, runtime.cell) {
                if !send_live_messages(&mut Open { socket, stream }, out) {
                    return;
                }
            }
            let wait = if settled { BETWEEN_TURNS } else { SETTLE };
            settle = settle
                .filter(|_| committed && !pulse)
                .or_else(|| Instant::now().checked_add(wait))
                .filter(|_| socket.session.overdue(reads));
            seen_epoch = current_epoch;
            if committed || pulse || quiet {
                looked = Instant::now();
            }
        }
        let retry = looked
            .checked_add(QUIET)
            .filter(|_| socket.session.behind());
        let longest = settle
            .into_iter()
            .chain(retry)
            .min()
            .filter(|_| socket.session.keeps_up())
            .map_or(STOP_CHECK, |at| {
                at.saturating_duration_since(Instant::now())
            });
        let Some(frame) = mailbox.take(longest.min(STOP_CHECK)) else {
            continue;
        };
        match frame {
            FrameRead::Idle => {}
            FrameRead::Shutdown => {
                let _closed = write_ws_close(stream, 1001, "server shutting down");
                break;
            }
            FrameRead::Eof => break,
            FrameRead::Broken => {
                close_broken(stream);
                break;
            }
            FrameRead::TimedOut => {
                let _closed = write_ws_close(stream, 4408, "message not finished in time");
                break;
            }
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
                if !handle_frame(socket, &mut fragmented, stream, (fin, opcode, payload)) {
                    break;
                }
            }
        }
    }
}

fn caller_expired(caller: &LiveCaller) -> bool {
    caller.jwt_authorization.as_deref().is_some_and(|auth| {
        let now_ms = wall_clock_ms().unwrap_or(u64::MAX);
        jwt_expired(auth, now_ms)
    })
}

fn handle_frame(
    socket: &mut Socket<'_>,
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
                handle_text_message(socket, stream, &payload)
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
                handle_text_message(socket, stream, &complete)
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

fn handle_text_message(socket: &mut Socket<'_>, stream: &mut TcpStream, payload: &[u8]) -> bool {
    if payload.len() > MAX_MESSAGE {
        let _closed = write_ws_close(stream, 1009, "message too large");
        return false;
    }
    let Ok(message) = std::str::from_utf8(payload) else {
        let _closed = write_ws_close(stream, 1007, "not JSON");
        return false;
    };
    if caller_expired(&socket.caller) {
        let _closed = write_ws_close(stream, SIGNED_OUT.0, SIGNED_OUT.1);
        return false;
    }
    socket.advance_clock();
    let runtime = socket.runtime;
    let out = socket
        .session
        .receive(&runtime.hub.reads, runtime.cell, message);
    send_live_messages(&mut Open { socket, stream }, out)
}

pub(super) fn send_live_messages(connection: &mut impl Connection, out: Vec<Outgoing>) -> bool {
    for outgoing in out {
        let (code, reason) = match outgoing {
            Outgoing::Message(text) if connection.signed_in() => {
                if connection.write(&text) {
                    continue;
                }
                return false;
            }
            Outgoing::Message(_) => SIGNED_OUT,
            Outgoing::Close { code, reason } => (code, reason),
            Outgoing::Renew { token, .. } => match connection.renew(&token) {
                Some(out) => {
                    if send_live_messages(connection, out) {
                        continue;
                    }
                    return false;
                }
                None => SIGNED_OUT,
            },
        };
        connection.close(code, reason);
        return false;
    }
    true
}

fn deflated(text: &[u8]) -> Option<Vec<u8>> {
    let mut packed = Vec::with_capacity(text.len());
    let status = Compress::new(Compression::fast(), false)
        .compress_vec(text, &mut packed, FlushCompress::Finish)
        .ok()?;
    (status == Status::StreamEnd).then_some(packed)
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
    Broken,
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
    let mut frame = Vec::with_capacity(payload.len().saturating_add(10));
    frame.push(0x80 | (opcode & 0x0f));
    if let Ok(len) = u8::try_from(payload.len())
        && len <= 125
    {
        frame.push(len);
    } else if let Ok(len) = u16::try_from(payload.len()) {
        frame.push(126);
        frame.extend_from_slice(&len.to_be_bytes());
    } else {
        let len = u64::try_from(payload.len()).unwrap_or(u64::MAX);
        frame.push(127);
        frame.extend_from_slice(&len.to_be_bytes());
    }
    frame.extend_from_slice(payload);
    stream.write_all(&frame)?;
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
