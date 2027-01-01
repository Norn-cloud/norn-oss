use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

#[derive(Debug, Default)]
struct State {
    taken: bool,
    waiting: bool,
}

const INSTALLED_SET_BYTES: usize = 10 << 20;

#[derive(Debug)]
pub struct ChangeLock {
    state: Mutex<State>,
    freed: Condvar,
    set_bytes: usize,
}

impl Default for ChangeLock {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            freed: Condvar::default(),
            set_bytes: INSTALLED_SET_BYTES,
        }
    }
}

#[derive(Debug)]
#[must_use]
pub struct Turn<'a>(&'a ChangeLock);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.state().taken = false;
        self.0.freed.notify_all();
    }
}

impl Turn<'_> {
    pub(crate) const fn set_bytes(&self) -> usize {
        self.0.set_bytes
    }
}

impl ChangeLock {
    #[cfg(test)]
    pub(crate) fn at_most(set_bytes: usize) -> Self {
        Self {
            set_bytes,
            ..Self::default()
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self, state: &mut State) -> Option<Turn<'_>> {
        if state.taken {
            return None;
        }
        state.taken = true;
        Some(Turn(self))
    }

    pub(crate) fn at_once(&self) -> Option<Turn<'_>> {
        self.take(&mut self.state())
    }

    pub(crate) fn within(&self, limit: Duration) -> Option<Turn<'_>> {
        let mut state = self.state();
        if state.taken {
            if state.waiting {
                return None;
            }
            state.waiting = true;
            state = self
                .freed
                .wait_timeout_while(state, limit, |state| state.taken)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            state.waiting = false;
        }
        self.take(&mut state)
    }

    pub(crate) fn whenever_free(&self) -> Turn<'_> {
        let mut state = self
            .freed
            .wait_while(self.state(), |state| state.taken)
            .unwrap_or_else(PoisonError::into_inner);
        state.taken = true;
        Turn(self)
    }

    #[cfg(test)]
    pub(crate) fn someone_waits(&self) -> bool {
        self.state().waiting
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::ChangeLock;
    use hegel::generators as gs;
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    const LONG: Duration = Duration::from_mins(1);
    const SOON: Duration = Duration::from_secs(20);

    fn until(done: impl Fn() -> bool) -> bool {
        let started = Instant::now();
        while !done() && started.elapsed() < SOON {
            std::thread::sleep(Duration::from_millis(1));
        }
        done()
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Way {
        AtOnce,
        Within,
        WheneverFree,
    }

    #[hegel::test(crate::hegel_cases(48))]
    fn turns_never_overlap_and_every_request_ends(tc: hegel::TestCase) {
        let ways = vec![Way::AtOnce, Way::Within, Way::WheneverFree];
        let asked = tc.draw(gs::vecs(gs::sampled_from(ways)).min_size(2).max_size(6));
        let lock = ChangeLock::default();
        let [inside, overlaps] = [const { AtomicUsize::new(0) }; 2];
        let taken: Vec<bool> = std::thread::scope(|threads| {
            let (lock, inside, overlaps) = (&lock, &inside, &overlaps);
            let mut running = Vec::new();
            for way in &asked {
                running.push(threads.spawn(move || {
                    let turn = match way {
                        Way::AtOnce => lock.at_once(),
                        Way::Within => lock.within(LONG),
                        Way::WheneverFree => Some(lock.whenever_free()),
                    };
                    if turn.is_some() {
                        let others = inside.fetch_add(1, Ordering::AcqRel);
                        overlaps.fetch_add(others, Ordering::AcqRel);
                        std::thread::sleep(Duration::from_millis(1));
                        inside.fetch_sub(1, Ordering::AcqRel);
                    }
                    turn.is_some()
                }));
            }
            running
                .into_iter()
                .map(|request| request.join().unwrap())
                .collect()
        });
        assert_eq!(overlaps.into_inner(), 0, "{asked:?}");
        for (way, taken) in asked.iter().zip(&taken) {
            assert!(*taken || *way != Way::WheneverFree, "{asked:?}");
        }
        assert!(taken.contains(&true), "{asked:?}");
        assert!(lock.at_once().is_some());
    }

    #[hegel::test(crate::hegel_cases(16))]
    fn one_request_waits_and_a_further_one_is_told_at_once(tc: hegel::TestCase) {
        let further = tc.draw(crate::ints(1_u8, 4));
        let lock = ChangeLock::default();
        std::thread::scope(|threads| {
            let turn = lock.at_once().unwrap();
            let waiting = threads.spawn(|| lock.within(LONG).is_some());
            assert!(until(|| lock.someone_waits()));
            for _ in 0..further {
                let started = Instant::now();
                assert!(lock.within(LONG).is_none());
                assert!(started.elapsed() < SOON);
                assert!(lock.at_once().is_none());
                assert!(lock.someone_waits());
            }
            drop(turn);
            assert!(waiting.join().unwrap());
        });
        assert!(!lock.someone_waits());
        assert!(lock.at_once().is_some());
    }

    #[hegel::test(crate::hegel_cases(16))]
    fn a_wait_ends_with_its_time_and_frees_the_place(tc: hegel::TestCase) {
        let lock = ChangeLock::default();
        let turn = lock.at_once().unwrap();
        for _ in 0..tc.draw(crate::ints(1_u8, 4)) {
            let limit = Duration::from_millis(tc.draw(crate::ints(0_u64, 12)));
            let started = Instant::now();
            assert!(lock.within(limit).is_none());
            assert!(started.elapsed() >= limit);
            assert!(!lock.someone_waits());
        }
        drop(turn);
        assert!(lock.within(Duration::ZERO).is_some());
    }

    #[hegel::test(crate::hegel_cases(8))]
    fn a_check_that_panics_frees_its_turn(tc: hegel::TestCase) {
        let waited_for = tc.draw(gs::booleans());
        let lock = ChangeLock::default();
        std::thread::scope(|threads| {
            let turn = lock.at_once().unwrap();
            let waiting = if waited_for {
                Some(threads.spawn(|| lock.within(LONG).is_some()))
            } else {
                None
            };
            assert!(!waited_for || until(|| lock.someone_waits()));
            let outcome: Result<(), _> = catch_unwind(AssertUnwindSafe(|| {
                let _turn = turn;
                resume_unwind(Box::new("the check panicked"))
            }));
            assert!(outcome.is_err());
            if let Some(waiting) = waiting {
                assert!(waiting.join().unwrap());
            }
        });
        assert!(!lock.someone_waits());
        assert!(lock.at_once().is_some());
    }
}
