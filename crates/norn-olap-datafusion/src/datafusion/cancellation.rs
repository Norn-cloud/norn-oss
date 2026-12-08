use std::cell::RefCell;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;

use futures::task::AtomicWaker;

use super::{Outcome, refusal};

thread_local! {
    static ACTIVE: RefCell<Option<Cancellation>> = const { RefCell::new(None) };
}

#[derive(Debug, Default)]
struct Signal {
    cancelled: AtomicBool,
    waker: AtomicWaker,
}

/// One analytical call's cooperative cancellation signal.
#[derive(Debug, Default, Clone)]
pub struct Cancellation(Arc<Signal>);

impl Cancellation {
    /// Cancel the call and wake its in-progress scan or transfer.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
        self.0.waker.wake();
    }

    fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    /// Resolve when the analytical call is cancelled. Only the currently
    /// active scan or transfer should wait on this future.
    pub async fn cancelled(&self) {
        std::future::poll_fn(|cx| {
            self.0.waker.register(cx.waker());
            if self.is_cancelled() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }

    /// Run a synchronous analytical call with this cancellation signal.
    pub fn run<T>(&self, call: impl FnOnce() -> T) -> T {
        struct Restore(Option<Cancellation>);
        impl Drop for Restore {
            fn drop(&mut self) {
                ACTIVE.set(self.0.take());
            }
        }
        let _restore = Restore(ACTIVE.replace(Some(self.clone())));
        call()
    }
}

fn cancelled() -> norn_cell::analytics::EngineRefusal {
    refusal("analytics.busy", "the analytical call was cancelled")
}

pub(super) fn check() -> Outcome<()> {
    if ACTIVE.with_borrow(|active| active.as_ref().is_some_and(Cancellation::is_cancelled)) {
        return Err(cancelled());
    }
    Ok(())
}

pub(super) fn interruptible<T>(
    work: impl Future<Output = Outcome<T>>,
) -> impl Future<Output = Outcome<T>> {
    let active = ACTIVE.with_borrow(Clone::clone);
    async move {
        if let Some(active) = active {
            futures::pin_mut!(work);
            let cancelled_signal = active.cancelled();
            futures::pin_mut!(cancelled_signal);
            match futures::future::select(cancelled_signal, work).await {
                futures::future::Either::Left(_) => Err(cancelled()),
                futures::future::Either::Right((outcome, _)) => outcome,
            }
        } else {
            work.await
        }
    }
}
