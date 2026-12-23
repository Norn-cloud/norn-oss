use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_kernel::timer_schedule::{double_backoff, steady_now, timer_wake};

use crate::actions::timers::{DueWork, TimerNotice, artifacts_declare_timers, run_due};
use crate::kernel_set::retained_artifacts;
use crate::refusal::Refusal;
use crate::runtime::CellRuntime;

pub const SAFETY_CHECK_MS: u64 = 60 * 60 * 1_000;
const FIRST_FAILURE_PAUSE_MS: u64 = 1_000;
const LONGEST_FAILURE_PAUSE_MS: u64 = 60_000;
const FAILURES_BEFORE_STOPPED: u32 = 3;

fn cannot_run_timers() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "timers.unsupported_host",
        "this host cannot run timed actions",
        "the definitions or the stored work contain timed actions, and this host has no running clock to fire them; use a host with a live clock",
    )
}

fn set_declares_timers(canonical_set: &str) -> Result<bool, Refusal> {
    if !canonical_set.contains("\"timers\"") {
        return Ok(false);
    }
    retained_artifacts(canonical_set)
        .map(|artifacts| artifacts_declare_timers(&artifacts))
        .map_err(Refusal::host)
}

#[derive(Default)]
pub(crate) struct TimerPolicy {
    refuses: AtomicBool,
    declared: Mutex<Option<(u64, bool)>>,
}

impl TimerPolicy {
    pub(crate) fn admit(&self, canonical_set: &str) -> Result<(), Refusal> {
        if self.refuses.load(Ordering::Acquire) && set_declares_timers(canonical_set)? {
            return Err(cannot_run_timers());
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct NoTimers(());

#[derive(Debug)]
pub enum HostClock {
    Live,
    Still(NoTimers),
}

#[derive(Default)]
struct LoopState {
    rung: u64,
    stopping: bool,
    broken: bool,
}

#[must_use]
pub struct RunningTimers<'a>(&'a TimerLoop);

impl Drop for RunningTimers<'_> {
    fn drop(&mut self) {
        self.0.state().stopping = true;
        self.0.bell.notify_all();
    }
}

#[derive(Default)]
pub struct TimerLoop {
    state: Mutex<LoopState>,
    bell: Condvar,
}

impl TimerLoop {
    fn state(&self) -> MutexGuard<'_, LoopState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn ring(&self) {
        let mut state = self.state();
        state.rung = state.rung.wrapping_add(1);
        drop(state);
        self.bell.notify_all();
    }

    pub fn open(&self) -> RunningTimers<'_> {
        let mut state = self.state();
        state.stopping = false;
        state.broken = false;
        drop(state);
        RunningTimers(self)
    }

    #[must_use]
    pub fn status(&self) -> &'static str {
        if self.state().broken { "stopped" } else { "ok" }
    }

    fn heard(&self) -> Option<u64> {
        let state = self.state();
        (!state.stopping).then_some(state.rung)
    }

    fn report(&self, broken: bool) {
        self.state().broken = broken;
    }

    fn wait(&self, heard: u64, pause: Option<Duration>) {
        let quiet = |state: &mut LoopState| state.rung == heard && !state.stopping;
        let state = self.state();
        match pause {
            Some(pause) => {
                let _woken = self.bell.wait_timeout_while(state, pause, quiet);
            }
            None => {
                let _woken = self.bell.wait_while(state, quiet);
            }
        }
    }
}

struct SteadyClock {
    anchor: u64,
    since: Instant,
}

impl SteadyClock {
    fn starting_at(anchor: u64) -> Self {
        Self {
            anchor,
            since: Instant::now(),
        }
    }

    fn sample(&mut self, wall: Option<u64>) -> u64 {
        let elapsed = u64::try_from(self.since.elapsed().as_millis()).unwrap_or(u64::MAX);
        let Some(wall) = wall else {
            return self.anchor.saturating_add(elapsed);
        };
        let now = steady_now(wall, self.anchor, elapsed);
        if now == wall {
            *self = Self::starting_at(now);
        }
        now
    }
}

pub struct TimerHooks<'a> {
    pub wall: &'a (dyn Fn() -> Option<u64> + Sync),
    pub committed: &'a (dyn Fn() + Sync),
    pub log: &'a (dyn Fn(&str) + Sync),
}

impl TimerHooks<'_> {
    fn announce(&self, notices: &[(String, TimerNotice)]) {
        for (action, notice) in notices {
            let what = match notice {
                TimerNotice::Delayed => "could not run yet and is tried again",
                TimerNotice::Refused => {
                    "was refused; it runs again once the rule, role or record that stops it is changed"
                }
                TimerNotice::Stopped => {
                    "is no longer tried; it runs again once the rule, role or record that stops it is changed"
                }
            };
            (self.log)(&format!("timed action {action} {what}"));
        }
    }
}

impl<E: SqlEngine> CellRuntime<E> {
    pub fn refuse_timers(&self) -> Result<NoTimers, Refusal> {
        self.host().timers.refuses.store(true, Ordering::Release);
        if self.needs_timers()? {
            return Err(cannot_run_timers());
        }
        Ok(NoTimers(()))
    }

    fn needs_timers(&self) -> Result<bool, Refusal> {
        if self.declares_timers()? {
            return Ok(true);
        }
        self.host()
            .cell()?
            .owner()
            .read()
            .has_action_timers()
            .map_err(Refusal::host)
    }

    fn declares_timers(&self) -> Result<bool, Refusal> {
        let host = self.host();
        let Some(version) = self.active_definitions_version()? else {
            return Ok(false);
        };
        let mut declared = host.timers.declared.lock().map_err(Refusal::host)?;
        if let Some((known, answer)) = *declared
            && known == version
        {
            return Ok(answer);
        }
        let Some(active) = host.active_definitions()? else {
            return Ok(false);
        };
        let answer = set_declares_timers(&active.canonical_set)?;
        *declared = Some((active.version, answer));
        Ok(answer)
    }

    pub(crate) fn timer_now(&self) -> Result<u64, Refusal> {
        let floor = self.host().cell()?.now().as_millis();
        Ok(self.clock_ms().max(floor))
    }

    pub fn next_timer_wake(&self) -> Result<Option<u64>, Refusal> {
        let next = self.next_due_timer()?;
        let check_every = self.needs_timers()?.then_some(SAFETY_CHECK_MS);
        Ok(timer_wake(self.timer_now()?, next, check_every))
    }

    pub fn run_timer_turn(&self) -> Result<DueWork, Refusal> {
        let now = self.timer_now()?;
        if self.next_due_timer()?.is_none_or(|due| due > now) {
            return Ok(DueWork {
                next: self.next_timer_wake()?,
                ..DueWork::default()
            });
        }
        self.host().let_waiting_requests_in();
        let mut work = self.with_definitions(|host, clock| run_due(host, clock, 1))?;
        if work.next.is_none_or(|next| next > now) {
            work.next = self.next_timer_wake()?;
        }
        Ok(work)
    }

    pub fn drive_timers(&self, hooks: &TimerHooks<'_>) {
        let start = self.timer_now().unwrap_or_else(|_| self.clock_ms());
        let mut clock = SteadyClock::starting_at(start);
        let mut failures = 0_u32;
        let mut failure_pause = FIRST_FAILURE_PAUSE_MS;
        while let Some(heard) = self.timers().heard() {
            let _advanced = self.advance_clock_to(clock.sample((hooks.wall)()));
            let turn =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.run_timer_turn()))
                    .unwrap_or_else(|_panic| Err(Refusal::host("a timer turn panicked")));
            let pause = match turn {
                Ok(work) => {
                    failures = 0;
                    failure_pause = FIRST_FAILURE_PAUSE_MS;
                    self.timers().report(false);
                    if work.timers > 0 || !work.failed.is_empty() {
                        (hooks.committed)();
                    }
                    hooks.announce(&work.notices);
                    let now = self.timer_now().unwrap_or_else(|_| self.clock_ms());
                    work.next.map(|next| next.saturating_sub(now))
                }
                Err(refusal) => {
                    failures = failures.saturating_add(1);
                    if failures == 1 {
                        (hooks.log)(&format!(
                            "timed actions are delayed and tried again ({})",
                            refusal.code
                        ));
                    }
                    if failures >= FAILURES_BEFORE_STOPPED {
                        self.timers().report(true);
                    }
                    let pause = failure_pause;
                    failure_pause = double_backoff(pause, LONGEST_FAILURE_PAUSE_MS);
                    Some(pause)
                }
            };
            if pause != Some(0) {
                self.timers().wait(heard, pause.map(Duration::from_millis));
            }
        }
    }
}
