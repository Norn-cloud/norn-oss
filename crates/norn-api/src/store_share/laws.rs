use std::collections::VecDeque;
use std::future::poll_fn;
use std::panic::resume_unwind;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak, mpsc};
use std::task::Poll;
use std::thread::ThreadId;
use std::time::Duration;

use hegel::TestCase;
use hegel::generators as gs;
use norn_cell::ProofStep;
use tokio::sync::{Notify, Semaphore};

use super::{
    Announced, CellGone, Check, Clock, Early, FULL_WAIT, Gate, Held, Kept, Line, News, Share, Turn,
    Turned, Workers, nanos,
};
use crate::ints;

const PLACES: usize = 64;
const WORKERS: usize = 3;
const PATIENCE: Duration = Duration::from_secs(20);
const MOST: i64 = 250_000;
const LEAST: i64 = -500_000;
const HOUR_MS: u64 = 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Read,
    Timer,
    Install,
    Close,
    Crash,
}

impl Kind {
    fn announced(self) -> bool {
        matches!(self, Self::Timer | Self::Install | Self::Close)
    }
}

#[derive(Debug, Clone, Copy)]
struct Ask {
    id: usize,
    kind: Kind,
    took: u64,
    during: usize,
    after: usize,
    gives_up: bool,
    leaves: bool,
    starved: bool,
}

impl Ask {
    fn who(&self) -> Who {
        Who::Ask(self.id)
    }

    fn plain(id: usize) -> Self {
        Self {
            id,
            kind: Kind::Read,
            took: 1,
            during: 0,
            after: 0,
            gives_up: false,
            leaves: false,
            starved: false,
        }
    }

    fn drawn(tc: &TestCase, id: usize, long: Option<usize>) -> Self {
        let kind = match tc.draw(ints(0, 23_u8)) {
            0..=2 => Kind::Timer,
            3 => Kind::Install,
            4 => Kind::Close,
            5 => Kind::Crash,
            _ => Kind::Read,
        };
        let longest = *[10, 400, 3_000]
            .get(tc.draw(ints(0, 2_usize)))
            .unwrap_or(&400);
        let (kind, longest) = match long {
            Some(long) if id < long => (Kind::Read, 10_000),
            Some(_) => (Kind::Read, 10),
            None => (kind, longest),
        };
        let ending = tc.draw(ints(0, 11_u8));
        Self {
            id,
            kind,
            took: tc.draw(ints(0, longest)),
            during: tc.draw(ints(0, 3_usize)),
            after: usize::from(tc.draw(ints(0, 3_u8)) == 0),
            gives_up: ending == 0,
            leaves: ending == 1,
            starved: ending > 8,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Planned {
    longest: u64,
    took: u64,
    during: usize,
    ended: Option<ProofStep>,
}

impl Planned {
    fn drawn(tc: &TestCase, counting: bool) -> Self {
        let ended = match tc.draw(ints(0, 15_u8)) {
            0 => None,
            1 => Some(ProofStep::Paced),
            2 => Some(ProofStep::Rested),
            3 => Some(ProofStep::Counted),
            _ => Some(ProofStep::More),
        };
        let slowest = if tc.draw(ints(0, 3_u8)) == 0 {
            2_000
        } else {
            90
        };
        Self {
            longest: if counting { 50 } else { 15 },
            took: tc.draw(ints(0, slowest)),
            during: usize::from(tc.draw(ints(0, 3_u8)) == 0),
            ended,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    Ask(usize),
    Background,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Loop {
    #[default]
    Gone,
    Due,
    InLine,
    AtWork,
    Paused {
        until: u64,
    },
}

#[derive(Debug)]
enum Work {
    Asked {
        took: u64,
    },
    StartedOver,
    Turn {
        extra: bool,
        took: i64,
        at_start: Vec<Who>,
        at_end: Vec<Who>,
    },
}

#[derive(Default)]
struct State {
    worked: u64,
    asks: VecDeque<Ask>,
    plans: VecDeque<Planned>,
    queue: VecDeque<Who>,
    announced: usize,
    background: Loop,
    asked_at: u64,
    waited: u64,
    woken: bool,
    credit: i64,
    last: Option<ProofStep>,
    early: Option<Early>,
    owes_turn: bool,
    owes_extra: bool,
    history: Vec<Work>,
    left: Vec<usize>,
    starved: Vec<usize>,
    starving: Option<usize>,
    faults: Vec<String>,
}

fn micros(ms: u64) -> i64 {
    i64::try_from(ms.saturating_mul(1_000)).unwrap_or(i64::MAX)
}

impl State {
    fn expect(&mut self, holds: bool, rule: &str) {
        if !holds {
            self.faults.push(rule.to_owned());
        }
    }

    fn waiting(&self) -> usize {
        self.in_line().len()
    }

    fn in_line(&self) -> Vec<Who> {
        let others = self.queue.iter().filter(|who| **who != Who::Background);
        others.copied().collect()
    }

    fn save(&mut self, time: i64) {
        self.credit = self.credit.saturating_add(time).min(MOST);
    }

    fn nothing_owed(&mut self) {
        let (turn, extra) = (self.owes_turn, self.owes_extra);
        self.expect(!turn, "the background work lost its turn");
        self.expect(!extra, "a paid extra turn did not run");
        self.owes_turn = false;
        self.owes_extra = false;
    }

    fn lines_up(&mut self, now: u64, slept: u64) {
        let ready = match self.background {
            Loop::Due => true,
            Loop::Paused { until } => slept >= until,
            Loop::Gone | Loop::InLine | Loop::AtWork => false,
        };
        self.expect(
            ready,
            "the background work lined up before its pause was over",
        );
        self.background = Loop::InLine;
        self.asked_at = now;
        self.queue.push_back(Who::Background);
    }

    fn reaches_the_store(&mut self, now: u64, slept: u64) {
        self.nothing_owed();
        let first = self.queue.pop_front();
        self.expect(
            first == Some(Who::Background),
            "the background work did not keep its place",
        );
        self.background = Loop::AtWork;
        self.waited = now.saturating_sub(self.asked_at);
        let Some(early) = self.early.take() else {
            self.owes_turn = true;
            return;
        };
        self.goes_on(early.ended, slept);
    }

    fn goes_on(&mut self, ended: Option<ProofStep>, slept: u64) {
        let pause = match ended {
            Some(ProofStep::More | ProofStep::Counted) => {
                self.background = Loop::Due;
                return;
            }
            Some(ProofStep::Paced) => 1_000,
            Some(ProofStep::Rested) => HOUR_MS,
            None => {
                self.background = Loop::Gone;
                return;
            }
        };
        self.background = if std::mem::take(&mut self.woken) {
            Loop::Due
        } else {
            Loop::Paused {
                until: slept.saturating_add(pause),
            }
        };
    }

    fn wake(&mut self) {
        match self.background {
            Loop::Gone | Loop::Paused { .. } => self.background = Loop::Due,
            Loop::Due | Loop::InLine | Loop::AtWork => self.woken = true,
        }
    }

    fn lets_in(&mut self, ask: &Ask) {
        self.nothing_owed();
        let first = self.queue.pop_front();
        self.expect(first == Some(ask.who()), "a request lost its place");
        if ask.kind.announced() {
            self.announced = self.announced.saturating_sub(1);
        }
        self.early = self
            .early
            .filter(|early| matches!(early.ended, Some(ProofStep::Paced | ProofStep::Rested)));
    }

    fn starts_over(&mut self) {
        self.credit = 0;
        self.last = None;
        self.early = None;
        self.history.push(Work::StartedOver);
    }
}

struct World {
    begun: tokio::time::Instant,
    main: ThreadId,
    state: Mutex<State>,
    changed: Condvar,
    line: OnceLock<Weak<Line<Desk>>>,
    workers: Workers,
    extra_places: usize,
    crashed: AtomicBool,
}

impl World {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn slept(&self) -> u64 {
        u64::try_from(self.begun.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn read_clock(&self) -> Duration {
        let mut state = self.state();
        let slept = self.slept();
        let now = slept.saturating_add(state.worked);
        if std::thread::current().id() == self.main {
            if state.background == Loop::InLine {
                state.reaches_the_store(now, slept);
            } else {
                state.lines_up(now, slept);
            }
            self.changed.notify_all();
        }
        Duration::from_millis(now)
    }

    fn line(&self) -> Option<Arc<Line<Desk>>> {
        self.line.get()?.upgrade()
    }

    fn settle(&self, rule: &str, ready: impl Fn(&State, &Line<Desk>) -> bool) {
        let Some(line) = self.line() else {
            return;
        };
        let begun = std::time::Instant::now();
        let mut state = self.state();
        while !ready(&state, &line) {
            if begun.elapsed() > PATIENCE {
                state.faults.push(rule.to_owned());
                return;
            }
            state = self
                .changed
                .wait_timeout(state, Duration::from_millis(1))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn let_others_settle(&self) {
        let running = self
            .line()
            .is_some_and(|line| line.proving.load(Ordering::Acquire));
        let mut state = self.state();
        let stopped = state.background == Loop::Gone;
        state.expect(
            !(stopped && running),
            "the background work stopped and still counted as running",
        );
        drop(state);
        self.settle("the line did not settle", |state, line| {
            let taken = PLACES.saturating_sub(line.pending.available_permits());
            let over = matches!(state.background, Loop::Paused { until } if self.slept() >= until);
            taken == state.waiting() && !over && state.background != Loop::Due
        });
    }

    fn arrive(self: &Arc<Self>, number: usize) {
        for _ in 0..number {
            let Some(ask) = self.state().asks.pop_front() else {
                return;
            };
            let (joined, seen) = mpsc::channel();
            drop(tokio::runtime::Handle::current().spawn(client(
                Arc::clone(self),
                ask,
                Some(joined),
            )));
            if seen.recv_timeout(PATIENCE).is_err() {
                self.state()
                    .faults
                    .push("a request did not line up".to_owned());
            }
        }
    }

    fn starve_the_next(self: &Arc<Self>) {
        let mut state = self.state();
        let next = match state.queue.front() {
            Some(Who::Ask(id)) if state.starved.contains(id) => *id,
            _ => return,
        };
        state.starving = Some(next);
        drop(state);
        let world = Arc::clone(self);
        let (asked, seen) = mpsc::channel();
        drop(tokio::runtime::Handle::current().spawn(async move {
            let everyone = u32::try_from(WORKERS).unwrap_or(1);
            let mut all = Box::pin(world.workers.all.acquire_many(everyone));
            let first = poll_fn(|context| Poll::Ready(all.as_mut().poll(context))).await;
            let _sent = asked.send(());
            let _all = match first {
                Poll::Ready(all) => all,
                Poll::Pending => all.await,
            };
            while world.state().starving.is_some() {
                tokio::task::yield_now().await;
            }
        }));
        if seen.recv_timeout(PATIENCE).is_err() {
            self.state()
                .faults
                .push("the workers stayed free".to_owned());
        }
    }

    fn one_worker(&self, extra: bool) {
        self.settle("work ran without its own worker and place", |_, _| {
            let places = self.workers.extra.available_permits();
            self.workers.all.available_permits() == WORKERS.saturating_sub(1)
                && self.extra_places.saturating_sub(places) == usize::from(extra)
        });
    }

    fn work(&self, time: u64) {
        let mut state = self.state();
        state.worked = state.worked.saturating_add(time);
    }
}

struct Desk {
    world: Arc<World>,
    open: bool,
    installs: u64,
}

impl Desk {
    fn serve(&mut self, ask: &Ask, leave: &Notify) -> usize {
        let world = Arc::clone(&self.world);
        world.one_worker(false);
        world.arrive(ask.during);
        if ask.leaves {
            leave.notify_one();
            world.settle("a caller did not leave", |state, _| {
                state.left.contains(&ask.id)
            });
        }
        world.work(ask.took);
        let before = self.opened();
        match ask.kind {
            Kind::Read | Kind::Timer => self.open = true,
            Kind::Install => {
                self.open = true;
                self.installs = self.installs.saturating_add(1);
            }
            Kind::Close => self.open = false,
            Kind::Crash => {}
        }
        let crashed = ask.kind == Kind::Crash;
        let changed = if crashed {
            before.is_some()
        } else {
            before != self.opened()
        };
        let mut state = world.state();
        state.history.push(Work::Asked { took: ask.took });
        state.save(micros(ask.took).checked_div(10).unwrap_or(0));
        if changed {
            state.starts_over();
        }
        drop(state);
        world.crashed.store(crashed, Ordering::Release);
        if crashed {
            resume_unwind(Box::new("crashed"));
        }
        ask.id
    }

    fn planned(&self, waited: Duration, extra: bool) -> Planned {
        let mut state = self.world.state();
        let given = u64::try_from(waited.as_millis()).unwrap_or(u64::MAX);
        if extra {
            let owed = std::mem::take(&mut state.owes_extra);
            state.expect(owed, "an extra turn that was not due");
            state.expect(waited == FULL_WAIT, "an extra turn with a wrong wait");
        } else {
            let (owed, known) = (std::mem::take(&mut state.owes_turn), state.waited);
            state.expect(owed, "two background turns for one place");
            state.expect(given == known, "a turn with a wrong wait");
        }
        state.plans.pop_front().unwrap_or(Planned {
            longest: 15,
            took: 0,
            during: 0,
            ended: Some(ProofStep::Rested),
        })
    }
}

impl Kept for Desk {
    fn opened(&self) -> Option<u64> {
        self.open.then_some(self.installs)
    }

    fn next_turn(&self) -> Option<Duration> {
        let mut state = self.world.state();
        let crashed = self.world.crashed.swap(false, Ordering::AcqRel);
        state.expect(!(crashed && self.open), "a store stayed open after a crash");
        let next = state.plans.front().filter(|_| self.open)?.longest;
        state.wake();
        state.owes_extra = state.early.is_none()
            && matches!(state.last, Some(ProofStep::More | ProofStep::Counted))
            && state.credit >= micros(next)
            && state.waiting() > 0
            && state.announced == 0
            && self.world.extra_places > 0;
        Some(Duration::from_millis(next))
    }

    fn turn(&self, waited: Duration) -> Turned {
        let world = &self.world;
        let extra = world.workers.extra.available_permits() < world.extra_places;
        world.one_worker(extra);
        if extra {
            world.settle("an answer waited for an extra turn", |state, line| {
                PLACES.saturating_sub(line.pending.available_permits()) == state.waiting()
            });
        }
        let at_start = world.state().in_line();
        let planned = if self.open {
            self.planned(waited, extra)
        } else {
            let mut state = world.state();
            state.owes_turn = false;
            state.last = None;
            state.background = Loop::Gone;
            return Turned::Closed;
        };
        world.arrive(planned.during);
        world.work(planned.took);
        let took = micros(planned.took);
        let mut state = world.state();
        let slept = world.slept();
        state.last = planned.ended;
        let at_end = state.in_line();
        state.history.push(Work::Turn {
            extra,
            took,
            at_start,
            at_end,
        });
        if extra {
            state.credit = state.credit.saturating_sub(took);
            state.early = Some(Early {
                ended: planned.ended,
            });
        } else {
            if state.credit > LEAST {
                state.credit = state.credit.saturating_sub(took).max(LEAST);
            }
            state.goes_on(planned.ended, slept);
        }
        drop(state);
        world.starve_the_next();
        let Some(step) = planned.ended else {
            resume_unwind(Box::new("crashed"));
        };
        Turned::Did(step)
    }

    fn tell(&self, _news: News) {}

    fn close(&mut self) {
        self.open = false;
    }
}

async fn client(world: Arc<World>, ask: Ask, joined: Option<mpsc::Sender<()>>) {
    let Some(line) = world.line() else {
        return;
    };
    let gives_up = ask.gives_up && joined.is_some();
    let announced = ask.kind.announced().then(|| line.announce());
    {
        let mut state = world.state();
        state.queue.push_back(ask.who());
        if ask.starved {
            state.starved.push(ask.id);
        }
        if announced.is_some() {
            state.announced = state.announced.saturating_add(1);
        }
    }
    let leave = Arc::new(Notify::new());
    let (leaving, inside, outside) = (Arc::clone(&leave), Arc::clone(&world), Arc::clone(&world));
    let call = async {
        let run = move |desk: &mut Desk| {
            inside.let_others_settle();
            inside.state().lets_in(&ask);
            desk.serve(&ask, &leaving)
        };
        let then = move |_: &Desk, _: bool| outside.arrive(ask.after);
        line.call(Announced::until_served(announced, run), then)
            .await
    };
    let mut call = Box::pin(call);
    let mut first = poll_fn(|context| Poll::Ready(call.as_mut().poll(context))).await;
    if gives_up && first.is_pending() {
        drop(call);
        let mut state = world.state();
        state.queue.retain(|who| *who != ask.who());
        if ask.kind.announced() {
            state.announced = state.announced.saturating_sub(1);
        }
        drop(state);
        if let Some(joined) = joined {
            let _sent = joined.send(());
        }
        return;
    }
    if let Some(joined) = joined {
        let _sent = joined.send(());
    }
    if ask.starved && first.is_pending() {
        let mut polled = false;
        let again = poll_fn(|context| {
            if std::mem::replace(&mut polled, true) {
                return Poll::Ready(call.as_mut().poll(context));
            }
            Poll::Pending
        });
        first = again.await;
        let mut state = world.state();
        if state.starving == Some(ask.id) {
            state.expect(first.is_pending(), "a request ran without a worker");
            drop(call);
            let next = state.queue.pop_front();
            state.expect(next == Some(ask.who()), "a request lost its place");
            if ask.kind.announced() {
                state.announced = state.announced.saturating_sub(1);
            }
            state.starving = None;
            return;
        }
    }
    let given = match first {
        Poll::Ready(given) => Some(given),
        Poll::Pending => tokio::select! {
            given = &mut call => Some(given),
            () = leave.notified() => None,
        },
    };
    drop(call);
    let expected = if ask.kind == Kind::Crash {
        Err(CellGone::Panicked)
    } else {
        Ok(ask.id)
    };
    let mut state = world.state();
    if given.is_none() {
        state.left.push(ask.id);
    }
    state.expect(
        given.is_none_or(|given| given == expected),
        "a request got a wrong answer",
    );
}

fn turns_follow_the_rules(history: &[Work]) -> Vec<&'static str> {
    let mut faults = Vec::new();
    for pair in history.windows(2) {
        if let [Work::Turn { at_end, .. }, Work::Turn { at_start, .. }] = pair
            && at_start.iter().any(|who| at_end.contains(who))
        {
            faults.push("two background turns while a request waits");
        }
    }
    for from in 0..history.len() {
        let (mut allowed, mut paid, mut longest) = (MOST, 0_i64, 0_i64);
        for work in history.iter().skip(from) {
            match work {
                Work::Asked { took } => {
                    let earned = micros(*took).checked_div(10).unwrap_or(0);
                    allowed = allowed.saturating_add(earned);
                }
                Work::Turn {
                    extra: true,
                    took: more,
                    ..
                } => {
                    paid = paid.saturating_add(*more);
                    longest = longest.max(*more);
                }
                Work::Turn { extra: false, .. } => {}
                Work::StartedOver => break,
            }
            if paid > allowed.saturating_add(longest) {
                faults.push("extra turns took more than their share");
                break;
            }
        }
    }
    faults
}

#[derive(Debug, Default)]
struct Tenth {
    from: i64,
    earned: i64,
    spent: i64,
}

impl Tenth {
    fn left(&self) -> i64 {
        let owned = self.from.saturating_add(self.earned);
        owned.saturating_sub(self.spent)
    }

    fn asked(&mut self, took: u64) {
        let more = micros(took).checked_div(10).unwrap_or(0);
        self.earned = self.earned.saturating_add(more);
        if self.left() >= MOST {
            *self = Self {
                from: MOST,
                ..Self::default()
            };
        }
    }

    fn own_turn(&mut self, took: i64) {
        let before = self.left();
        self.spent = self.spent.saturating_add(took);
        if self.left() <= LEAST {
            *self = Self {
                from: before.min(LEAST),
                ..Self::default()
            };
        }
    }

    fn extra_turn(&mut self, took: i64) -> bool {
        let short = self.spent < self.earned.saturating_add(self.from.max(0));
        self.spent = self.spent.saturating_add(took);
        short
    }
}

fn extra_turns_wait_for_their_tenth(history: &[Work]) -> bool {
    let mut tenth = Tenth::default();
    history.iter().all(|work| match work {
        Work::StartedOver => {
            tenth = Tenth::default();
            true
        }
        Work::Asked { took } => {
            tenth.asked(*took);
            true
        }
        Work::Turn {
            extra: true, took, ..
        } => tenth.extra_turn(*took),
        Work::Turn {
            extra: false, took, ..
        } => {
            tenth.own_turn(*took);
            true
        }
    })
}

struct Day {
    asks: Vec<Ask>,
    plans: Vec<Planned>,
    gaps: Vec<u64>,
    extra_places: usize,
}

impl Day {
    fn drawn(tc: &TestCase) -> Self {
        let long = (tc.draw(ints(0, 1_u8)) == 1).then(|| tc.draw(ints(1, 16_usize)));
        let asks = (0..tc.draw(ints(1, 40_usize)))
            .map(|id| Ask::drawn(tc, id, long))
            .collect();
        let counting = tc.draw(ints(0, 20_usize));
        let plans = (0..tc.draw(ints(1, 50_usize)))
            .map(|turn| Planned::drawn(tc, turn < counting))
            .collect();
        let gaps = (0..4).map(|_| tc.draw(ints(0, 2_000))).collect();
        Self {
            asks,
            plans,
            gaps,
            extra_places: usize::from(tc.draw(ints(0, 5_u8)) > 0),
        }
    }
}

async fn runs_by_the_rules(day: Day) -> Vec<String> {
    let turns = day.plans.len();
    let world = Arc::new(World {
        begun: tokio::time::Instant::now(),
        main: std::thread::current().id(),
        state: Mutex::new(State {
            asks: day.asks.into(),
            plans: day.plans.into(),
            ..State::default()
        }),
        changed: Condvar::new(),
        line: OnceLock::new(),
        workers: Workers {
            all: Arc::new(Semaphore::new(WORKERS)),
            extra: Arc::new(Semaphore::new(day.extra_places)),
        },
        extra_places: day.extra_places,
        crashed: AtomicBool::new(false),
    });
    let desk = Desk {
        world: Arc::clone(&world),
        open: false,
        installs: 0,
    };
    let watched = Arc::clone(&world);
    let clock: Clock = Arc::new(move || watched.read_clock());
    let line = Arc::new(Line::new(desk, PLACES, world.workers.clone(), clock));
    drop(world.line.set(Arc::downgrade(&line)));
    let mut gaps = day.gaps.iter().cycle();
    loop {
        let Some(ask) = world.state().asks.pop_front() else {
            break;
        };
        drop(tokio::spawn(client(Arc::clone(&world), ask, None)));
        let gap = gaps.next().copied().unwrap_or(0);
        tokio::time::sleep(Duration::from_millis(gap)).await;
    }
    for id in 0..=turns {
        tokio::time::sleep(Duration::from_millis(HOUR_MS.saturating_mul(3))).await;
        if world.state().plans.is_empty() {
            break;
        }
        let ask = Ask::plain(id.saturating_add(1_000));
        drop(tokio::spawn(client(Arc::clone(&world), ask, None)));
    }
    let mut state = world.state();
    state.nothing_owed();
    let (waiting, plans) = (state.waiting(), state.plans.len());
    state.expect(waiting == 0, "a request was never answered");
    state.expect(plans == 0, "the background work did not finish");
    let mut faults = std::mem::take(&mut state.faults);
    let found = turns_follow_the_rules(&state.history);
    if !extra_turns_wait_for_their_tenth(&state.history) {
        faults.push("an extra turn before the background work was short of its tenth".to_owned());
    }
    faults.extend(found.into_iter().map(str::to_owned));
    faults
}

#[hegel::test(crate::hegel_cases(1_000))]
fn background_turns_take_their_place_and_their_share(tc: TestCase) {
    let day = Day::drawn(&tc);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap();
    let faults = runtime.block_on(runs_by_the_rules(day));
    assert!(faults.is_empty(), "{faults:?}");
}

#[hegel::test(crate::hegel_cases(1_000))]
fn the_background_work_gets_a_tenth_in_all(tc: TestCase) {
    let mut share = Share::default();
    let mut tenth = Tenth::default();
    for _ in 0..tc.draw(ints(1, 60_usize)) {
        let longest = Duration::from_millis(tc.draw(ints(1, 50)));
        let slow = tc.draw(ints(0, 3_u8)) == 0;
        let took = tc.draw(ints(0, if slow { 2_000 } else { 90 }));
        let time = nanos(Duration::from_millis(took));
        share.last = Some(ProofStep::More);
        match tc.draw(ints(0, 2_u8)) {
            0 => {
                share.pay(time, Turn::Own);
                tenth.own_turn(micros(took));
            }
            1 if share.covers(longest) => {
                share.pay(time, Turn::Extra);
                assert!(tenth.extra_turn(micros(took)), "{share:?} {tenth:?}");
            }
            _ => {
                let held = took.saturating_mul(5);
                share.save(time.saturating_mul(5).checked_div(10).unwrap_or(0));
                tenth.asked(held);
            }
        }
        assert_eq!(share.credit, tenth.left().saturating_mul(1_000));
    }
}

#[derive(Default)]
struct Gauge {
    now: AtomicUsize,
    most: AtomicUsize,
}

impl Gauge {
    fn during(&self) {
        let now = self.now.fetch_add(1, Ordering::AcqRel).saturating_add(1);
        self.most.fetch_max(now, Ordering::AcqRel);
        std::thread::sleep(Duration::from_millis(1));
        self.now.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Busy {
    all: Arc<Gauge>,
    extra: Arc<Gauge>,
    time: Arc<AtomicU64>,
    turns: Arc<AtomicUsize>,
    everyone_waits: Arc<AtomicBool>,
}

impl Busy {
    fn serve(&self) {
        while !self.everyone_waits.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_micros(50));
        }
        self.all.during();
        self.time.fetch_add(400, Ordering::AcqRel);
    }
}

impl Kept for Busy {
    fn opened(&self) -> Option<u64> {
        Some(0)
    }

    fn next_turn(&self) -> Option<Duration> {
        Some(Duration::from_millis(15))
    }

    fn turn(&self, waited: Duration) -> Turned {
        self.turns.fetch_add(1, Ordering::AcqRel);
        if waited == FULL_WAIT {
            self.extra.now.fetch_add(1, Ordering::AcqRel);
            let now = self.extra.now.load(Ordering::Acquire);
            self.extra.most.fetch_max(now, Ordering::AcqRel);
            self.all.during();
            self.extra.now.fetch_sub(1, Ordering::AcqRel);
        } else {
            self.all.during();
        }
        Turned::Did(ProofStep::More)
    }

    fn tell(&self, _news: News) {}

    fn close(&mut self) {}
}

#[hegel::test(crate::hegel_cases(20))]
fn stores_share_a_fixed_number_of_workers(tc: TestCase) {
    let workers = tc.draw(ints(1, 4_usize));
    let places = tc.draw(ints(0, workers));
    let leaves = (0..tc.draw(ints(8, 60_usize)))
        .map(|_| tc.draw(ints(0, 3_u8)) == 0)
        .collect::<Vec<_>>();
    let (all, extra) = (Arc::<Gauge>::default(), Arc::<Gauge>::default());
    let shared = Workers {
        all: Arc::new(Semaphore::new(workers)),
        extra: Arc::new(Semaphore::new(places)),
    };
    let two_stay = (0..6).any(|line| {
        let stays = leaves
            .iter()
            .skip(line)
            .step_by(6)
            .filter(|leaves| !**leaves);
        stays.count() > 1
    });
    let everyone_waits = Arc::new(AtomicBool::new(true));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        let lines = [(); 6].map(|()| {
            let time = Arc::<AtomicU64>::default();
            let turns = Arc::<AtomicUsize>::default();
            let busy = Busy {
                all: Arc::clone(&all),
                extra: Arc::clone(&extra),
                time: Arc::clone(&time),
                turns: Arc::clone(&turns),
                everyone_waits: Arc::clone(&everyone_waits),
            };
            let clock: Clock =
                Arc::new(move || Duration::from_millis(time.load(Ordering::Acquire)));
            (Line::new(busy, PLACES, shared.clone(), clock), turns)
        });
        for (line, turns) in &lines {
            line.call(|busy: &mut Busy| busy.serve(), |_, _| {})
                .await
                .unwrap();
            while turns.load(Ordering::Acquire) == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        everyone_waits.store(false, Ordering::Release);
        let lines = lines.map(|(line, _)| Arc::new(line));
        let joined = Arc::<AtomicUsize>::default();
        let mut calls = tokio::task::JoinSet::new();
        for (leaves, line) in leaves.iter().copied().zip(lines.iter().cycle()) {
            let (line, joined) = (Arc::clone(line), Arc::clone(&joined));
            calls.spawn(async move {
                joined.fetch_add(1, Ordering::AcqRel);
                let call = line.call(|busy: &mut Busy| busy.serve(), |_, _| {});
                let patience = Duration::from_millis(if leaves { 2 } else { 60_000 });
                tokio::time::timeout(patience, call).await.is_ok() || leaves
            });
        }
        while joined.load(Ordering::Acquire) < leaves.len() {
            tokio::task::yield_now().await;
        }
        everyone_waits.store(true, Ordering::Release);
        while let Some(answered) = calls.join_next().await {
            assert!(answered.unwrap());
        }
    });
    drop(runtime);
    assert!(all.most.load(Ordering::Acquire) <= workers);
    let most = extra.most.load(Ordering::Acquire);
    assert!(most <= places);
    assert!(most > 0 || places == 0 || !two_stay);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    Turn(Turned),
    Crash,
    Served { replaced: bool, due: bool },
}

impl Event {
    fn failed(self) -> bool {
        matches!(self, Self::Crash | Self::Turn(Turned::Failed))
    }

    fn rested(self) -> bool {
        self == Self::Turn(Turned::Did(ProofStep::Rested))
    }

    fn work(self) -> bool {
        match self {
            Self::Served { due, .. } => due,
            Self::Turn(Turned::Closed) => false,
            Self::Turn(_) | Self::Crash => !self.rested(),
        }
    }

    fn news(self, earlier: &[Self]) -> Option<News> {
        let begins =
            |event: Self| event.rested() || matches!(event, Self::Served { replaced: true, .. });
        let from = earlier.iter().copied().rposition(begins).unwrap_or(0);
        let since = earlier.get(from..).unwrap_or_default();
        let failed = since.iter().copied().any(Self::failed);
        if self.rested() && since.iter().copied().any(Self::work) {
            Some(if failed {
                News::EndedAfterFailures
            } else {
                News::Ended
            })
        } else {
            (self.failed() && !failed).then_some(News::Failed)
        }
    }
}

struct Told {
    next: Event,
    news: Mutex<Vec<News>>,
}

impl Kept for Told {
    fn opened(&self) -> Option<u64> {
        Some(0)
    }

    fn next_turn(&self) -> Option<Duration> {
        None
    }

    fn turn(&self, _waited: Duration) -> Turned {
        match self.next {
            Event::Turn(turned) => turned,
            Event::Crash | Event::Served { .. } => resume_unwind(Box::new("crashed")),
        }
    }

    fn tell(&self, news: News) {
        self.news
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(news);
    }

    fn close(&mut self) {}
}

#[hegel::test(crate::hegel_cases(1_000))]
fn a_check_tells_its_first_failure_and_its_end_once(tc: TestCase) {
    let mut history = Vec::new();
    for _ in 0..tc.draw(ints(1, 24_usize)) {
        history.push(tc.draw(gs::sampled_from(vec![
            Event::Crash,
            Event::Turn(Turned::Closed),
            Event::Turn(Turned::Failed),
            Event::Turn(Turned::Did(ProofStep::More)),
            Event::Turn(Turned::Did(ProofStep::Counted)),
            Event::Turn(Turned::Did(ProofStep::Paced)),
            Event::Turn(Turned::Did(ProofStep::Rested)),
            Event::Served {
                replaced: false,
                due: false,
            },
            Event::Served {
                replaced: false,
                due: true,
            },
            Event::Served {
                replaced: true,
                due: false,
            },
            Event::Served {
                replaced: true,
                due: true,
            },
        ])));
    }
    let clock: Clock = Arc::new(|| Duration::ZERO);
    let mut held = Held {
        kept: Told {
            next: Event::Crash,
            news: Mutex::default(),
        },
        share: Share::default(),
        check: Check::default(),
    };
    for (place, event) in history.iter().enumerate() {
        held.kept.next = *event;
        if let Event::Served { replaced, due } = *event {
            held.served(replaced, due);
        } else {
            let goes_on = match *event {
                Event::Turn(Turned::Did(step)) => Some(step),
                Event::Turn(Turned::Failed) => Some(ProofStep::Paced),
                Event::Turn(Turned::Closed) | Event::Crash | Event::Served { .. } => None,
            };
            assert_eq!(held.work(Duration::ZERO, Turn::Own, &clock), goes_on);
        }
        let told = std::mem::take(
            &mut *held
                .kept
                .news
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let earlier = history.get(..place).unwrap_or_default();
        assert_eq!(
            told,
            event.news(earlier).into_iter().collect::<Vec<_>>(),
            "{event:?} after {earlier:?}"
        );
    }
}

#[hegel::test(crate::hegel_cases(1_000))]
fn a_gate_lets_in_as_many_as_it_says_and_keeps_nobody_who_left(tc: TestCase) {
    let most = tc.draw(ints(0, 6_usize));
    let most_each = tc.draw(ints(0, 4_usize));
    let gate = Gate::new(most, most_each);
    let mut inside = Vec::new();
    for _ in 0..tc.draw(ints(1, 40_usize)) {
        if !inside.is_empty() && tc.draw(gs::booleans()) {
            let last = inside.len().saturating_sub(1);
            drop(inside.swap_remove(tc.draw(ints(0, last))));
        } else {
            let person = tc.draw(gs::sampled_from(vec![
                None,
                Some("a"),
                Some("b"),
                Some("c"),
            ]));
            let theirs = inside.iter().filter(|(other, _)| *other == person).count();
            let free = inside.len() < most && (person.is_none() || theirs < most_each);
            let place = gate.enter(person);
            assert_eq!(
                place.is_some(),
                free,
                "{person:?} {theirs} of {}",
                inside.len()
            );
            inside.extend(place.map(|place| (person, place)));
        }
        let known = gate.inside.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(known.all, inside.len());
        let people = known
            .people
            .iter()
            .map(|(person, count)| (person.as_str(), *count));
        let mut expected = std::collections::BTreeMap::new();
        for person in inside.iter().filter_map(|(person, _)| *person) {
            let count = expected.entry(person).or_insert(0_usize);
            *count = count.saturating_add(1);
        }
        assert_eq!(
            people.collect::<std::collections::BTreeMap<_, _>>(),
            expected
        );
    }
}

#[hegel::test(crate::hegel_cases(60))]
fn a_place_is_kept_until_the_work_is_done_and_no_longer(tc: TestCase) {
    let callers = (0..tc.draw(ints(1, 24_usize)))
        .map(|_| tc.draw(gs::sampled_from(vec!["stays", "leaves", "crashes"])))
        .collect::<Vec<_>>();
    let most = tc.draw(ints(1, 24_usize));
    let gate = Arc::new(Gate::new(most, 1));
    let shared = Workers {
        all: Arc::new(Semaphore::new(1)),
        extra: Arc::new(Semaphore::new(0)),
    };
    let told = Told {
        next: Event::Crash,
        news: Mutex::default(),
    };
    let clock: Clock = Arc::new(|| Duration::ZERO);
    let line = Arc::new(Line::new(told, Semaphore::MAX_PERMITS, shared, clock));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut calls = tokio::task::JoinSet::new();
        for (caller, way) in callers.iter().copied().enumerate() {
            let person = caller.to_string();
            let Some(place) = gate.enter(Some(&person)) else {
                assert!(caller >= most);
                continue;
            };
            assert!(caller < most);
            let (line, gate) = (Arc::clone(&line), Arc::clone(&gate));
            calls.spawn(async move {
                let work = place.until_served(move |_: &mut Told| {
                    std::thread::sleep(Duration::from_millis(1));
                    if way == "crashes" {
                        resume_unwind(Box::new("crashed"));
                    }
                    gate.enter(Some(&person)).is_none()
                });
                let patience = Duration::from_millis(if way == "leaves" { 2 } else { 60_000 });
                match tokio::time::timeout(patience, line.call(work, |_, _| {})).await {
                    Ok(Ok(kept)) => kept,
                    Ok(Err(_crashed)) => way == "crashes",
                    Err(_left) => way == "leaves",
                }
            });
        }
        while let Some(as_expected) = calls.join_next().await {
            assert!(as_expected.unwrap());
        }
        line.call(|_: &mut Told| (), |_, _| {}).await.unwrap();
    });
    let inside = gate.inside.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!((inside.all, inside.people.len()), (0, 0), "{callers:?}");
}
