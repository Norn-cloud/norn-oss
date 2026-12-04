//! Scoped instrumentation for synchronous action execution.

use std::{cell::RefCell, sync::Arc};

use norn_kernel::DecisionObserver;

type Observer = Arc<dyn DecisionObserver + Send>;

thread_local! {
    static ACTIVE: RefCell<Option<Observer>> = const { RefCell::new(None) };
}

struct Guard(Option<Observer>);

impl Drop for Guard {
    fn drop(&mut self) {
        ACTIVE.with(|active| {
            let _previous = active.replace(self.0.take());
        });
    }
}

/// Install an observer for the duration of a synchronous, isolated action.
pub fn with_observer<T>(observer: Observer, run: impl FnOnce() -> T) -> T {
    let _guard = Guard(ACTIVE.with(|active| active.replace(Some(observer))));
    run()
}

/// Get this action's observer, if the caller requested instrumentation.
#[must_use]
pub fn current() -> Option<Observer> {
    ACTIVE.with(|active| active.borrow().as_ref().map(Arc::clone))
}
