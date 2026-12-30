use std::sync::{Arc, MutexGuard, PoisonError};

use tokio::sync::Notify;

use super::{LATE_MS, RETRY_FIRST_MS, RETRY_MAX_MS};

#[derive(Debug, Default)]
struct State {
    due: Option<i64>,
    open: usize,
    losses: u64,
    settled: u64,
    wakes: usize,
    looks: u32,
    pause_until: i64,
    hold_until: i64,
}

#[derive(Debug, Default)]
pub(super) struct Known {
    state: std::sync::Mutex<State>,
    changed: Notify,
}

impl Known {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) async fn changed(&self) {
        self.changed.notified().await;
    }

    pub(super) fn set_due(&self, due: Option<i64>) {
        self.state().due = due;
        self.changed.notify_one();
    }

    pub(super) fn waking(&self) -> bool {
        self.state().wakes > 0
    }

    pub(super) fn lost(&self) -> bool {
        let state = self.state();
        state.losses > state.settled
    }

    pub(super) fn next_look(&self, now: i64) -> Option<i64> {
        let state = self.state();
        if state.wakes > 0 {
            return None;
        }
        let at = if state.losses > state.settled {
            now
        } else {
            state.due?.saturating_add(LATE_MS)
        };
        Some(at.max(state.pause_until))
    }

    pub(super) fn pause_after_look(&self, now: i64) {
        let mut state = self.state();
        let pause = RETRY_FIRST_MS
            .saturating_mul(2_i64.saturating_pow(state.looks.min(16)))
            .min(RETRY_MAX_MS);
        state.looks = state.looks.saturating_add(1);
        state.pause_until = now.saturating_add(pause);
    }

    pub(super) fn claimed(&self) -> u64 {
        let mut state = self.state();
        state.looks = 0;
        state.pause_until = 0;
        state.hold_until = 0;
        state.losses
    }

    #[cfg(test)]
    pub(super) fn paused_until(&self) -> i64 {
        self.state().pause_until
    }

    pub(super) fn hold(&self, until: i64) {
        let mut state = self.state();
        state.hold_until = until;
        state.pause_until = state.pause_until.max(until);
    }

    pub(super) fn release(&self) {
        self.state().hold_until = 0;
    }

    pub(super) fn not_before(&self, at: i64, now: i64) -> i64 {
        let held = self.state().hold_until;
        if held > now { at.max(held) } else { at }
    }

    pub(super) fn wake_from_sleep(&self, now: i64) -> Option<i64> {
        let state = self.state();
        let soon = now.saturating_add(RETRY_FIRST_MS).max(state.pause_until);
        let unknown = state.open > 0 || state.losses > state.settled;
        match state.due {
            Some(due) if due <= now => Some(soon),
            Some(due) => unknown.then_some(due.min(soon)),
            None => unknown.then_some(soon),
        }
    }
}

#[must_use]
pub(super) struct Step {
    known: Arc<Known>,
    seen: u64,
    lost: bool,
}

impl Step {
    pub(super) fn begin(known: &Arc<Known>) -> Self {
        let mut state = known.state();
        state.open = state.open.saturating_add(1);
        Self {
            known: Arc::clone(known),
            seen: state.losses,
            lost: true,
        }
    }

    pub(super) fn done(mut self) {
        self.lost = false;
    }

    pub(super) fn settled(self) {
        let seen = self.seen;
        self.settled_as_of(seen);
    }

    pub(super) fn settled_as_of(mut self, seen: u64) {
        {
            let mut state = self.known.state();
            state.settled = state.settled.max(seen);
        }
        self.lost = false;
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        let mut state = self.known.state();
        state.open = state.open.saturating_sub(1);
        if self.lost {
            state.losses = state.losses.saturating_add(1);
            self.known.changed.notify_one();
        }
    }
}

#[derive(Debug)]
#[must_use]
pub(crate) struct Wake {
    known: Arc<Known>,
    lost: bool,
}

impl Wake {
    pub(super) fn enter(known: &Arc<Known>) -> Self {
        let mut state = known.state();
        state.wakes = state.wakes.saturating_add(1);
        Self {
            known: Arc::clone(known),
            lost: true,
        }
    }

    pub(super) fn done(mut self) {
        self.lost = false;
    }
}

impl Drop for Wake {
    fn drop(&mut self) {
        let mut state = self.known.state();
        state.wakes = state.wakes.saturating_sub(1);
        if self.lost {
            state.losses = state.losses.saturating_add(1);
        }
        self.known.changed.notify_one();
    }
}
