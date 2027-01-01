use std::io::{self, ErrorKind};
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout};

use crate::socket_io::{Streak, read_some};
use crate::wire::Wire;
use crate::ws_frame::{
    CLOSE, CONTINUED, Ending, FrameReader, Gathering, Head, Letters, PING, PONG, Part, TEXT,
    check_close, unmask,
};

const WRITE_WITHIN: Duration = Duration::from_secs(60);
const CLOSE_WITHIN: Duration = Duration::from_secs(5);
const PROBE_EVERY: Duration = Duration::from_secs(20);
const SILENT_FOR: Duration = Duration::from_secs(90);

#[derive(Debug, PartialEq, Eq)]
pub enum Ends {
    Left(Vec<u8>),
    Broken(Ending),
    Gone,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Passing {
    pub onward: Vec<u8>,
    pub midway: bool,
    pub pong: Option<Vec<u8>>,
    pub ends: Option<Ends>,
}

pub struct Lane {
    frames: FrameReader,
    gathering: Gathering,
    current: Option<Head>,
    fresh: Option<[u8; 4]>,
    letters: Option<Letters>,
    control: Vec<u8>,
    midway: bool,
}

impl Lane {
    #[must_use]
    pub const fn new(masked: bool, longest: usize) -> Self {
        Self {
            frames: FrameReader::new(masked),
            gathering: Gathering::new(longest),
            current: None,
            fresh: None,
            letters: None,
            control: Vec::new(),
            midway: false,
        }
    }

    #[must_use]
    pub fn pass(&mut self, bytes: &[u8]) -> Passing {
        let mut passing = Passing::default();
        if bytes.is_empty() {
            passing.ends = Some(Ends::Gone);
        } else if let Err(ending) = self.read(bytes, &mut passing) {
            passing.ends = Some(Ends::Broken(ending));
        }
        passing.midway = self.midway;
        passing
    }

    fn read(&mut self, mut bytes: &[u8], passing: &mut Passing) -> Result<(), Ending> {
        while let Some(part) = self.frames.read(&mut bytes)? {
            match part {
                Part::Head(head, raw) => {
                    self.gathering.admit(&head)?;
                    if head.opcode < CLOSE {
                        self.begin(&head, &raw, passing)?;
                    }
                    self.current = Some(head);
                }
                Part::Payload { bytes, at, ends } => {
                    let Some(Head {
                        opcode, key, fin, ..
                    }) = self.current
                    else {
                        continue;
                    };
                    if opcode < CLOSE {
                        let mut bytes = bytes.to_vec();
                        unmask(&mut bytes, key.unwrap_or_default(), at);
                        if let Some(letters) = &mut self.letters {
                            letters.take(&bytes, ends && fin)?;
                        }
                        unmask(&mut bytes, self.fresh.unwrap_or_default(), at);
                        passing.onward.extend_from_slice(&bytes);
                        self.midway = !ends;
                        continue;
                    }
                    let from = self.control.len();
                    self.control.extend_from_slice(bytes);
                    if let (Some(key), Some(new)) = (key, self.control.get_mut(from..)) {
                        unmask(new, key, at);
                    }
                    if ends {
                        let control = std::mem::take(&mut self.control);
                        if opcode == PING {
                            passing.pong = Some(control);
                        } else if opcode == CLOSE {
                            check_close(&control)?;
                            passing.ends = Some(Ends::Left(control));
                            return Ok(());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn begin(&mut self, head: &Head, raw: &[u8], passing: &mut Passing) -> Result<(), Ending> {
        if head.opcode != CONTINUED {
            self.letters = (head.opcode == TEXT).then(Letters::default);
        }
        let bare = head
            .size
            .saturating_sub(head.key.map_or(0, |key| key.len()));
        passing
            .onward
            .extend_from_slice(raw.get(..bare).unwrap_or(raw));
        self.midway = true;
        if head.key.is_some() {
            let key = crate::http_server::random_frame_key();
            self.fresh = Some(key.ok_or((1011, "no randomness"))?);
            passing.onward.extend(self.fresh.iter().flatten());
        }
        Ok(())
    }
}

struct Side {
    wire: Wire,
    masks: bool,
    pong: Option<Vec<u8>>,
    probes: bool,
    heard: Instant,
}

impl Side {
    fn new(wire: Wire, masks: bool) -> Self {
        Self {
            wire,
            masks,
            pong: None,
            probes: false,
            heard: Instant::now(),
        }
    }

    async fn say(&mut self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let payload = (payload, self.masks);
        self.wire.pen().whole(opcode, payload, WRITE_WITHIN).await
    }

    async fn settle(&mut self) -> io::Result<()> {
        if !self.wire.is_between_frames() {
            return Ok(());
        }
        if let Some(pong) = self.pong.take() {
            self.say(PONG, &pong).await?;
        }
        if std::mem::take(&mut self.probes) {
            self.say(PING, &[]).await?;
        }
        Ok(())
    }
}

pub struct Links {
    pub browser: TcpStream,
    pub early: Vec<u8>,
    pub cell: Greeted,
}

pub struct Greeted(Wire);

impl Greeted {
    #[must_use]
    pub fn into_stream(self) -> TcpStream {
        self.0.into_stream()
    }
}

pub struct Longest {
    pub question: usize,
    pub answer: usize,
}

pub async fn say_hello(cell: TcpStream, hello: &str) -> io::Result<Greeted> {
    let mut wire = Wire::upgraded(cell);
    let hello = (hello.as_bytes(), true);
    wire.pen().whole(TEXT, hello, WRITE_WITHIN).await?;
    Ok(Greeted(wire))
}

pub async fn relay(links: Links, longest: &Longest) {
    let mut browser = Side::new(Wire::upgraded(links.browser), false);
    let mut cell = Side::new(links.cell.0, true);
    let mut up = Lane::new(true, longest.question);
    let mut down = Lane::new(false, longest.answer);
    let ended = carry((&mut browser, &mut up), (&mut cell, &mut down), links.early).await;
    let (last, told) = match ended {
        Ok((false, Ends::Left(last))) => (last, true),
        Ok((true, Ends::Broken((code, reason)))) => {
            let mut last = code.to_be_bytes().to_vec();
            last.extend_from_slice(reason.as_bytes());
            (last, true)
        }
        Ok((asked, Ends::Gone)) => (Vec::new(), !asked),
        Ok((true, Ends::Left(_)) | (false, Ends::Broken(_))) | Err(_) => (Vec::new(), true),
    };
    if cell.wire.is_between_frames() {
        let _closed = timeout(CLOSE_WITHIN, cell.say(CLOSE, &[])).await;
    }
    if told && browser.wire.is_between_frames() {
        let _closed = timeout(CLOSE_WITHIN, browser.say(CLOSE, &last)).await;
    }
}

async fn carry(
    (browser, up): (&mut Side, &mut Lane),
    (cell, down): (&mut Side, &mut Lane),
    early: Vec<u8>,
) -> io::Result<(bool, Ends)> {
    let mut probe = interval(PROBE_EVERY);
    probe.set_missed_tick_behavior(MissedTickBehavior::Delay);
    probe.reset();
    let mut passing = (!early.is_empty()).then(|| (true, up.pass(&early)));
    drop(early);
    let mut streak = Streak::default();
    loop {
        if let Some((asked, next)) = passing.take() {
            let (from, to) = if asked {
                (&mut *browser, &mut *cell)
            } else {
                (&mut *cell, &mut *browser)
            };
            streak.another().await;
            from.heard = Instant::now();
            if next.pong.is_some() {
                from.pong = next.pong;
            }
            let pen = &mut to.wire.pen();
            pen.forward(&next.onward, next.midway, WRITE_WITHIN).await?;
            if let Some(ends) = next.ends {
                return Ok((asked, ends));
            }
        }
        browser.settle().await?;
        cell.settle().await?;
        passing = tokio::select! {
            _tick = probe.tick() => {
                if browser.heard.elapsed() >= SILENT_FOR || cell.heard.elapsed() >= SILENT_FOR {
                    return Err(ErrorKind::TimedOut.into());
                }
                browser.probes = true;
                None
            }
            ready = browser.wire.stream().readable() => {
                ready?;
                read_some(browser.wire.stream(), |bytes| up.pass(bytes))?.map(|next| (true, next))
            }
            ready = cell.wire.stream().readable() => {
                ready?;
                read_some(cell.wire.stream(), |bytes| down.pass(bytes))?.map(|next| (false, next))
            }
        };
    }
}
