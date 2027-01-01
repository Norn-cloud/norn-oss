use std::cell::RefCell;
use std::io::{self, ErrorKind, IoSlice};
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::time::timeout;

const READ_BYTES: usize = 16 * 1_024;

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
    IoSlice::advance_slices(&mut parts, 0);
    while !parts.is_empty() {
        match stream.try_write_vectored(parts) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(written) => IoSlice::advance_slices(&mut parts, written),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                timeout(pause, stream.writable()).await??;
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
