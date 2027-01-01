use std::io::{self, IoSlice};
use std::net::TcpListener as StdListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
use tokio::time::{Instant, sleep, timeout, timeout_at};

use crate::auth_lease::AuthLease;
use crate::http_wire::{
    Arrived, Progress, RequestReader, is_websocket_upgrade, request_timeout_response,
    synthetic_refusal,
};
use crate::live::{Frame, Inbox, MAX_MESSAGE, Next, Outbox, SUBSCRIBE_PATH};
use crate::runtime::{HttpRequest, HttpResponse};
use crate::socket_io::{Streak, read_some};
use crate::wire::{Pen, Wire};
use crate::wire_order_core::Act;
use crate::ws_frame::{BINARY, CLOSE, Ending, Messages, PONG, Said, TEXT};

pub const MOST_REQUESTS: usize = 256;

const REQUEST_WITHIN: Duration = Duration::from_secs(30);
const IDLE_FOR: Duration = Duration::from_secs(75);
const FRAME_WITHIN: Duration = Duration::from_secs(5);
const WRITE_WITHIN: Duration = Duration::from_secs(30);
const STOP_WITHIN: Duration = Duration::from_secs(60);
const ACCEPT_AGAIN: Duration = Duration::from_millis(50);
const SMALL_BODY: usize = 64 * 1_024;
const LARGE_BODIES_KIB: usize = 64 * 1_024;
const LONGEST_REASON: usize = 123;

pub trait Floor: Send + Sync + 'static {
    fn stands(&self, lease: &AuthLease) -> bool;
    fn has_room(&self, seat: u64);
}

pub struct Seated {
    pub seat: u64,
    pub inbox: Arc<Inbox>,
    pub outbox: Arc<Outbox>,
    pub accept: String,
    pub protocol: Option<&'static str>,
}

pub enum Reply {
    Answer(HttpResponse),
    Live(Seated),
}

pub struct Job {
    pub request: HttpRequest,
    pub expires: std::time::Instant,
    asks_live: bool,
    reply: oneshot::Sender<Reply>,
}

impl Job {
    #[must_use]
    pub const fn asks_live(&self) -> bool {
        self.asks_live
    }

    pub fn answer(self, reply: Reply) {
        let act = match &reply {
            Reply::Answer(response) => Act::Answered {
                status: response.status,
                last: false,
            },
            Reply::Live(_) => Act::Upgraded,
        };
        let unsent = if crate::wire_order_core::suits(self.asks_live, act) {
            self.reply.send(reply).err()
        } else {
            Some(reply)
        };
        if let Some(Reply::Live(unheard)) = unsent {
            unheard.inbox.end(1000, "done");
        }
    }
}

pub struct Host<F> {
    floor: Arc<F>,
    jobs: SyncSender<Job>,
    connections: Arc<Semaphore>,
    requests: Arc<Semaphore>,
    bodies: Arc<Semaphore>,
    sockets: Arc<Semaphore>,
    most: u32,
    stopping: AtomicBool,
}

struct Turn {
    _request: OwnedSemaphorePermit,
    _body: Option<OwnedSemaphorePermit>,
}

struct Leaving<'a>(&'a Inbox);

impl Drop for Leaving<'_> {
    fn drop(&mut self) {
        self.0.end(1000, "done");
    }
}

fn busy() -> HttpResponse {
    synthetic_refusal(
        503,
        "host.busy",
        "limit",
        "the server is busy",
        "too many requests are in progress; try again shortly",
    )
}

fn asks_live(request: &HttpRequest) -> bool {
    request.method == "GET"
        && request.path == SUBSCRIBE_PATH
        && is_websocket_upgrade(&request.headers)
}

enum Heard {
    Nothing,
    Left,
    Body(usize),
    Request(Arrived),
}

fn hear(
    reader: &mut Option<Box<RequestReader>>,
    early: &mut Vec<u8>,
    bytes: &[u8],
) -> Result<Heard, HttpResponse> {
    if bytes.is_empty() {
        return reader
            .as_ref()
            .map_or(Ok(Heard::Left), |reader| Err(reader.cut_off()));
    }
    let mut rest = bytes;
    let progress = reader.get_or_insert_default().read(&mut rest)?;
    early.extend_from_slice(rest);
    Ok(match progress {
        Progress::More => Heard::Nothing,
        Progress::Body(length) => Heard::Body(length),
        Progress::Done(arrived) => Heard::Request(arrived),
    })
}

impl<F: Floor> Host<F> {
    fn new(floor: Arc<F>, jobs: SyncSender<Job>, connections: usize) -> Self {
        let most = u32::try_from(connections)
            .unwrap_or(u32::MAX)
            .min(u32::try_from(Semaphore::MAX_PERMITS).unwrap_or(u32::MAX));
        let all = usize::try_from(most).unwrap_or(connections);
        Self {
            floor,
            jobs,
            connections: Arc::new(Semaphore::new(all)),
            requests: Arc::new(Semaphore::new(MOST_REQUESTS)),
            bodies: Arc::new(Semaphore::new(LARGE_BODIES_KIB)),
            sockets: Arc::new(Semaphore::new(all)),
            most,
            stopping: AtomicBool::new(false),
        }
    }

    async fn turn(&self, length: usize, expires: Instant) -> Result<Turn, HttpResponse> {
        let request = Arc::clone(&self.requests).try_acquire_owned();
        let request = request.map_err(|_full| busy())?;
        let body = if length > SMALL_BODY {
            let size = u32::try_from(length.div_ceil(1_024)).unwrap_or(u32::MAX);
            let room = Arc::clone(&self.bodies).acquire_many_owned(size);
            let held = timeout_at(expires, room).await;
            Some(held.map_err(|_late| busy())?.map_err(|_closed| busy())?)
        } else {
            None
        };
        Ok(Turn {
            _request: request,
            _body: body,
        })
    }

    async fn next_request(
        &self,
        (wire, early): (&mut Wire, &mut Vec<u8>),
        reader: &mut Option<Box<RequestReader>>,
        patience: Duration,
    ) -> Result<Option<(Arrived, Turn, Instant)>, HttpResponse> {
        let mut streak = Streak::default();
        let mut turn = None;
        let now = Instant::now();
        let mut expires = now.checked_add(patience).unwrap_or(now);
        loop {
            let began = reader.is_some();
            let heard = if early.is_empty() {
                match read_some(wire.stream(), |bytes| hear(reader, early, bytes)) {
                    Ok(Some(heard)) => heard,
                    Ok(None) => {
                        match timeout_at(expires, wire.stream().readable()).await {
                            Ok(Ok(())) => {}
                            Err(_late) if began => return Err(request_timeout_response()),
                            Ok(Err(_)) | Err(_) => return Ok(None),
                        }
                        continue;
                    }
                    Err(_lost) => return Ok(None),
                }
            } else {
                let held = std::mem::take(early);
                hear(reader, early, &held)
            };
            if !began && reader.is_some() && wire.pen().heard(Act::Began).is_err() {
                return Ok(None);
            }
            let heard = heard?;
            streak.another().await;
            let now = Instant::now();
            if !began {
                expires = now.checked_add(REQUEST_WITHIN).unwrap_or(now);
            } else if now >= expires {
                return Err(request_timeout_response());
            }
            let heard = if let Heard::Body(length) = heard {
                turn = Some(self.turn(length, expires).await?);
                let held = std::mem::take(early);
                let mut rest = held.as_slice();
                let progress = reader.get_or_insert_default().read(&mut rest)?;
                early.extend_from_slice(rest);
                match progress {
                    Progress::Done(arrived) => Heard::Request(arrived),
                    Progress::More | Progress::Body(_) => Heard::Nothing,
                }
            } else {
                heard
            };
            match heard {
                Heard::Left => return Ok(None),
                Heard::Nothing | Heard::Body(_) => {}
                Heard::Request(arrived) => {
                    return Ok(turn.map(|turn| (arrived, turn, expires)));
                }
            }
        }
    }

    async fn converse(self: Arc<Self>, stream: TcpStream, _place: OwnedSemaphorePermit) {
        let mut wire = Wire::opened(stream);
        let mut early = Vec::new();
        let mut patience = REQUEST_WITHIN;
        loop {
            let mut reader = None;
            let next = self
                .next_request((&mut wire, &mut early), &mut reader, patience)
                .await;
            let asks_head = reader.is_some_and(|reader| reader.asks_head());
            let (arrived, turn, expires) = match next {
                Ok(Some(next)) => next,
                Ok(None) => return,
                Err(refusal) => {
                    let _told = wire
                        .pen()
                        .answer(&refusal, (false, asks_head), WRITE_WITHIN)
                        .await;
                    return;
                }
            };
            patience = IDLE_FOR;
            let (reply, replied) = oneshot::channel();
            let asks_live = asks_live(&arrived.request);
            let act = Act::Arrived {
                asks_upgrade: asks_live,
            };
            if wire.pen().heard(act).is_err() {
                return;
            }
            let job = Job {
                request: arrived.request,
                asks_live,
                expires: expires.into_std(),
                reply,
            };
            let reply = match self.jobs.try_send(job) {
                Ok(()) => replied.await.ok(),
                Err(TrySendError::Full(_)) => Some(Reply::Answer(busy())),
                Err(TrySendError::Disconnected(_)) => None,
            };
            match reply {
                None => return,
                Some(Reply::Answer(response)) => {
                    let keeps_open = arrived.keeps_open
                        && !self.stopping.load(Ordering::Acquire)
                        && !matches!(response.status, 408 | 413 | 503);
                    let manner = (keeps_open, asks_head);
                    let told = wire.pen().answer(&response, manner, WRITE_WITHIN).await;
                    if told.is_err() || !keeps_open {
                        return;
                    }
                }
                Some(Reply::Live(seated)) => {
                    let _leaving = Leaving(&seated.inbox);
                    let Ok(_socket) = self.sockets.try_acquire() else {
                        return;
                    };
                    drop(turn);
                    self.carry(&mut wire, early, &seated).await;
                    return;
                }
            }
        }
    }

    async fn carry(&self, wire: &mut Wire, early: Vec<u8>, seated: &Seated) {
        let (stream, mut pen) = wire.split();
        let head = (seated.accept.as_str(), seated.protocol);
        if pen.upgrade(head, WRITE_WITHIN).await.is_err() {
            return;
        }
        let reading = async {
            let (code, reason) = listen(stream, early, seated).await;
            seated.inbox.end(code, reason);
            std::future::pending::<()>().await;
        };
        tokio::select! {
            _written = self.speak(pen, seated) => {}
            () = reading => {}
        }
    }

    async fn speak(&self, mut pen: Pen<'_>, seated: &Seated) -> io::Result<()> {
        loop {
            let next = seated.outbox.wait(|lease| self.floor.stands(lease)).await;
            match next {
                Next::Pong(payload) => {
                    let parts = [IoSlice::new(&payload), IoSlice::new(&[])];
                    pen.frame(PONG, parts, WRITE_WITHIN).await?;
                }
                Next::Frame(frame) => {
                    let opcode = match &frame {
                        Frame::Text { .. } => TEXT,
                        Frame::Packed { .. } => BINARY,
                    };
                    pen.frame(opcode, frame.slices(), WRITE_WITHIN).await?;
                    if seated.outbox.has_room_again() {
                        self.floor.has_room(seated.seat);
                    }
                }
                Next::Close(code, reason) => {
                    let reason = reason.as_bytes();
                    let reason = reason.get(..LONGEST_REASON).unwrap_or(reason);
                    let code = code.to_be_bytes();
                    let parts = [IoSlice::new(&code), IoSlice::new(reason)];
                    return pen.frame(CLOSE, parts, WRITE_WITHIN).await;
                }
            }
        }
    }

    async fn stopped(&self) {
        let requests = u32::try_from(MOST_REQUESTS).unwrap_or(u32::MAX);
        let finished = async {
            let _requests = self.requests.acquire_many(requests).await;
            let _sockets = self.sockets.acquire_many(self.most).await;
        };
        let _in_time = timeout(STOP_WITHIN, finished).await;
    }
}

async fn listen(stream: &TcpStream, mut early: Vec<u8>, seated: &Seated) -> Ending {
    let mut messages = Messages::new(MAX_MESSAGE);
    let mut frames = messages.finished();
    let mut expires: Option<Instant> = None;
    let mut streak = Streak::default();
    loop {
        let mut said = Vec::new();
        let heard = if early.is_empty() {
            read_some(stream, |bytes| understand(&mut messages, &mut said, bytes))
        } else {
            let held = std::mem::take(&mut early);
            Ok(Some(understand(&mut messages, &mut said, &held)))
        };
        let ends = match heard {
            Ok(Some(ends)) => ends,
            Ok(None) => {
                let readable = stream.readable();
                let ready = match expires {
                    Some(expires) => timeout_at(expires, readable).await,
                    None => Ok(readable.await),
                };
                match ready {
                    Ok(Ok(())) => continue,
                    Ok(Err(_lost)) => return (1000, "done"),
                    Err(_late) => return (4408, "message not finished in time"),
                }
            }
            Err(_lost) => return (1000, "done"),
        };
        for said in said {
            match said {
                Said::Text(message) => {
                    if !seated.inbox.push_when_free(message).await {
                        return (1000, "done");
                    }
                }
                Said::Ping(payload) => seated.outbox.pong(payload),
                Said::Pong => {}
                Said::Left => return (1000, ""),
            }
        }
        if let Some(ending) = ends {
            return ending;
        }
        let now = Instant::now();
        if messages.is_between_frames() {
            expires = None;
        } else if expires.is_none() || messages.finished() != frames {
            expires = now.checked_add(FRAME_WITHIN);
        } else if expires.is_some_and(|expires| now >= expires) {
            return (4408, "message not finished in time");
        }
        frames = messages.finished();
        streak.another().await;
    }
}

fn understand(messages: &mut Messages, said: &mut Vec<Said>, mut bytes: &[u8]) -> Option<Ending> {
    if bytes.is_empty() {
        return Some((1000, "done"));
    }
    loop {
        match messages.read(&mut bytes) {
            Ok(Some(Said::Left)) => {
                said.push(Said::Left);
                return None;
            }
            Ok(Some(next)) => said.push(next),
            Ok(None) => return None,
            Err(ending) => return Some(ending),
        }
    }
}

pub struct Limits {
    pub connections: usize,
    pub threads: usize,
}

pub fn serve<F: Floor>(
    listener: &StdListener,
    (floor, jobs): (Arc<F>, SyncSender<Job>),
    limits: &Limits,
    stop: &AtomicBool,
    stopping: impl FnOnce(),
) -> io::Result<()> {
    let listener = listener.try_clone()?;
    listener.set_nonblocking(true)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(limits.threads)
        .thread_name("norn-socket")
        .enable_io()
        .enable_time()
        .build()?;
    let host = Arc::new(Host::new(floor, jobs, limits.connections));
    runtime.block_on(async {
        let listener = TcpListener::from_std(listener)?;
        loop {
            let arrived = listener.accept().await;
            if stop.load(Ordering::Acquire) {
                break;
            }
            let Ok((stream, _from)) = arrived else {
                sleep(ACCEPT_AGAIN).await;
                continue;
            };
            let _nodelay = stream.set_nodelay(true);
            if let Ok(place) = Arc::clone(&host.connections).try_acquire_owned() {
                let _talking = tokio::spawn(Arc::clone(&host).converse(stream, place));
            } else {
                let _told = Wire::opened(stream).pen().turn_away(&busy()).await;
            }
        }
        host.stopping.store(true, Ordering::Release);
        stopping();
        host.stopped().await;
        Ok(())
    })
}
