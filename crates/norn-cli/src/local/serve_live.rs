use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use norn_api::auth_lease::{AuthLease, LeaseEnd};
use norn_api::http_server::PrincipalResolver;
use norn_api::http_wire::{parse_query, single_header, synthetic_refusal};
pub(super) use norn_api::live::SUBSCRIBE_PATH;
use norn_api::live::{
    CHANGES_PROTOCOL, Inbox, LiveRoom, LiveSession, MAX_PERSON_CONNECTIONS, Moment, Opened, Outbox,
    Pause, SNAPSHOTS_PROTOCOL, Seats, SignIn, Slice,
};
use norn_api::local_cell::LocalCell;
use norn_api::runtime::{HttpRequest, HttpResponse};
use norn_api::scope::CellScope;
use norn_api::socket_host::{Floor, Seated};

use super::dev_server::wall_clock_ms;

const KEPT_FOR_REQUESTS: usize = 8;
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
    pub(super) fn new(resolver: &Arc<PrincipalResolver>, connections: usize) -> Self {
        let limits = Seats {
            all: connections.saturating_sub(connections.div_ceil(KEPT_FOR_REQUESTS)),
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

impl Floor for LiveHub {
    fn stands(&self, lease: &AuthLease) -> bool {
        self.resolver.stands(lease, wall_clock_secs())
    }

    fn has_room(&self, seat: u64) {
        self.room.wake(seat);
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

pub(super) fn open_live_socket(
    (cell, hub): (&LocalCell, &LiveHub),
    request: &HttpRequest,
) -> Result<Seated, HttpResponse> {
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
    Ok(Seated {
        seat,
        inbox,
        outbox,
        head,
    })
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
