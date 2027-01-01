use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_kernel::LogicalTime;
use norn_kernel::timer_schedule::{
    agreed_time, double_backoff, jumped_ahead, steady_now, timer_wake,
};

use crate::actions::timers::{DueWork, TimerNotice, artifacts_declare_timers, outlook, run_due};
use crate::kernel_set::retained_artifacts;
use crate::refusal::Refusal;
use crate::runtime::CellRuntime;

pub const SAFETY_CHECK_MS: u64 = 60 * 60 * 1_000;
const FIRST_FAILURE_PAUSE_MS: u64 = 1_000;
const LONGEST_FAILURE_PAUSE_MS: u64 = 60_000;
const FAILURES_BEFORE_STOPPED: u32 = 3;
pub const CLOCK_JUMP_MS: u64 = 60_000;
pub const ASK_AGAIN_MS: u64 = 1_000;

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

pub fn refuse_timed_artifacts<'a>(
    artifacts: impl IntoIterator<Item = &'a serde_json::value::RawValue>,
) -> Result<(), Refusal> {
    let set = artifacts
        .into_iter()
        .map(serde_json::value::RawValue::get)
        .collect::<Vec<_>>()
        .join(",");
    if set_declares_timers(&format!("[{set}]")).unwrap_or(false) {
        return Err(cannot_run_timers());
    }
    Ok(())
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
    failures: u32,
    off: bool,
    trouble: Trouble,
    unannounced: bool,
    idle: Option<Idle>,
}

#[derive(Default)]
struct Trouble {
    unarmed: bool,
    faulty: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Idle {
    definitions: Option<u64>,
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
        state.failures = 0;
        drop(state);
        RunningTimers(self)
    }

    #[must_use]
    pub fn status(&self) -> &'static str {
        let state = self.state();
        if state.off {
            "off"
        } else if state.trouble.unarmed || state.failures >= FAILURES_BEFORE_STOPPED {
            "stopped"
        } else if state.trouble.faulty {
            "delayed"
        } else {
            "ok"
        }
    }

    pub(crate) fn heard(&self) -> Option<u64> {
        let state = self.state();
        (!state.stopping).then_some(state.rung)
    }

    pub fn report(&self, worked: bool) -> u32 {
        let mut state = self.state();
        state.failures = if worked {
            0
        } else {
            state.failures.saturating_add(1)
        };
        state.failures
    }

    pub fn resume(&self, earlier_failures: u32) {
        let mut state = self.state();
        state.failures = state.failures.max(earlier_failures);
    }

    pub fn alarm_set(&self, worked: bool) {
        self.state().trouble.unarmed = !worked;
    }

    #[must_use]
    pub fn needs_alarm(&self) -> bool {
        self.state().trouble.unarmed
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

pub(crate) struct SteadyClock {
    anchor: u64,
    since: Instant,
}

impl SteadyClock {
    pub(crate) fn starting_at(anchor: u64) -> Self {
        Self {
            anchor,
            since: Instant::now(),
        }
    }

    fn elapsed(&self) -> u64 {
        u64::try_from(self.since.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    pub(crate) fn sample(&mut self, wall: &dyn Fn() -> Option<u64>) -> u64 {
        let mut asked = wall();
        if asked.is_some_and(|first| {
            jumped_ahead(
                first,
                self.anchor.saturating_add(self.elapsed()),
                CLOCK_JUMP_MS,
            )
        }) {
            std::thread::sleep(Duration::from_millis(ASK_AGAIN_MS));
            asked = asked.zip(wall()).map(|(a, b)| agreed_time(a, b));
        }
        let elapsed = self.elapsed();
        let Some(wall) = asked else {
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
                    "is not permitted; it is tried again after the next change and at longer pauses"
                }
            };
            (self.log)(&format!("timed action {action} {what}"));
        }
    }
}

impl<E: SqlEngine> CellRuntime<E> {
    pub fn refuse_timers(&self) -> Result<NoTimers, Refusal> {
        self.timers().state().off = true;
        self.host().timers.refuses.store(true, Ordering::Release);
        if self.needs_timers()? {
            return Err(cannot_run_timers());
        }
        Ok(NoTimers(()))
    }

    pub fn leave_timers_off(&self) -> Result<bool, Refusal> {
        self.timers().state().off = true;
        self.needs_timers()
    }

    pub fn wake_timers(&self) {
        let idle = self.timers().state().idle;
        if idle.is_none_or(|idle| {
            !self
                .active_definitions_version()
                .is_ok_and(|version| version == idle.definitions)
        }) {
            self.timers().ring();
        }
    }

    pub fn needs_timers(&self) -> Result<bool, Refusal> {
        if self.timer_definitions()?.1 {
            return Ok(true);
        }
        self.host()
            .cell()?
            .owner()
            .read()
            .has_action_timers()
            .map_err(Refusal::host)
    }

    fn timer_definitions(&self) -> Result<(Option<u64>, bool), Refusal> {
        let host = self.host();
        let Some(version) = self.active_definitions_version()? else {
            return Ok((None, false));
        };
        let mut declared = host.timers.declared.lock().map_err(Refusal::host)?;
        if let Some((known, answer)) = *declared
            && known == version
        {
            return Ok((Some(version), answer));
        }
        let Some(active) = host.active_definitions()? else {
            return Ok((None, false));
        };
        let answer = set_declares_timers(&active.canonical_set)?;
        *declared = Some((active.version, answer));
        Ok((Some(active.version), answer))
    }

    pub(crate) fn timer_now(&self) -> Result<u64, Refusal> {
        self.not_before_store(self.clock_ms())
    }

    pub fn next_timer_wake(&self) -> Result<Option<u64>, Refusal> {
        self.wake_by(self.timer_now()?)
    }

    fn wake_by(&self, now: u64) -> Result<Option<u64>, Refusal> {
        let next = self.timer_outlook()?;
        Ok(timer_wake(now, next, next.map(|_due| SAFETY_CHECK_MS)))
    }

    fn timer_outlook(&self) -> Result<Option<u64>, Refusal> {
        let found = self.with_definitions(|host, _clock| outlook(host))?;
        self.timers().state().trouble.faulty = found.faulty;
        Ok(found.next)
    }

    fn not_before_store(&self, now: u64) -> Result<u64, Refusal> {
        Ok(now.max(self.host().cell()?.now().as_millis()))
    }

    pub fn run_timer_turn(&self, now: u64) -> Result<DueWork, Refusal> {
        let now = self.not_before_store(now)?;
        let next = self.timer_outlook()?;
        if next.is_none_or(|due| due > now) {
            return Ok(DueWork {
                next: timer_wake(now, next, next.map(|_due| SAFETY_CHECK_MS)),
                ..DueWork::default()
            });
        }
        self.follow_installed_rules()?;
        self.host().let_waiting_requests_in();
        let before = self.head_commit_seq();
        self.timers().state().unannounced = true;
        let turn =
            self.with_definitions(|host, _clock| run_due(host, LogicalTime::from_millis(now), 1));
        let changed = turn.is_err() && self.head_commit_seq() != before;
        self.timers().state().unannounced = changed;
        let mut work = turn?;
        if work.next.is_none_or(|next| next > now) {
            work.next = self.wake_by(now)?;
        }
        Ok(work)
    }

    pub fn drive_timers(&self, hooks: &TimerHooks<'_>) {
        let start = self.timer_now().unwrap_or_else(|_| self.clock_ms());
        let mut clock = SteadyClock::starting_at(start);
        let mut failure_pause = FIRST_FAILURE_PAUSE_MS;
        while let Some(heard) = self.timers().heard() {
            let now = clock.sample(hooks.wall);
            let _advanced = self.advance_clock_to(now);
            let turn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                || -> Result<(DueWork, Option<u64>), Refusal> {
                    let work = self.run_timer_turn(now)?;
                    let now = self.not_before_store(now)?;
                    let (definitions, declared) = self.timer_definitions()?;
                    let check_every = declared.then_some(SAFETY_CHECK_MS);
                    self.timers().state().idle =
                        (!declared && work.next.is_none()).then_some(Idle { definitions });
                    let pause = timer_wake(now, work.next, check_every)
                        .map(|next| next.saturating_sub(now));
                    Ok((work, pause))
                },
            ))
            .unwrap_or_else(|_panic| Err(Refusal::host("a timer turn panicked")));
            let pause = match turn {
                Ok((work, pause)) => {
                    failure_pause = FIRST_FAILURE_PAUSE_MS;
                    let _failures = self.timers().report(true);
                    if work.committed {
                        (hooks.committed)();
                    }
                    hooks.announce(&work.notices);
                    pause
                }
                Err(refusal) => {
                    let unannounced = std::mem::take(&mut self.timers().state().unannounced);
                    if unannounced {
                        (hooks.committed)();
                    }
                    self.timers().state().idle = None;
                    if self.timers().report(false) == 1 {
                        (hooks.log)(&format!(
                            "timed actions are delayed and tried again ({})",
                            refusal.code
                        ));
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
