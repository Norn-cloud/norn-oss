use std::cell::RefCell;
use std::io::{self, ErrorKind, IoSlice};
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::task::yield_now;
use tokio::time::{Instant, timeout_at};

const READ_BYTES: usize = 16 * 1_024;
const READS_TOGETHER: u8 = 8;
const SLOWEST_BYTES_PER_MS: usize = 32;

#[derive(Default)]
pub(crate) struct Streak(u8);

impl Streak {
    pub(crate) async fn another(&mut self) {
        self.0 = self.0.saturating_add(1);
        if self.0 >= READS_TOGETHER {
            self.0 = 0;
            yield_now().await;
        }
    }
}

fn time_to_write(length: usize, pause: Duration) -> Duration {
    if pause.is_zero() {
        return pause;
    }
    let slowest = u64::try_from(length.div_ceil(SLOWEST_BYTES_PER_MS)).unwrap_or(u64::MAX);
    pause.saturating_add(Duration::from_millis(slowest))
}

thread_local! {
    static BUFFER: RefCell<Box<[u8]>> = RefCell::new(vec![0; READ_BYTES].into_boxed_slice());
}

pub(crate) fn read_some<T>(
    stream: &TcpStream,
    take: impl FnOnce(&[u8]) -> T,
) -> io::Result<Option<T>> {
    BUFFER.with_borrow_mut(|buffer| match stream.try_read(buffer) {
        Ok(size) => Ok(buffer.get(..size).map(take)),
        Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
            Ok(None)
        }
        Err(error) => Err(error),
    })
}

pub(crate) async fn write_all(
    stream: &TcpStream,
    mut parts: &mut [IoSlice<'_>],
    pause: Duration,
) -> io::Result<()> {
    let length = parts.iter().map(|part| part.len()).sum();
    let now = Instant::now();
    let expires = now.checked_add(time_to_write(length, pause)).unwrap_or(now);
    IoSlice::advance_slices(&mut parts, 0);
    while !parts.is_empty() {
        match stream.try_write_vectored(parts) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(written) => IoSlice::advance_slices(&mut parts, written),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                if Instant::now() >= expires {
                    return Err(ErrorKind::TimedOut.into());
                }
                timeout_at(expires, stream.writable()).await??;
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
