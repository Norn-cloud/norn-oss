use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use norn_api::auth_lease::{AuthLease, LeaseEnd};
use norn_api::http_server::PrincipalResolver;
use norn_api::live::{
    CHANGES_PROTOCOL, Doorway, Frame, Inbox, LiveCell, LiveRoom, LiveSession, MAX_MESSAGE,
    MAX_PERSON_CONNECTIONS, Moment, Opened, Outlet, Pause, Position, Purpose, Renewal, SIGNED_OUT,
    Seats, SignIn, Slice,
};
use norn_api::scope::CellScope;
use rivetkit::{WebSocket, WsMessage};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::sync::{Notify, oneshot};
use tokio::time::{Instant, sleep_until, timeout};
use tokio_util::sync::CancellationToken;

use crate::actor::{CellActor, now_ms, parse_cell_header, runtime_on_slot};

const MAX_SOCKETS: usize = 256;
const MAX_HELLO: usize = 64 * 1_024;
const SIGN_IN_WITHIN: Duration = Duration::from_secs(5);
const SLICE: Slice = Slice { seats: 32, ms: 2 };
const DENIED: (u16, &str) = (1008, "access denied");
const TOO_MANY: (u16, &str) = (1013, "too many live readers");
const TOO_LATE: (u16, &str) = (1013, "sign-in took too long");
const UNAVAILABLE: (u16, &str) = (1011, "cell unavailable");
const BROKEN: (u16, &str) = (1011, "internal error");

type Closing = (u16, &'static str);

#[derive(Serialize, Deserialize)]
pub(crate) struct Hello {
    pub(crate) headers: BTreeMap<String, Vec<String>>,
}

pub(crate) struct Live {
    room: Arc<LiveRoom<Link>>,
    rung: Arc<Notify>,
    doorway: Doorway<CancellationToken>,
    began: Instant,
}

impl Live {
    pub(crate) fn new(resolver: Arc<PrincipalResolver>) -> Self {
        let rung = Arc::new(Notify::new());
        let bell = Arc::clone(&rung);
        let limits = Seats {
            all: MAX_SOCKETS,
            each: MAX_PERSON_CONNECTIONS,
        };
        let wake = Box::new(move || bell.notify_one());
        Self {
            room: Arc::new(LiveRoom::new(resolver, limits, wake)),
            rung,
            doorway: Doorway::default(),
            began: Instant::now(),
        }
    }

    pub(crate) fn wake_since(&self, before: &Position, cell: &dyn LiveCell, writer: Option<&str>) {
        self.room.committed_since(before, cell, writer);
    }

    pub(crate) fn counted(&self) {
        self.room.counted();
    }

    fn moment(&self) -> Moment {
        Moment {
            ms: u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX),
            wall_ms: now_ms(),
        }
    }

    fn greet(self: &Arc<Self>) -> Stranger {
        let turned_away = CancellationToken::new();
        let (turn, longest) = self.doorway.enter(turned_away.clone());
        if let Some(longest) = longest {
            longest.cancel();
        }
        Stranger {
            live: Arc::clone(self),
            turn,
            turned_away,
        }
    }
}

struct Stranger {
    live: Arc<Live>,
    turn: u64,
    turned_away: CancellationToken,
}

impl Drop for Stranger {
    fn drop(&mut self) {
        self.live.doorway.leave(self.turn);
    }
}

struct Arrivals {
    inbox: Arc<Inbox>,
    hello: oneshot::Receiver<String>,
    gone: CancellationToken,
}

fn listen(socket: &WebSocket) -> Arrivals {
    let inbox = Arc::new(Inbox::default());
    let (opening, hello) = oneshot::channel();
    let opening = Mutex::new(Some(opening));
    let arrived = Arc::clone(&inbox);
    socket.configure_message_event_callback(Some(Arc::new(move |message, _index| {
        let first = opening
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let longest = if first.is_some() {
            MAX_HELLO
        } else {
            MAX_MESSAGE
        };
        match message {
            WsMessage::Text(text) if text.len() <= longest => {
                let full = match first {
                    Some(first) => first.send(text).is_err(),
                    None => arrived.push(text).is_err(),
                };
                if full {
                    arrived.end(1008, "too many waiting messages");
                }
            }
            WsMessage::Text(_) => arrived.end(1009, "message too large"),
            WsMessage::Binary(_) => arrived.end(1003, "text frames only"),
        }
        Ok(())
    })));
    let left = Arc::clone(&inbox);
    let gone = CancellationToken::new();
    let leaving = gone.clone();
    socket.configure_close_event_callback(Some(Arc::new(move |_code, _reason, _clean| {
        left.end(1000, "done");
        leaving.cancel();
        Box::pin(async { Ok(()) })
    })));
    Arrivals { inbox, hello, gone }
}

struct Link {
    socket: WebSocket,
    person: Option<Box<str>>,
    tasks: Handle,
}

impl Outlet for Link {
    fn send(&self, lease: &Arc<AuthLease>, _purpose: Purpose, frame: Frame) -> bool {
        if !crate::live_delivery::same_reader(self.person.as_deref(), lease.person()) {
            return false;
        }
        let message = frame
            .joined()
            .map_or_else(WsMessage::Binary, WsMessage::Text);
        self.socket.send(message);
        true
    }

    fn close(&self, code: u16, reason: &'static str) {
        self.tasks
            .spawn(hang_up(self.socket.clone(), (code, reason)));
    }
}

async fn hang_up(socket: WebSocket, (code, reason): Closing) {
    if let Some(reason) = crate::live_delivery::failure(code, reason) {
        tracing::error!(reason, "a live connection stopped unexpectedly");
    }
    socket.close(Some(code), Some(reason.to_owned())).await;
}

pub(crate) fn follow(
    actor: Arc<CellActor>,
    live: Arc<Live>,
    socket: WebSocket,
    scope: Option<CellScope>,
) {
    let arrivals = listen(&socket);
    let stranger = live.greet();
    tokio::spawn(async move {
        let opening = tokio::spawn(open(
            (actor, live),
            socket.clone(),
            scope,
            arrivals,
            stranger,
        ));
        if let Err(closing) = opening.await.unwrap_or(Err(BROKEN)) {
            hang_up(socket, closing).await;
        }
    });
}

async fn signed_in(
    resolver: &PrincipalResolver,
    hello: oneshot::Receiver<String>,
) -> Result<(AuthLease, CellScope, SignIn), Closing> {
    let hello = hello.await.ok();
    let Some(Hello { headers }) = hello.and_then(|text| serde_json::from_str(&text).ok()) else {
        return Err((1002, "expected the opening message"));
    };
    let Ok(scope) = parse_cell_header(&headers) else {
        return Err(DENIED);
    };
    let sign_in = SignIn::new(headers);
    let lease = resolver
        .lease_async(sign_in.request(), &scope, signing_time())
        .await
        .map_err(|_refused| SIGNED_OUT)?;
    Ok((lease, scope, sign_in))
}

fn signing_time() -> (u64, LeaseEnd) {
    (
        Duration::from_millis(now_ms()).as_secs(),
        LeaseEnd::WithLeeway,
    )
}

async fn open(
    (actor, live): (Arc<CellActor>, Arc<Live>),
    socket: WebSocket,
    bound: Option<CellScope>,
    Arrivals { inbox, hello, gone }: Arrivals,
    stranger: Stranger,
) -> Result<(), Closing> {
    let (lease, scope, sign_in) = tokio::select! {
        biased;
        signed_in = timeout(SIGN_IN_WITHIN, signed_in(&actor.resolver, hello)) => {
            signed_in.unwrap_or(Err(TOO_LATE))?
        }
        () = gone.cancelled() => return Ok(()),
        () = stranger.turned_away.cancelled() => return Err(TOO_MANY),
    };
    let bound = bound.ok_or(DENIED)?;
    if !crate::live_delivery::same_cell(
        &scope.org_id,
        &scope.environment_id,
        &bound.org_id,
        &bound.environment_id,
    ) {
        return Err(DENIED);
    }
    drop(stranger);
    let reader = lease.actor().map(|actor| (**actor).clone());
    let outlet = Link {
        socket,
        person: lease.person().map(Box::from),
        tasks: Handle::current(),
    };
    let opened = Opened {
        session: LiveSession::opening(Some(CHANGES_PROTOCOL), reader),
        lease: Arc::new(lease),
        asserted: sign_in.asserted(),
    };
    live.room
        .sit(opened, &inbox, outlet, live.moment())
        .ok_or(TOO_MANY)?;
    if live.room.needs_driver() {
        tokio::spawn(drive(actor, live, bound));
    }
    Ok(())
}

struct Driving {
    live: Arc<Live>,
    rested: bool,
}

impl Drop for Driving {
    fn drop(&mut self) {
        if !self.rested {
            self.live.room.lost_driver(BROKEN.0, BROKEN.1);
        }
    }
}

async fn renew(actor: Arc<CellActor>, live: Arc<Live>, scope: CellScope, renewal: Renewal) {
    let request = renewal.sign_in.request();
    let lease = actor
        .resolver
        .lease_async(request, &scope, signing_time())
        .await;
    live.room.renewed(renewal.seat, lease.ok());
}

async fn drive(actor: Arc<CellActor>, live: Arc<Live>, scope: CellScope) {
    let mut driving = Driving {
        live: Arc::clone(&live),
        rested: false,
    };
    loop {
        actor.resolver.keep_keys();
        for renewal in live.room.renewals() {
            let (actor, live) = (Arc::clone(&actor), Arc::clone(&live));
            tokio::spawn(renew(actor, live, scope.clone(), renewal));
        }
        let (turning, scope) = (Arc::clone(&live), scope.clone());
        let paused = actor
            .cell
            .call(move |slot| {
                slot.tell_when_counted(&turning);
                let runtime = runtime_on_slot(slot, scope, now_ms()).ok()?;
                let clock = || turning.moment();
                let paused = turning.room.turn(runtime, &clock, SLICE);
                if paused == Pause::Broken {
                    slot.runtime = None;
                }
                Some(paused)
            })
            .await;
        match paused.ok().flatten() {
            Some(Pause::More | Pause::Broken) => continue,
            Some(Pause::Until(at)) => {
                let wakes = live.began.checked_add(Duration::from_millis(at));
                tokio::select! {
                    () = live.rung.notified() => {}
                    () = sleep_until(wakes.unwrap_or_else(Instant::now)), if wakes.is_some() => {}
                }
                continue;
            }
            Some(Pause::Empty) => {}
            None => live.room.close_all(UNAVAILABLE.0, UNAVAILABLE.1),
        }
        if live.room.may_rest() {
            driving.rested = true;
            return;
        }
    }
}
