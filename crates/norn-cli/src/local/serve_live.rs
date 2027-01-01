use std::collections::BTreeMap;
use std::io::{ErrorKind, IoSlice, Read as _, Write as _};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use norn_api::auth_lease::{AuthLease, LeaseEnd};
use norn_api::http_server::PrincipalResolver;
pub(super) use norn_api::live::SUBSCRIBE_PATH;
use norn_api::live::{
    CHANGES_PROTOCOL, Frame, Inbox, LiveRoom, LiveSession, MAX_MESSAGE, MAX_PERSON_CONNECTIONS,
    Moment, Next, Opened, Outbox, Pause, SNAPSHOTS_PROTOCOL, Seats, SignIn, Slice,
};
use norn_api::local_cell::LocalCell;
use norn_api::scope::CellScope;

use super::dev_server::wall_clock_ms;
use super::http_wire::{HttpRequest, HttpResponse, parse_query, single_header, synthetic_refusal};
use super::serve::contained;

const MAX_LIVE_SOCKETS: usize = 64;
const FRAME_IO_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const LONG_REST: Duration = Duration::from_secs(3_600);
const SLICE: Slice = Slice { seats: 4, ms: 2 };
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

fn wall_clock_secs() -> u64 {
    wall_clock_ms().map_or(u64::MAX, |ms| Duration::from_millis(ms).as_secs())
}

pub(super) struct LiveHub {
    room: Arc<LiveRoom<Arc<Outbox>>>,
    resolver: Arc<PrincipalResolver>,
    began: Instant,
}

impl LiveHub {
    pub(super) fn new(resolver: &Arc<PrincipalResolver>) -> Self {
        let limits = Seats {
            all: MAX_LIVE_SOCKETS,
            each: MAX_PERSON_CONNECTIONS,
        };
        Self {
            room: Arc::new(LiveRoom::new(Arc::clone(resolver), limits, Box::new(|| {}))),
            resolver: Arc::clone(resolver),
            began: Instant::now(),
        }
    }

    pub(super) fn notify_commit(&self, cell: &LocalCell, writer: Option<&str>) {
        self.room.committed(cell, writer);
    }

    pub(super) fn notify_counted(&self) {
        self.room.counted();
    }

    pub(super) fn end(&self) {
        self.room.end(1001, "server shutting down");
    }

    fn moment(&self) -> Moment {
        Moment {
            ms: u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX),
            wall_ms: wall_clock_ms().unwrap_or(u64::MAX),
        }
    }

    fn stands(&self, lease: &AuthLease) -> bool {
        self.resolver.stands(lease, wall_clock_secs())
    }

    pub(super) fn serve_renewals(&self, scope: &CellScope) {
        while !self.room.is_closed() {
            for renewal in self.room.wait_for_renewals(LONG_REST) {
                let at = (wall_clock_secs(), LeaseEnd::AtExpiry);
                let lease = self.resolver.lease(renewal.sign_in.request(), scope, at);
                self.room.renewed(renewal.seat, lease.ok());
            }
        }
    }

    pub(super) fn serve_room(&self, cell: &LocalCell, live_clock: bool) {
        while !self.room.is_closed() {
            self.resolver.keep_keys();
            if live_clock && let Some(now_ms) = wall_clock_ms() {
                let _advanced = cell.advance_clock_to(now_ms);
            }
            match self.room.turn(cell, &|| self.moment(), SLICE) {
                Pause::More | Pause::Broken => {}
                Pause::Empty => self.room.rest(LONG_REST),
                Pause::Until(at) => {
                    let left = at.saturating_sub(self.moment().ms);
                    self.room.rest(Duration::from_millis(left).min(LONG_REST));
                }
            }
        }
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

pub(super) struct LiveSocket {
    seat: u64,
    inbox: Arc<Inbox>,
    outbox: Arc<Outbox>,
}

impl LiveSocket {
    pub(super) fn leave(&self) {
        self.inbox.end(1000, "done");
    }
}

pub(super) fn open_live_socket(
    stream: &mut TcpStream,
    (cell, hub): (&LocalCell, &LiveHub),
    request: &HttpRequest,
) -> Result<LiveSocket, HttpResponse> {
    let sign_in = SignIn::new(request.headers.clone());
    let at = (wall_clock_secs(), LeaseEnd::AtExpiry);
    let refuse = |refusal: norn_api::refusal::Refusal| HttpResponse::refusal(&refusal);
    let lease = hub
        .resolver
        .lease(sign_in.request(), cell.scope(), at)
        .map_err(refuse)?;
    let (accept, protocol) = prepare_upgrade(cell, request)?;
    let reader = lease.actor().map(|actor| (**actor).clone());
    let session = LiveSession::admitted(protocol, reader, cell).map_err(refuse)?;
    let lease = Arc::new(lease);
    let (inbox, outbox) = (
        Arc::new(Inbox::default()),
        Arc::new(Outbox::new(Arc::clone(&lease))),
    );
    let opened = Opened {
        session,
        lease,
        asserted: sign_in.asserted(),
    };
    let now = hub.moment();
    let Some(seat) = hub.room.sit(opened, &inbox, Arc::clone(&outbox), now) else {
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
        inbox.end(1000, "done");
        return Err(synthetic_refusal(
            500,
            "host.io",
            "host",
            "WebSocket upgrade write failed",
            "client disconnected during upgrade",
        ));
    }
    Ok(LiveSocket {
        seat,
        inbox,
        outbox,
    })
}

struct Hangup(TcpStream);

impl Drop for Hangup {
    fn drop(&mut self) {
        let _closed = self.0.shutdown(Shutdown::Both);
    }
}

pub(super) fn serve_live_socket(
    hub: &LiveHub,
    mut stream: TcpStream,
    initial_bytes: Vec<u8>,
    socket: &LiveSocket,
) {
    let _write_timeout = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let _nodelay = stream.set_nodelay(true);
    let (Ok(incoming), Ok(ending)) = (stream.try_clone(), stream.try_clone()) else {
        socket.inbox.end(1011, "internal error");
        return;
    };
    let mut conn = BufferedStream {
        stream: incoming,
        prefix: initial_bytes,
        offset: 0,
    };
    std::thread::scope(|scope| {
        let _hangup = Hangup(ending);
        let reader = std::thread::Builder::new()
            .name("norn-live-read".to_owned())
            .spawn_scoped(scope, || {
                let (code, reason) = contained("reading a live connection", || {
                    read_messages(&mut conn, socket)
                })
                .unwrap_or((1011, "internal error"));
                socket.inbox.end(code, reason);
            });
        if reader.is_err() {
            socket.inbox.end(1011, "internal error");
        }
        let _written = contained("answering a live connection", || {
            write_frames(hub, &mut stream, socket)
        });
        socket.inbox.end(1000, "done");
    });
}

fn write_frames(hub: &LiveHub, stream: &mut TcpStream, socket: &LiveSocket) -> std::io::Result<()> {
    loop {
        match socket.outbox.wait(LONG_REST, |lease| hub.stands(lease)) {
            None => {}
            Some(Next::Pong(payload)) => {
                write_ws_frame(stream, 0xA, [IoSlice::new(&payload), IoSlice::new(&[])])?;
            }
            Some(Next::Frame(frame)) => {
                let opcode = match &frame {
                    Frame::Text { .. } => 0x1,
                    Frame::Packed { .. } => 0x2,
                };
                write_ws_frame(stream, opcode, frame.slices())?;
                if socket.outbox.has_room_again() {
                    hub.room.wake(socket.seat);
                }
            }
            Some(Next::Close(code, reason)) => return write_ws_close(stream, code, reason),
        }
    }
}

fn read_messages(conn: &mut BufferedStream, socket: &LiveSocket) -> (u16, &'static str) {
    let mut fragmented: Option<Vec<u8>> = None;
    loop {
        let (fin, opcode, payload) = match read_ws_frame(conn, MAX_MESSAGE) {
            Ok(FrameRead::Frame {
                fin,
                opcode,
                payload,
            }) => (fin, opcode, payload),
            Ok(FrameRead::Eof) | Err(_) => return (1000, "done"),
            Ok(FrameRead::TimedOut) => return (4408, "message not finished in time"),
            Ok(FrameRead::TooLarge) => return (1009, "message too large"),
            Ok(FrameRead::ProtocolError) => return (1002, "protocol error"),
        };
        let complete = match opcode {
            0x8 => return (1000, ""),
            0x9 => {
                socket.outbox.pong(payload);
                continue;
            }
            0xA => continue,
            0x2 => return (1003, "text frames only"),
            0x1 if fragmented.is_some() => return (1002, "unexpected text frame"),
            0x1 if fin => payload,
            0x1 => {
                fragmented = Some(payload);
                continue;
            }
            0x0 => {
                let Some(held) = fragmented.as_mut() else {
                    return (1002, "unexpected continuation frame");
                };
                if held.len().saturating_add(payload.len()) > MAX_MESSAGE {
                    return (1009, "message too large");
                }
                held.extend_from_slice(&payload);
                if !fin {
                    continue;
                }
                fragmented.take().unwrap_or_default()
            }
            _ => return (1002, "unsupported opcode"),
        };
        let Ok(message) = String::from_utf8(complete) else {
            return (1007, "not JSON");
        };
        if !socket.inbox.push_when_free(message) {
            return (1000, "done");
        }
    }
}

struct BufferedStream {
    stream: TcpStream,
    prefix: Vec<u8>,
    offset: usize,
}

enum ExactRead {
    Complete,
    Eof,
    TimedOut,
}

impl BufferedStream {
    fn read_first_byte(&mut self) -> std::io::Result<Option<u8>> {
        if let Some(&byte) = self.prefix.get(self.offset) {
            self.offset = self.offset.saturating_add(1);
            return Ok(Some(byte));
        }
        self.stream.set_read_timeout(None)?;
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
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(ExactRead::TimedOut);
            };
            if remaining.is_zero() {
                return Ok(ExactRead::TimedOut);
            }
            self.stream.set_read_timeout(Some(remaining))?;
            let Some(rest) = dest.get_mut(filled..) else {
                break;
            };
            match self.stream.read(rest) {
                Ok(0) => return Ok(ExactRead::Eof),
                Ok(read_bytes) => {
                    filled = filled.saturating_add(read_bytes);
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => {}
                Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(err) => return Err(err),
            }
        }
        Ok(ExactRead::Complete)
    }
}

enum FrameRead {
    Eof,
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
) -> std::io::Result<Option<FrameRead>> {
    match conn.read_exact_until(dest, deadline)? {
        ExactRead::Complete => Ok(None),
        ExactRead::Eof => Ok(Some(FrameRead::Eof)),
        ExactRead::TimedOut => Ok(Some(FrameRead::TimedOut)),
    }
}

fn read_ws_frame(conn: &mut BufferedStream, max_len: usize) -> std::io::Result<FrameRead> {
    let b0 = match conn.read_first_byte() {
        Ok(Some(byte)) => byte,
        Ok(None) => return Ok(FrameRead::Eof),
        Err(err) => return Err(err),
    };
    let Some(deadline) = Instant::now().checked_add(FRAME_IO_TIMEOUT) else {
        return Ok(FrameRead::TimedOut);
    };
    let mut b1_buf = [0_u8; 1];
    if let Some(early) = read_exact_or_stop(conn, &mut b1_buf, deadline)? {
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
            if let Some(early) = read_exact_or_stop(conn, &mut ext, deadline)? {
                return Ok(early);
            }
            usize::from(u16::from_be_bytes(ext))
        }
        _ => {
            let mut ext = [0_u8; 8];
            if let Some(early) = read_exact_or_stop(conn, &mut ext, deadline)? {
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
    if let Some(early) = read_exact_or_stop(conn, &mut mask, deadline)? {
        return Ok(early);
    }
    let mut payload = vec![0_u8; payload_len];
    if let Some(early) = read_exact_or_stop(conn, &mut payload, deadline)? {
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

fn write_ws_frame(
    stream: &mut TcpStream,
    opcode: u8,
    [first, second]: [IoSlice<'_>; 2],
) -> std::io::Result<()> {
    let length = first.len().saturating_add(second.len());
    let mut head = Vec::with_capacity(10);
    head.push(0x80 | (opcode & 0x0f));
    if let Ok(len) = u8::try_from(length)
        && len <= 125
    {
        head.push(len);
    } else if let Ok(len) = u16::try_from(length) {
        head.push(126);
        head.extend_from_slice(&len.to_be_bytes());
    } else {
        let len = u64::try_from(length).unwrap_or(u64::MAX);
        head.push(127);
        head.extend_from_slice(&len.to_be_bytes());
    }
    let mut parts = [IoSlice::new(&head), first, second];
    let mut left = parts.as_mut_slice();
    IoSlice::advance_slices(&mut left, 0);
    while !left.is_empty() {
        match stream.write_vectored(left) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(written) => IoSlice::advance_slices(&mut left, written),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn write_ws_close(stream: &mut TcpStream, code: u16, reason: &str) -> std::io::Result<()> {
    let mut payload = Vec::with_capacity(2_usize.saturating_add(reason.len().min(123)));
    payload.extend_from_slice(&code.to_be_bytes());
    let reason_bytes = reason.as_bytes();
    let take = reason_bytes.len().min(123);
    if let Some(slice) = reason_bytes.get(..take) {
        payload.extend_from_slice(slice);
    }
    write_ws_frame(stream, 0x8, [IoSlice::new(&payload), IoSlice::new(&[])])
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
