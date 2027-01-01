use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, Ordering};

use norn_kernel::LogicalTime;

pub trait Clock: Send + Sync {
    fn now(&self) -> LogicalTime;
}

#[derive(Debug, Default)]
pub struct ManualClock(AtomicU64);

thread_local! {
    static HELD: Cell<Option<(usize, LogicalTime)>> = const { Cell::new(None) };
}

pub(crate) struct HeldTime {
    before: Option<(usize, LogicalTime)>,
    on_this_thread: PhantomData<*const ()>,
}

impl Drop for HeldTime {
    fn drop(&mut self) {
        HELD.set(self.before);
    }
}

impl ManualClock {
    #[must_use]
    pub const fn at(millis: u64) -> Self {
        Self(AtomicU64::new(millis))
    }

    pub fn set(&self, millis: u64) {
        self.0.store(millis, Ordering::SeqCst);
    }

    pub fn advance_to(&self, millis: u64) {
        self.0.fetch_max(millis, Ordering::SeqCst);
    }

    #[must_use]
    pub(crate) fn hold(&self) -> HeldTime {
        HeldTime {
            before: HELD.replace(Some((self.place(), self.now()))),
            on_this_thread: PhantomData,
        }
    }

    pub(crate) fn held(&self) -> Option<LogicalTime> {
        HELD.get()
            .filter(|(place, _)| *place == self.place())
            .map(|(_, at)| at)
    }

    fn place(&self) -> usize {
        std::ptr::from_ref(self).addr()
    }
}

impl Clock for ManualClock {
    fn now(&self) -> LogicalTime {
        self.held()
            .unwrap_or_else(|| LogicalTime::from_millis(self.0.load(Ordering::SeqCst)))
    }
}

impl<T: Clock + ?Sized> Clock for std::sync::Arc<T> {
    fn now(&self) -> LogicalTime {
        (**self).now()
    }
}
