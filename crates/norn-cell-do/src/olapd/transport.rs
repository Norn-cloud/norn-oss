//! `norn-olapd`'s bounded HTTP/1.1 transport. Every read and write
//! has an absolute deadline, never a per-read timeout a trickling peer could
//! renew forever: the head must arrive within [`HEAD_DEADLINE`] of the
//! accept and within [`MAX_HEAD_BYTES`], read no further than that budget;
//! a body earns its time by the bytes that arrived ([`TRANSFER_GRACE`] plus
//! those at [`MIN_READ_BYTES_PER_SEC`]), never by the length it declares;
//! an answer gets [`write_budget`] for its length. A body's buffer grows
//! only as its bytes arrive and never past its declared length.

use std::io::{BufReader, Read as _};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use norn_cell::analytics::EngineRefusal;

use super::refusal;
#[cfg(any(test, doc))]
use crate::http_head::MAX_HEAD_BYTES;

/// Longest accepted body (a sync batch), in bytes.
pub(super) const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
/// the whole request head must arrive within this of the accept,
/// however slowly its bytes trickle in.
pub(super) const HEAD_DEADLINE: Duration = Duration::from_secs(10);
/// the time any transfer is granted besides its bytes.
const TRANSFER_GRACE: Duration = Duration::from_secs(10);
/// the slowest rate a body may arrive at: by the time it has sent
/// `n` bytes, it has had [`TRANSFER_GRACE`] plus `n` at this rate.
const MIN_READ_BYTES_PER_SEC: u64 = 1024 * 1024;
/// the slowest rate an answer may be taken at, once the call was
/// admitted: low enough for a slow legitimate download (20 MiB over 4 Mbit/s).
const MIN_WRITE_BYTES_PER_SEC: u64 = 128 * 1024;
/// The most a body is read in one step, and the least its buffer grows by.
const BODY_STEP: usize = 64 * 1024;
/// The longest any one read or write may wait for the peer.
const IDLE: Duration = Duration::from_secs(30);
/// What is read and discarded after an early refusal, so closing with the
/// refused body unread does not reset the connection before the answer.
const MAX_DRAIN_BYTES: u64 = 64 * 1024;
/// How long that discarding may take.
const DRAIN_DEADLINE: Duration = Duration::from_secs(2);

/// A request's head: everything before its body.
pub(super) struct Head {
    pub(super) method: String,
    pub(super) path: String,
    pub(super) authorization: Option<String>,
    pub(super) length: usize,
}

/// A request as received: its method, path and whole body.
pub(super) struct Request {
    pub(super) method: String,
    pub(super) path: String,
    pub(super) body: Vec<u8>,
}

/// a connection whose every read and write must finish by one
/// absolute deadline. Each read or write waits at most what is left of it
/// (and at most [`IDLE`]), so a peer trickling one byte at a time cannot
/// hold a worker past the deadline, as it could a per-read timeout.
pub(super) struct Deadlined<'a> {
    stream: &'a TcpStream,
    deadline: Instant,
}

impl<'a> Deadlined<'a> {
    pub(super) fn new(stream: &'a TcpStream, budget: Duration) -> std::io::Result<Self> {
        Ok(Self {
            stream,
            deadline: deadline_in(budget)?,
        })
    }

    /// Grant the transfers from now on `budget` more, from now.
    fn renew(&mut self, budget: Duration) -> std::io::Result<()> {
        self.deadline = deadline_in(budget)?;
        Ok(())
    }

    /// What one read or write may still wait: the rest of the deadline,
    /// at most [`IDLE`]; none once the deadline has passed.
    fn left(&self) -> std::io::Result<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the connection's deadline passed",
            ));
        }
        Ok(left.min(IDLE))
    }
}

impl std::io::Read for Deadlined<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.stream.set_read_timeout(Some(self.left()?))?;
        let mut stream = self.stream;
        stream.read(buf)
    }
}

impl std::io::Write for Deadlined<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.stream.set_write_timeout(Some(self.left()?))?;
        let mut stream = self.stream;
        stream.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let mut stream = self.stream;
        stream.flush()
    }
}

fn deadline_in(budget: Duration) -> std::io::Result<Instant> {
    Instant::now().checked_add(budget).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the host clock cannot bound this transfer",
        )
    })
}

/// What sending an answer of `bytes` is granted: [`TRANSFER_GRACE`] plus
/// its length at [`MIN_WRITE_BYTES_PER_SEC`].
pub(super) fn write_budget(bytes: impl TryInto<u64>) -> Duration {
    budget(TRANSFER_GRACE, bytes, MIN_WRITE_BYTES_PER_SEC)
}

/// `grace` plus `bytes` at `rate` bytes a second.
fn budget(grace: Duration, bytes: impl TryInto<u64>, rate: u64) -> Duration {
    let bytes = bytes.try_into().unwrap_or(u64::MAX);
    let millis = u128::from(bytes)
        .saturating_mul(1000)
        .checked_div(u128::from(rate))
        .unwrap_or(u128::MAX);
    grace.saturating_add(Duration::from_millis(
        u64::try_from(millis).unwrap_or(u64::MAX),
    ))
}

/// After an early refusal, stop sending and read (and drop) a bounded
/// remainder of what the peer sent, within [`DRAIN_DEADLINE`], so the
/// close does not reset the connection before the peer reads the answer.
pub(super) fn drain(reader: &mut BufReader<Deadlined<'_>>) {
    let _stopped = reader.get_ref().stream.shutdown(std::net::Shutdown::Write);
    if reader.get_mut().renew(DRAIN_DEADLINE).is_ok() {
        let _drained = std::io::copy(&mut reader.take(MAX_DRAIN_BYTES), &mut std::io::sink());
    }
}

/// read a request's head within [`HEAD_DEADLINE`] of the accept,
/// never reading past [`MAX_HEAD_BYTES`]: each line may take only what is
/// left of the head's budget, so an over-long line is cut off as it arrives.
pub(super) fn read_head(
    reader: &mut BufReader<Deadlined<'_>>,
) -> Result<Head, (u16, EngineRefusal)> {
    let invalid = |detail: String| (400, refusal("analytics.invalid", &detail));
    let raw = crate::http_head::read_head(
        reader,
        |_| Ok(()),
        invalid,
        "the request head is missing or too long",
        true,
    )?;
    let path = raw.target.split('?').next().unwrap_or_default().to_owned();
    Ok(Head {
        method: raw.method,
        path,
        authorization: raw.authorization,
        length: raw.length,
    })
}

/// read the body `head` declares (at most [`MAX_BODY_BYTES`],
/// checked by the caller). The body earns its time as it arrives: by the
/// time `n` bytes came, it has had [`TRANSFER_GRACE`] plus `n` at
/// [`MIN_READ_BYTES_PER_SEC`], so a peer declaring a large body and
/// trickling it is cut off near the grace, not after the time its declared
/// length would earn. The buffer grows in steps, doubling at most and never
/// past the declared length, so a declared length alone allocates nothing.
pub(super) fn read_body(
    reader: &mut BufReader<Deadlined<'_>>,
    head: Head,
) -> Result<Request, (u16, EngineRefusal)> {
    read_body_within(reader, head, TRANSFER_GRACE)
}

fn read_body_within(
    reader: &mut BufReader<Deadlined<'_>>,
    head: Head,
    grace: Duration,
) -> Result<Request, (u16, EngineRefusal)> {
    let short = |detail: String| {
        (
            400,
            refusal(
                "analytics.invalid",
                &format!("the body is shorter than content-length: {detail}"),
            ),
        )
    };
    let started = Instant::now();
    let mut body = Vec::new();
    while body.len() < head.length {
        let earned = budget(grace, body.len(), MIN_READ_BYTES_PER_SEC);
        reader.get_mut().deadline = started
            .checked_add(earned)
            .ok_or_else(|| short("the host clock cannot bound this body".to_owned()))?;
        if body.len() == body.capacity() {
            let grown = body.len().saturating_mul(2).max(BODY_STEP).min(head.length);
            body.reserve_exact(grown.saturating_sub(body.len()));
        }
        let step = body
            .capacity()
            .saturating_sub(body.len())
            .min(head.length.saturating_sub(body.len()))
            .min(BODY_STEP);
        let read = reader
            .by_ref()
            .take(u64::try_from(step).unwrap_or(u64::MAX))
            .read_to_end(&mut body)
            .map_err(|e| short(e.to_string()))?;
        if read == 0 {
            break;
        }
    }
    if body.len() != head.length {
        return Err(short(format!("{} of {} bytes", body.len(), head.length)));
    }
    Ok(Request {
        method: head.method,
        path: head.path,
        body,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::net::TcpListener;

    use super::*;

    /// A connected (client, server) pair on loopback.
    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        (client, server)
    }

    fn detail(refused: Result<impl Sized, (u16, EngineRefusal)>) -> String {
        match refused {
            Ok(_) => panic!("the transport accepted what it must refuse"),
            Err((status, refused)) => format!("{status} {}", refused.detail),
        }
    }

    #[test]
    fn an_over_long_head_is_refused_as_it_arrives() {
        crate::property::assert_hegel(5, |case| {
            let extra = usize::from(case.draw(norn_testkit::hegel::generators::integers::<u16>()));
            let (mut client, server) = pair();
            let sender = std::thread::spawn(move || {
                let _sent =
                    client.write_all(&vec![
                        b'a';
                        MAX_HEAD_BYTES.saturating_add(1).saturating_add(extra)
                    ]);
                client
            });
            let mut reader =
                BufReader::new(Deadlined::new(&server, Duration::from_secs(5)).unwrap());
            let refused = detail(read_head(&mut reader));
            assert_eq!(refused, "400 the request head is missing or too long");
            drop(sender.join().unwrap());
        });
    }

    #[test]
    fn body_matches_the_declared_prefix_or_refuses_short_reads() {
        crate::property::assert_hegel(8, |case| {
            let payload = format!(
                "command-{}",
                case.draw(norn_testkit::hegel::generators::integers::<u32>())
            );
            let length = case.draw(
                norn_testkit::hegel::generators::integers::<usize>()
                    .min_value(1)
                    .max_value(payload.len().saturating_add(2)),
            );
            let (mut client, server) = pair();
            write!(client,"POST /v1/frontier HTTP/1.1\r\nAuthorization: Bearer k\r\ncontent-length: {length}\r\n\r\n{payload}").unwrap();
            drop(client);
            let mut reader =
                BufReader::new(Deadlined::new(&server, Duration::from_secs(5)).unwrap());
            let head = read_head(&mut reader).unwrap();
            assert_eq!(head.authorization.as_deref(), Some("Bearer k"));
            let result = read_body(&mut reader, head);
            if let Some(prefix) = payload.as_bytes().get(..length) {
                let request = result.unwrap();
                assert_eq!(
                    (request.method.as_str(), request.path.as_str()),
                    ("POST", "/v1/frontier")
                );
                assert_eq!(request.body, prefix);
            } else {
                assert!(detail(result).contains(&format!("{} of {length} bytes", payload.len())));
            }
        });
    }
}
