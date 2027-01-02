pub use crate::ws_frame_core::{Head, Written, write_head};
use crate::ws_frame_core::{HeadRead, gathered, read_head};

pub const TEXT: u8 = 0x1;
pub const BINARY: u8 = 0x2;
pub const CLOSE: u8 = 0x8;
pub const PING: u8 = 0x9;
pub const PONG: u8 = 0xA;

pub(crate) const CONTINUED: u8 = 0x0;
const MASKED: u8 = 0x80;
const LONGEST_HEAD: usize = 14;

pub type Ending = (u16, &'static str);

const BROKEN_FRAME: Ending = (1002, "protocol error");
const NOT_TEXT: Ending = (1007, "not UTF-8 text");

#[derive(Debug, PartialEq, Eq)]
pub enum Part<'a> {
    Head(Head, [u8; LONGEST_HEAD]),
    Payload {
        bytes: &'a [u8],
        at: u64,
        ends: bool,
    },
}

pub struct FrameReader {
    masked: bool,
    filled: u8,
    bytes: [u8; LONGEST_HEAD],
    current: Option<(u64, u64)>,
}

impl FrameReader {
    #[must_use]
    pub const fn new(masked: bool) -> Self {
        Self {
            masked,
            filled: 0,
            bytes: [0; LONGEST_HEAD],
            current: None,
        }
    }

    #[must_use]
    pub const fn is_between_frames(&self) -> bool {
        self.filled == 0 && self.current.is_none()
    }

    pub fn read<'a>(&mut self, input: &mut &'a [u8]) -> Result<Option<Part<'a>>, Ending> {
        if let Some((at, length)) = self.current {
            return Ok(self.payload(input, at, length));
        }
        loop {
            let filled = usize::from(self.filled);
            let held = self.bytes.get(..filled).ok_or(BROKEN_FRAME)?;
            match read_head(held, self.masked) {
                HeadRead::Refused => return Err(BROKEN_FRAME),
                HeadRead::Head(head) => {
                    self.filled = 0;
                    self.current = Some((0, head.length));
                    return Ok(Some(Part::Head(head, self.bytes)));
                }
                HeadRead::Need(size) => {
                    let wanted = size.saturating_sub(filled).min(input.len());
                    if wanted == 0 {
                        return Ok(None);
                    }
                    let (now, later) = input.split_at(wanted);
                    let end = filled.saturating_add(wanted);
                    let place = self.bytes.get_mut(filled..end).ok_or(BROKEN_FRAME)?;
                    place.copy_from_slice(now);
                    self.filled = u8::try_from(end).map_err(|_err| BROKEN_FRAME)?;
                    *input = later;
                }
            }
        }
    }

    fn payload<'a>(&mut self, input: &mut &'a [u8], at: u64, length: u64) -> Option<Part<'a>> {
        let left = length.saturating_sub(at);
        if left > 0 && input.is_empty() {
            return None;
        }
        let size = usize::try_from(left).map_or(input.len(), |left| left.min(input.len()));
        let (bytes, later) = input.split_at(size);
        *input = later;
        let now = at.saturating_add(u64::try_from(size).unwrap_or(u64::MAX));
        let ends = now >= length;
        self.current = (!ends).then_some((now, length));
        Some(Part::Payload { bytes, at, ends })
    }
}

pub fn unmask(payload: &mut [u8], key: [u8; 4], at: u64) {
    let turns = usize::try_from(at % 4).unwrap_or(0);
    for (byte, key) in payload.iter_mut().zip(key.iter().cycle().skip(turns)) {
        *byte ^= key;
    }
}

#[must_use]
pub fn whole_frame(opcode: u8, payload: &[u8], masks: bool) -> Option<Vec<u8>> {
    let head = write_head(true, opcode, u64::try_from(payload.len()).ok()?)?;
    let mut frame = Vec::with_capacity(LONGEST_HEAD.saturating_add(payload.len()));
    frame.extend_from_slice(head.bytes());
    if masks {
        let key = crate::http_server::random_frame_key()?;
        *frame.get_mut(1)? |= MASKED;
        frame.extend_from_slice(&key);
        let from = frame.len();
        frame.extend_from_slice(payload);
        unmask(frame.get_mut(from..)?, key, 0);
    } else {
        frame.extend_from_slice(payload);
    }
    Some(frame)
}

pub fn check_close(payload: &[u8]) -> Result<(), Ending> {
    let Some((code, reason)) = payload.split_first_chunk() else {
        return if payload.is_empty() {
            Ok(())
        } else {
            Err(BROKEN_FRAME)
        };
    };
    if !matches!(u16::from_be_bytes(*code), 1000..=1003 | 1007..=1014 | 3000..=4999) {
        return Err(BROKEN_FRAME);
    }
    std::str::from_utf8(reason).map_or(Err(NOT_TEXT), |_reason| Ok(()))
}

#[derive(Debug, Default)]
pub struct Letters {
    cut: Vec<u8>,
}

impl Letters {
    pub fn take(&mut self, mut bytes: &[u8], ends: bool) -> Result<(), Ending> {
        while let Some((next, later)) = bytes.split_first().filter(|_| !self.cut.is_empty()) {
            self.cut.push(*next);
            bytes = later;
            match std::str::from_utf8(&self.cut) {
                Ok(_letter) => self.cut.clear(),
                Err(error) if error.error_len().is_some() => return Err(NOT_TEXT),
                Err(_more) => {}
            }
        }
        if let Err(error) = std::str::from_utf8(bytes) {
            if error.error_len().is_some() {
                return Err(NOT_TEXT);
            }
            let cut = bytes.get(error.valid_up_to()..).unwrap_or(bytes);
            self.cut.extend_from_slice(cut);
        }
        if ends && !self.cut.is_empty() {
            return Err(NOT_TEXT);
        }
        Ok(())
    }
}

pub struct Gathering {
    limit: usize,
    held: Option<usize>,
}

impl Gathering {
    #[must_use]
    pub const fn new(limit: usize) -> Self {
        Self { limit, held: None }
    }

    pub fn admit(&mut self, head: &Head) -> Result<usize, Ending> {
        if head.opcode >= CLOSE {
            return Ok(0);
        }
        let held = match (self.held, head.opcode) {
            (None, CONTINUED) => return Err((1002, "unexpected continuation frame")),
            (Some(held), CONTINUED) => held,
            (Some(_), _) => return Err((1002, "unexpected text frame")),
            (None, _) => 0,
        };
        let total = gathered(held, head.length, self.limit).ok_or((1009, "message too large"))?;
        self.held = (!head.fin).then_some(total);
        Ok(total)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Said {
    Text(String),
    Ping(Vec<u8>),
    Pong,
    Left,
}

pub struct Messages {
    frames: FrameReader,
    gathering: Gathering,
    current: Option<Head>,
    message: Vec<u8>,
    control: Vec<u8>,
    finished: u64,
}

impl Messages {
    #[must_use]
    pub const fn new(longest: usize) -> Self {
        Self {
            frames: FrameReader::new(true),
            gathering: Gathering::new(longest),
            current: None,
            message: Vec::new(),
            control: Vec::new(),
            finished: 0,
        }
    }

    #[must_use]
    pub const fn finished(&self) -> u64 {
        self.finished
    }

    #[must_use]
    pub const fn is_between_frames(&self) -> bool {
        self.frames.is_between_frames()
    }

    pub fn read(&mut self, input: &mut &[u8]) -> Result<Option<Said>, Ending> {
        while let Some(part) = self.frames.read(input)? {
            match part {
                Part::Head(head, _) => {
                    if head.opcode == BINARY {
                        return Err((1003, "text frames only"));
                    }
                    self.gathering.admit(&head)?;
                    self.current = Some(head);
                }
                Part::Payload { bytes, at, ends } => {
                    let Some(head) = self.current else {
                        return Err(BROKEN_FRAME);
                    };
                    self.take(&head, bytes, at);
                    if ends && let Some(said) = self.finish(&head)? {
                        return Ok(Some(said));
                    }
                }
            }
        }
        Ok(None)
    }

    fn take(&mut self, head: &Head, bytes: &[u8], at: u64) {
        let held = if head.opcode >= CLOSE {
            &mut self.control
        } else {
            &mut self.message
        };
        let from = held.len();
        held.extend_from_slice(bytes);
        if let (Some(key), Some(new)) = (head.key, held.get_mut(from..)) {
            unmask(new, key, at);
        }
    }

    fn finish(&mut self, head: &Head) -> Result<Option<Said>, Ending> {
        self.current = None;
        self.finished = self.finished.wrapping_add(1);
        Ok(match head.opcode {
            CLOSE => {
                check_close(&self.control)?;
                Some(Said::Left)
            }
            PING => Some(Said::Ping(std::mem::take(&mut self.control))),
            PONG => {
                self.control = Vec::new();
                Some(Said::Pong)
            }
            _ if !head.fin => None,
            _ => {
                let message = String::from_utf8(std::mem::take(&mut self.message));
                Some(Said::Text(message.map_err(|_err| (1007, "not JSON"))?))
            }
        })
    }
}
