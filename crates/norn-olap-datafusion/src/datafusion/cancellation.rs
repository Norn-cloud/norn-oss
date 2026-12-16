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

#[doc = " One analytical call's cooperative cancellation signal."]
#[derive(Debug, Default, Clone)]
pub struct Cancellation(Arc<Signal>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
        self.0.waker.wake();
    }

    fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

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
        let Some(active) = active else {
            return work.await;
        };
        futures::pin_mut!(work);
        let signal = active.cancelled();
        futures::pin_mut!(signal);
        match futures::future::select(signal, work).await {
            futures::future::Either::Left(_) => Err(cancelled()),
            futures::future::Either::Right((outcome, _)) => outcome,
        }
    }
}
