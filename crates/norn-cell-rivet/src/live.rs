use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use flate2::{Compress, Compression, FlushCompress, Status};
use norn_api::HttpRequest;
use norn_api::live::{
    CHANGES_PROTOCOL, LiveCell, LiveReads, LiveSession, MAX_MESSAGE, MAX_PERSON_CONNECTIONS,
    Outgoing, PULSE_MS, Position, SUBSCRIBE_PATH, TOO_SLOW, TOO_SLOW_MS,
};
use norn_api::scope::CellScope;
use rivetkit::{WebSocket, WsMessage};
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep_until, timeout};
use tokio_util::sync::CancellationToken;

use crate::actor::{CellActor, now_ms, parse_cell_header, runtime_on_slot};

const COMPRESS_FROM: usize = 512;
const MAX_SOCKETS: usize = 256;
const MAX_WAITING_MESSAGES: usize = 64;
const MAX_HELLO: usize = 64 * 1_024;
const HELLO_WITHIN: Duration = Duration::from_secs(10);
const SETTLE: Duration = Duration::from_millis(50);
const BETWEEN_TURNS: Duration = Duration::from_millis(1);
const PULSE: Duration = Duration::from_millis(PULSE_MS);
const EXPIRED: (u16, &str) = (4401, "token expired");
const TOO_MANY: (u16, &str) = (1013, "too many live readers");

#[derive(Serialize, Deserialize)]
pub(crate) struct Hello {
    pub(crate) headers: BTreeMap<String, Vec<String>>,
}

pub(crate) struct Live {
    reads: LiveReads,
    commits: watch::Sender<u64>,
    sockets: Arc<Semaphore>,
    people: Mutex<BTreeMap<String, Weak<Semaphore>>>,
}

impl Default for Live {
    fn default() -> Self {
        Self {
            reads: LiveReads::default(),
            commits: watch::Sender::new(0),
            sockets: Arc::new(Semaphore::new(MAX_SOCKETS)),
            people: Mutex::default(),
        }
    }
}

impl Live {
    pub(crate) fn wake_since(&self, before: &Position, cell: &dyn LiveCell, writer: Option<&str>) {
        if self.reads.committed_since(before, cell, writer) {
            self.commits
                .send_modify(|count| *count = count.wrapping_add(1));
        }
    }

    fn admit(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.sockets).try_acquire_owned().ok()
    }

    fn seat(&self, person: &str) -> Option<OwnedSemaphorePermit> {
        let mut people = self.people.lock().unwrap_or_else(PoisonError::into_inner);
        people.retain(|_, seats| seats.strong_count() > 0);
        let seats = people
            .get(person)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| Arc::new(Semaphore::new(MAX_PERSON_CONNECTIONS)));
        people.insert(person.to_owned(), Arc::downgrade(&seats));
        drop(people);
        seats.try_acquire_owned().ok()
    }
}

struct Inbox {
    messages: mpsc::Receiver<String>,
    gone: CancellationToken,
    refused: Arc<OnceLock<(u16, &'static str)>>,
}

impl Inbox {
    fn listen(socket: &WebSocket) -> Self {
        let (arrived, messages) = mpsc::channel(MAX_WAITING_MESSAGES);
        let gone = CancellationToken::new();
        let refused = Arc::new(OnceLock::new());
        let (stop, why) = (gone.clone(), Arc::clone(&refused));
        socket.configure_message_event_callback(Some(Arc::new(move |message, _index| {
            let refusal = match message {
                WsMessage::Text(text) if text.len() <= MAX_HELLO => arrived
                    .try_send(text)
                    .err()
                    .map(|_full| (1008, "too many waiting messages")),
                WsMessage::Text(_) => Some((1009, "message too large")),
                WsMessage::Binary(_) => Some((1003, "text frames only")),
            };
            if let Some(refusal) = refusal {
                let _first = why.set(refusal);
                stop.cancel();
            }
            Ok(())
        })));
        let closed = gone.clone();
        socket.configure_close_event_callback(Some(Arc::new(move |_code, _reason, _clean| {
            closed.cancel();
            Box::pin(async { Ok(()) })
        })));
        Self {
            messages,
            gone,
            refused,
        }
    }
}

enum Turn {
    Message(String),
    Likely,
    All,
    Oldest,
    Pulse,
    Renew,
}

struct Follower {
    actor: Arc<CellActor>,
    live: Arc<Live>,
    socket: WebSocket,
    scope: CellScope,
    request: HttpRequest,
    person: Option<String>,
    session: Option<LiveSession>,
}

pub(crate) fn follow(
    actor: Arc<CellActor>,
    live: Arc<Live>,
    socket: WebSocket,
    scope: Option<CellScope>,
) {
    let inbox = Inbox::listen(&socket);
    tokio::spawn(async move {
        let (code, reason) = match live.admit() {
            Some(permit) => {
                let served = socket.clone();
                let serving = tokio::spawn(async move {
                    let _permit = permit;
                    serve(actor, live, served, scope, inbox).await
                });
                serving.await.unwrap_or((1011, "internal error"))
            }
            None => TOO_MANY,
        };
        if let Some(reason) = crate::live_delivery::failure(code, reason) {
            tracing::error!(reason, "a live connection stopped unexpectedly");
        }
        socket.close(Some(code), Some(reason.to_owned())).await;
    });
}

async fn serve(
    actor: Arc<CellActor>,
    live: Arc<Live>,
    socket: WebSocket,
    bound: Option<CellScope>,
    mut inbox: Inbox,
) -> (u16, &'static str) {
    let hello = timeout(HELLO_WITHIN, inbox.messages.recv()).await;
    let Some(Hello { headers }) = hello
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str(&text).ok())
    else {
        return (1002, "expected the opening message");
    };
    let (Some(bound), Ok(scope)) = (bound, parse_cell_header(&headers)) else {
        return (1008, "access denied");
    };
    if !crate::live_delivery::same_cell(
        &scope.org_id,
        &scope.environment_id,
        &bound.org_id,
        &bound.environment_id,
    ) {
        return (1008, "access denied");
    }
    let mut commits = live.commits.subscribe();
    let mut follower = Follower::new((actor, live), socket, scope, headers);
    let _seat = match follower.seated().await {
        Ok(seat) => seat,
        Err(closed) => return closed,
    };
    let mut pulse = interval(PULSE);
    pulse.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut held = VecDeque::new();
    let mut settle: Option<Instant> = None;
    let mut waiting = false;
    let mut kept_up = Instant::now();
    loop {
        let turn = tokio::select! {
            biased;
            () = inbox.gone.cancelled() => {
                return inbox.refused.get().copied().unwrap_or((1000, "done"));
            }
            Some(text) = async { held.pop_front() }, if follower.keeps_up() => Turn::Message(text),
            message = inbox.messages.recv() => match message {
                Some(text) if text.len() <= MAX_MESSAGE => Turn::Message(text),
                Some(_) => return (1009, "message too large"),
                None => return (1000, "done"),
            },
            _tick = pulse.tick() => Turn::Pulse,
            changed = commits.changed() => match changed {
                Ok(()) => Turn::Likely,
                Err(_stopped) => return (1001, "server shutting down"),
            },
            () = sleep_until(settle.unwrap_or(kept_up)), if settle.is_some() => Turn::Oldest,
        };
        let oldest = matches!(turn, Turn::Oldest);
        settle = match turn {
            Turn::Likely => settle.or_else(|| Instant::now().checked_add(SETTLE)),
            Turn::All | Turn::Oldest | Turn::Pulse => None,
            Turn::Message(_) | Turn::Renew => settle,
        };
        if follower.keeps_up() {
            kept_up = Instant::now();
        } else if kept_up.elapsed() >= Duration::from_millis(TOO_SLOW_MS) {
            return TOO_SLOW;
        }
        let turn = match turn {
            turn if follower.keeps_up() => turn,
            Turn::Message(text) if LiveSession::confirms(&text) => Turn::Message(text),
            Turn::Message(text) if held.len() < MAX_WAITING_MESSAGES => {
                held.push_back(text);
                continue;
            }
            Turn::Message(_) => return (1008, "too many waiting messages"),
            Turn::Likely | Turn::All | Turn::Oldest | Turn::Pulse | Turn::Renew => {
                waiting = true;
                continue;
            }
        };
        if let Err(closed) = follower.take_turn(turn).await {
            return closed;
        }
        if oldest && follower.overdue() {
            settle = Instant::now().checked_add(BETWEEN_TURNS);
        }
        if waiting && follower.keeps_up() {
            waiting = false;
            if let Err(closed) = follower.take_turn(Turn::All).await {
                return closed;
            }
        }
    }
}

impl Follower {
    fn new(
        (actor, live): (Arc<CellActor>, Arc<Live>),
        socket: WebSocket,
        scope: CellScope,
        headers: BTreeMap<String, Vec<String>>,
    ) -> Self {
        Self {
            actor,
            live,
            socket,
            scope,
            request: HttpRequest {
                method: "GET".to_owned(),
                path: SUBSCRIBE_PATH.to_owned(),
                query: String::new(),
                headers,
                body: String::new(),
            },
            person: None,
            session: None,
        }
    }

    async fn seated(&mut self) -> Result<Option<OwnedSemaphorePermit>, (u16, &'static str)> {
        let caller = self.caller().await.ok_or(EXPIRED)?;
        self.person = caller.as_ref().map(|actor| actor.user_id.clone());
        let person = self.person.as_deref();
        let seat = person
            .map(|person| self.live.seat(person).ok_or(TOO_MANY))
            .transpose()?;
        self.session = Some(LiveSession::new(Some(CHANGES_PROTOCOL), caller));
        Ok(seat)
    }

    fn keeps_up(&self) -> bool {
        self.session.as_ref().is_some_and(LiveSession::keeps_up)
    }

    fn overdue(&self) -> bool {
        let reads = &self.live.reads;
        self.session
            .as_ref()
            .is_some_and(|session| session.overdue(reads))
    }

    async fn caller(&self) -> Option<Option<norn_api::LocalActor>> {
        let now = Duration::from_millis(now_ms()).as_secs();
        self.actor
            .resolver
            .resolve_async(&self.request, &self.scope, now)
            .await
            .ok()
    }

    async fn take_turn(&mut self, turn: Turn) -> Result<(), (u16, &'static str)> {
        let mut turn = turn;
        loop {
            let caller = self.caller().await.ok_or(EXPIRED)?;
            let current = caller.as_ref().map(|actor| actor.user_id.clone());
            if !crate::live_delivery::same_reader(self.person.as_deref(), current.as_deref()) {
                return Err(EXPIRED);
            }
            let mut session = self.session.take().ok_or((1011, "session lost"))?;
            let live = Arc::clone(&self.live);
            let scope = self.scope.clone();
            let (session, out) = self
                .actor
                .cell
                .call(move |slot| {
                    let runtime = runtime_on_slot(slot, scope, now_ms()).ok()?;
                    let reads = &live.reads;
                    let mut out = session.hold(reads, runtime, caller);
                    out.extend(match turn {
                        Turn::Message(text) => session.receive(reads, runtime, &text),
                        Turn::Likely => session.refresh_likely(reads, runtime),
                        Turn::All => session.refresh(reads, runtime),
                        Turn::Oldest => session.refresh_oldest(reads, runtime),
                        Turn::Pulse | Turn::Renew => session.pulse(reads, runtime),
                    });
                    Some((session, out))
                })
                .await
                .ok()
                .flatten()
                .ok_or((1011, "cell unavailable"))?;
            self.session = Some(session);
            let Some(token) = self.write_out(out, current.as_deref())? else {
                return Ok(());
            };
            self.request
                .headers
                .insert("authorization".to_owned(), vec![format!("Bearer {token}")]);
            turn = Turn::Renew;
        }
    }

    fn write_out(
        &mut self,
        out: Vec<Outgoing>,
        current: Option<&str>,
    ) -> Result<Option<String>, (u16, &'static str)> {
        let mut renewed = None;
        for outgoing in out {
            match outgoing {
                Outgoing::Message(text) => self.write_text(text, current)?,
                Outgoing::Renew { token, .. } => renewed = Some(token),
                Outgoing::Close { code, reason } => return Err((code, reason)),
            }
        }
        Ok(renewed)
    }

    fn write_text(
        &mut self,
        text: String,
        current: Option<&str>,
    ) -> Result<(), (u16, &'static str)> {
        let packed = (text.len() >= COMPRESS_FROM)
            .then(|| deflated(text.as_bytes()))
            .flatten();
        let message = packed.map_or(WsMessage::Text(text), WsMessage::Binary);
        let bytes = match &message {
            WsMessage::Text(text) => text.len(),
            WsMessage::Binary(packed) => packed.len(),
        };
        self.deliver(message, current)?;
        self.session
            .as_mut()
            .and_then(|session| session.sent(bytes))
            .map_or(Ok(()), |ask| {
                self.deliver(WsMessage::Text(ask.to_owned()), current)
            })
    }

    fn deliver(
        &self,
        message: WsMessage,
        current: Option<&str>,
    ) -> Result<(), (u16, &'static str)> {
        if !crate::live_delivery::same_reader(self.person.as_deref(), current) {
            return Err(EXPIRED);
        }
        self.socket.send(message);
        Ok(())
    }
}

fn deflated(text: &[u8]) -> Option<Vec<u8>> {
    let mut packed = Vec::with_capacity(text.len());
    let status = Compress::new(Compression::fast(), false)
        .compress_vec(text, &mut packed, FlushCompress::Finish)
        .ok()?;
    (status == Status::StreamEnd).then_some(packed)
}
