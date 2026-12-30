use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{Mutex, OwnedMutexGuard};

pub async fn lock_after_wait<T>(slot: Arc<Mutex<T>>) -> (OwnedMutexGuard<T>, Duration) {
    let asked = Instant::now();
    let slot = slot.lock_owned().await;
    (slot, asked.elapsed())
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::sync::Arc;
    use std::task::{Context, Poll, Waker};
    use std::time::Duration;

    use tokio::sync::Mutex;

    use super::lock_after_wait;

    #[hegel::test(crate::hegel_cases(8))]
    fn a_wait_for_a_lock_counts_from_the_first_ask(tc: hegel::TestCase) {
        let held = Duration::from_millis(tc.draw(crate::ints(0, 80)));
        let slot = Arc::new(Mutex::new(()));
        let holder = slot.try_lock().unwrap();
        let mut asked = pin!(lock_after_wait(Arc::clone(&slot)));
        let mut context = Context::from_waker(Waker::noop());
        assert!(asked.as_mut().poll(&mut context).is_pending());
        std::thread::sleep(held);
        drop(holder);
        let Poll::Ready((_slot, waited)) = asked.as_mut().poll(&mut context) else {
            unreachable!("a released lock goes to the first in line");
        };
        assert!(waited >= held, "{waited:?} {held:?}");
    }
}
