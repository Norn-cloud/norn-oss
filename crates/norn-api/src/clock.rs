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
    static HELD: Cell<Option<Held>> = const { Cell::new(None) };
}

#[derive(Debug, Clone, Copy)]
struct Held {
    place: usize,
    at: LogicalTime,
}

pub(crate) struct HeldTime<'a> {
    before: Option<Held>,
    on_this_thread: PhantomData<(&'a ManualClock, *const ())>,
}

impl Drop for HeldTime<'_> {
    fn drop(&mut self) {
        let restored = match (self.before, HELD.get()) {
            (Some(before), Some(current)) if before.place == current.place => Some(Held {
                place: before.place,
                at: before.at.max(current.at),
            }),
            (before, _) => before,
        };
        HELD.set(restored);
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
    pub(crate) fn hold(&self) -> HeldTime<'_> {
        let held = self.held().unwrap_or_else(|| Held {
            place: self.place(),
            at: self.present(),
        });
        HeldTime {
            before: HELD.replace(Some(held)),
            on_this_thread: PhantomData,
        }
    }

    pub(crate) fn not_before(&self, own: LogicalTime) -> LogicalTime {
        self.held()
            .map_or_else(|| self.present().max(own), |held| held.at)
    }

    pub(crate) fn is_held(&self) -> bool {
        self.held().is_some()
    }

    pub(crate) fn raise_held(&self, saved: LogicalTime) {
        if let Some(held) = self.held() {
            let at = held.at.max(saved);
            HELD.set(Some(Held { at, ..held }));
        }
    }

    pub(crate) fn present(&self) -> LogicalTime {
        LogicalTime::from_millis(self.0.load(Ordering::SeqCst))
    }

    fn held(&self) -> Option<Held> {
        HELD.get().filter(|held| held.place == self.place())
    }

    fn place(&self) -> usize {
        std::ptr::from_ref(self).addr()
    }
}

impl Clock for ManualClock {
    fn now(&self) -> LogicalTime {
        self.held().map_or_else(|| self.present(), |held| held.at)
    }
}

impl<T: Clock + ?Sized> Clock for std::sync::Arc<T> {
    fn now(&self) -> LogicalTime {
        (**self).now()
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod laws;
