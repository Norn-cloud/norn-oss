use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use zeroize::Zeroize as _;

use super::outbox::Outlet;
use super::pack::Frame;
use super::sign_in::{Asserted, SignIn};
use super::text::Purpose;
use super::{
    ACCESS_UNKNOWN, Inbox, LiveCell, LiveReads, LiveSession, Outgoing, PULSE_MS, Position,
    QUIET_MS, SIGNED_OUT, TOO_SLOW, TOO_SLOW_MS,
};
use crate::auth_lease::{AuthLease, Evidence};
use crate::http_server::PrincipalResolver;

const SETTLE_MS: u64 = 50;
const BETWEEN_TURNS_MS: u64 = 1;
const IN_A_ROW: usize = 8;
const BROKEN: (u16, &str) = (1011, "internal error");
const TOO_MANY_WAITING: (u16, &str) = (1008, "too many waiting messages");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub ms: u64,
    pub wall_ms: u64,
}

impl Moment {
    const fn secs(self) -> u64 {
        Duration::from_millis(self.wall_ms).as_secs()
    }

    const fn until_wall(self, secs: u64) -> u64 {
        let left = secs.saturating_mul(1_000).saturating_sub(self.wall_ms);
        self.ms.saturating_add(left)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slice {
    pub seats: usize,
    pub ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pause {
    More,
    Broken,
    Until(u64),
    Empty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seats {
    pub all: usize,
    pub each: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Again,
    At(u64),
    Ended(u16, &'static str),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Idle,
    Ready,
    Served,
    ServedAgain,
}

struct Seat<O> {
    person: Option<Box<str>>,
    inbox: Arc<Inbox>,
    outlet: Arc<O>,
    asserted: Asserted,
    lease: Mutex<Arc<AuthLease>>,
    state: Mutex<State>,
}

pub struct Opened {
    pub session: LiveSession,
    pub lease: Arc<AuthLease>,
    pub asserted: Asserted,
}

enum Answered {
    Renewed(AuthLease),
    Refused,
}

struct State {
    session: LiveSession,
    renewed: Option<Answered>,
    awaits_renewal: bool,
    heard: bool,
    epoch: u64,
    pulse: u64,
    settle: Option<u64>,
    looked: u64,
    kept_up: u64,
}

struct Taken<O> {
    seat: Arc<Seat<O>>,
    place: Place,
    wakes: Option<u64>,
}

struct Table<O> {
    next: u64,
    seats: BTreeMap<u64, Taken<O>>,
    first: VecDeque<u64>,
    ready: VecDeque<u64>,
    first_had_a_turn: bool,
    wakes: BTreeSet<(u64, u64)>,
    pulses: u64,
    pulse_at: Option<u64>,
    swept: u64,
    renewals: Vec<Renewal>,
    driven: bool,
    closed: bool,
}

pub struct Renewal {
    pub seat: u64,
    pub person: Option<Box<str>>,
    pub sign_in: SignIn,
}

pub struct LiveRoom<O> {
    reads: LiveReads,
    resolver: Arc<PrincipalResolver>,
    limits: Seats,
    table: Mutex<Table<O>>,
    rung: Condvar,
    asked: Condvar,
    bell: Box<dyn Fn() + Send + Sync>,
}

impl<O> Table<O> {
    fn wake(&mut self, id: u64, first: bool) {
        let Some(taken) = self.seats.get_mut(&id) else {
            return;
        };
        match taken.place {
            Place::Idle => {
                taken.place = Place::Ready;
                if first {
                    self.first.push_back(id);
                } else {
                    self.ready.push_back(id);
                }
            }
            Place::Served => taken.place = Place::ServedAgain,
            Place::Ready | Place::ServedAgain => {}
        }
    }

    fn next_ready(&mut self) -> Option<u64> {
        let others_wait = !self.ready.is_empty();
        let waits = self.first_had_a_turn && others_wait;
        self.first_had_a_turn = !(waits || self.first.is_empty());
        if self.first_had_a_turn {
            self.first.pop_front()
        } else {
            self.ready.pop_front()
        }
    }

    fn all_served(&self) -> bool {
        self.first.is_empty() && self.ready.is_empty()
    }

    fn sleep(&mut self, id: u64, at: Option<u64>) {
        let Some(taken) = self.seats.get_mut(&id) else {
            return;
        };
        if let Some(before) = std::mem::replace(&mut taken.wakes, at) {
            self.wakes.remove(&(before, id));
        }
        if let Some(at) = at {
            self.wakes.insert((at, id));
        }
    }

    fn come_due(&mut self, now: u64) {
        while let Some((at, id)) = self.wakes.first().copied().filter(|(at, _)| *at <= now) {
            self.wakes.remove(&(at, id));
            if let Some(taken) = self.seats.get_mut(&id) {
                taken.wakes = None;
            }
            self.wake(id, false);
        }
        let due = *self
            .pulse_at
            .get_or_insert_with(|| now.saturating_add(PULSE_MS));
        if due <= now {
            self.pulses = self.pulses.saturating_add(1);
            self.pulse_at = Some(now.saturating_add(PULSE_MS));
            let everyone = self.seats.keys().copied().collect::<Vec<_>>();
            for id in everyone {
                self.wake(id, false);
            }
        }
    }

    fn pause(&self) -> Pause {
        if self.seats.is_empty() {
            return Pause::Empty;
        }
        if !self.all_served() {
            return Pause::More;
        }
        let first = self.wakes.first().map(|(at, _)| *at);
        Pause::Until(
            first
                .into_iter()
                .chain(self.pulse_at)
                .min()
                .unwrap_or(u64::MAX),
        )
    }
}

impl<O: Outlet + 'static> LiveRoom<O> {
    #[must_use]
    pub fn new(
        resolver: Arc<PrincipalResolver>,
        limits: Seats,
        bell: Box<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self {
            reads: LiveReads::default(),
            resolver,
            limits,
            table: Mutex::new(Table {
                next: 0,
                seats: BTreeMap::new(),
                first: VecDeque::new(),
                ready: VecDeque::new(),
                first_had_a_turn: false,
                wakes: BTreeSet::new(),
                pulses: 0,
                pulse_at: None,
                swept: 0,
                renewals: Vec::new(),
                driven: false,
                closed: false,
            }),
            rung: Condvar::new(),
            asked: Condvar::new(),
            bell,
        }
    }

    fn table(&self) -> MutexGuard<'_, Table<O>> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ring(&self, all: bool) {
        if all {
            self.rung.notify_all();
        } else {
            self.rung.notify_one();
        }
        (self.bell)();
    }

    pub fn sit(
        self: &Arc<Self>,
        opened: Opened,
        inbox: &Arc<Inbox>,
        outlet: Arc<O>,
        now: Moment,
    ) -> Option<u64> {
        let Opened {
            session,
            lease,
            asserted,
        } = opened;
        let person = lease.person().map(Box::from);
        let mut table = self.table();
        let own = table
            .seats
            .values()
            .filter(|taken| person.is_some() && taken.seat.person == person)
            .count();
        if table.closed || table.seats.len() >= self.limits.all || own >= self.limits.each {
            return None;
        }
        let id = table.next;
        table.next = id.saturating_add(1);
        let state = State {
            session,
            renewed: None,
            awaits_renewal: false,
            heard: false,
            epoch: self.reads.epoch(),
            pulse: table.pulses.wrapping_sub(1),
            settle: None,
            looked: now.ms,
            kept_up: now.ms,
        };
        table.seats.insert(
            id,
            Taken {
                seat: Arc::new(Seat {
                    person,
                    inbox: Arc::clone(inbox),
                    outlet,
                    asserted,
                    lease: Mutex::new(lease),
                    state: Mutex::new(state),
                }),
                place: Place::Idle,
                wakes: None,
            },
        );
        table.wake(id, false);
        drop(table);
        let room = Arc::downgrade(self);
        inbox.answer_to(Box::new(move || {
            if let Some(room) = Weak::upgrade(&room) {
                room.wake(id);
            }
        }));
        self.wake(id);
        Some(id)
    }

    pub fn wake(&self, seat: u64) {
        self.table().wake(seat, false);
        self.ring(false);
    }

    pub fn needs_driver(&self) -> bool {
        let mut table = self.table();
        !std::mem::replace(&mut table.driven, true)
    }

    pub fn lost_driver(&self, code: u16, reason: &'static str) {
        self.table().driven = false;
        self.close_all(code, reason);
    }

    pub fn may_rest(&self) -> bool {
        let mut table = self.table();
        if table.seats.is_empty() {
            table.driven = false;
        }
        !table.driven
    }

    pub fn committed_since(&self, before: &Position, cell: &dyn LiveCell, writer: Option<&str>) {
        if self.reads.committed_since(before, cell, writer) {
            self.close_ended(cell);
            self.tell(&writer.into_iter().collect());
        }
    }

    pub fn committed(&self, cell: &dyn LiveCell, writer: Option<&str>) {
        self.committed_together(cell, &[(writer, cell.head())]);
    }

    pub fn committed_together(&self, cell: &dyn LiveCell, writes: &[(Option<&str>, u64)]) {
        self.reads.committed_together(cell, writes);
        self.close_ended(cell);
        self.tell(&writes.iter().filter_map(|(writer, _)| *writer).collect());
    }

    pub fn counted(&self) {
        self.reads.counted();
        self.tell(&BTreeSet::new());
    }

    fn close_ended(&self, cell: &dyn LiveCell) {
        let newest = cell.newest_end_of_sign_ins();
        let table = self.table();
        if newest.is_some_and(|newest| table.swept >= newest) {
            return;
        }
        let seats = table.seats.iter();
        let seats = seats.map(|(id, taken)| (*id, Arc::clone(&taken.seat)));
        let seats = seats.collect::<Vec<_>>();
        drop(table);
        for (id, seat) in seats {
            if let Err((code, reason)) = standing(cell, &seat.lease()) {
                self.settle(id, &seat, Step::Ended(code, reason));
            }
        }
        let mut table = self.table();
        table.swept = table.swept.max(newest.unwrap_or_default());
    }

    fn tell(&self, writers: &BTreeSet<&str>) {
        let mut table = self.table();
        let (own, others): (Vec<_>, Vec<_>) = table
            .seats
            .iter()
            .map(|(id, taken)| {
                let person = taken.seat.person.as_deref();
                (*id, person.is_some_and(|person| writers.contains(person)))
            })
            .partition(|(_, own)| *own);
        for (id, _) in others {
            table.wake(id, false);
        }
        for (id, _) in own {
            table.wake(id, true);
        }
        drop(table);
        self.ring(true);
    }

    pub fn end(&self, code: u16, reason: &'static str) {
        self.table().closed = true;
        self.asked.notify_all();
        self.close_all(code, reason);
    }

    pub fn close_all(&self, code: u16, reason: &'static str) {
        let mut table = self.table();
        let seats = std::mem::take(&mut table.seats);
        table.first.clear();
        table.ready.clear();
        table.wakes.clear();
        table.renewals.clear();
        drop(table);
        for taken in seats.into_values() {
            taken.seat.outlet.close(code, reason);
        }
        self.ring(true);
    }

    #[must_use]
    pub fn renewals(&self) -> Vec<Renewal> {
        std::mem::take(&mut self.table().renewals)
    }

    pub fn wait_for_renewals(&self, longest: Duration) -> Vec<Renewal> {
        let (mut table, _timed_out) = self
            .asked
            .wait_timeout_while(self.table(), longest, |table| {
                table.renewals.is_empty() && !table.closed
            })
            .unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut table.renewals)
    }

    pub fn renewed(&self, seat: u64, lease: Option<AuthLease>) {
        let found = self
            .table()
            .seats
            .get(&seat)
            .map(|taken| Arc::clone(&taken.seat));
        if let Some(found) = found {
            found.state().renewed = Some(lease.map_or(Answered::Refused, Answered::Renewed));
            self.wake(seat);
        }
    }

    pub fn rest(&self, longest: Duration) {
        let table = self.table();
        let _rested = self
            .rung
            .wait_timeout_while(table, longest, |table| table.all_served() && !table.closed);
    }

    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.table().closed
    }

    pub fn turn(&self, cell: &dyn LiveCell, clock: &dyn Fn() -> Moment, slice: Slice) -> Pause {
        let begun = clock();
        let until = begun.ms.saturating_add(slice.ms.max(1));
        self.table().come_due(begun.ms);
        for _ in 0..slice.seats {
            if clock().ms >= until {
                break;
            }
            let mut table = self.table();
            let Some(id) = table.next_ready() else {
                break;
            };
            let Some(taken) = table.seats.get_mut(&id) else {
                continue;
            };
            taken.place = Place::Served;
            let seat = Arc::clone(&taken.seat);
            let pulses = table.pulses;
            drop(table);
            let served = catch_unwind(AssertUnwindSafe(|| {
                self.serve_in_a_row((id, &seat), cell, (clock, pulses), until)
            }));
            let Ok(step) = served else {
                self.settle(id, &seat, Step::Ended(BROKEN.0, BROKEN.1));
                return Pause::Broken;
            };
            if matches!(step, Step::Again | Step::At(_)) {
                seat.outlet.handed_over();
            }
            self.settle(id, &seat, step);
        }
        self.table().pause()
    }

    fn settle(&self, id: u64, seat: &Seat<O>, step: Step) {
        let mut table = self.table();
        match step {
            Step::Ended(code, reason) => {
                table.sleep(id, None);
                table.seats.remove(&id);
                drop(table);
                seat.outlet.close(code, reason);
            }
            Step::Again | Step::At(_) => {
                let again = table.seats.get_mut(&id).is_some_and(|taken| {
                    std::mem::replace(&mut taken.place, Place::Idle) == Place::ServedAgain
                });
                match step {
                    Step::At(at) => table.sleep(id, (at < u64::MAX).then_some(at)),
                    Step::Again | Step::Ended(..) => table.sleep(id, None),
                }
                if again || step == Step::Again {
                    table.wake(id, false);
                }
            }
        }
    }

    fn serve_in_a_row(
        &self,
        seat: (u64, &Seat<O>),
        cell: &dyn LiveCell,
        (clock, pulses): (&dyn Fn() -> Moment, u64),
        until: u64,
    ) -> Step {
        let mut told = clock().ms;
        let mut step = self.serve(seat, cell, (clock, pulses));
        for _ in 1..IN_A_ROW {
            let now = clock().ms;
            if step != Step::Again || now >= until {
                break;
            }
            if now > told {
                told = now;
                seat.1.outlet.handed_over();
            }
            step = self.serve(seat, cell, (clock, pulses));
        }
        step
    }

    fn serve(
        &self,
        (id, seat): (u64, &Seat<O>),
        cell: &dyn LiveCell,
        (clock, pulses): (&dyn Fn() -> Moment, u64),
    ) -> Step {
        let now = clock();
        if let Some((code, reason)) = seat.inbox.ended() {
            return Step::Ended(code, reason);
        }
        let mut guard = seat.state();
        let state = &mut *guard;
        let signed_out = Step::Ended(SIGNED_OUT.0, SIGNED_OUT.1);
        let held = seat.lease();
        if !self.resolver.stands(&held, now.secs()) {
            return signed_out;
        }
        if let Err((code, reason)) = standing(cell, &held) {
            return Step::Ended(code, reason);
        }
        let ends_at = held
            .ends_at_secs()
            .map_or(u64::MAX, |secs| now.until_wall(secs));
        let out = if let Some(renewed) = state.renewed.take() {
            let Answered::Renewed(lease) = renewed else {
                return signed_out;
            };
            if lease.person() != seat.person.as_deref() || !self.resolver.stands(&lease, now.secs())
            {
                return signed_out;
            }
            if let Err((code, reason)) = standing(cell, &lease) {
                return Step::Ended(code, reason);
            }
            state.awaits_renewal = false;
            let lease = Arc::new(lease);
            let before = state.session.authority();
            let actor = lease.actor().map(|actor| (**actor).clone());
            if state.session.actor() != actor.as_ref() {
                Self::restart_with(seat, &held);
            }
            let mut out = state.session.become_actor(&self.reads, cell, actor);
            if !super::closes(&out) {
                out.extend(state.session.begin_pulse(&self.reads, cell));
                state.pulse = pulses;
            }
            if let Some((code, reason)) = closing_step(&out) {
                return Step::Ended(code, reason);
            }
            if !self.resolver.stands(&lease, clock().secs()) {
                return signed_out;
            }
            if let Err((code, reason)) = standing(cell, &lease) {
                return Step::Ended(code, reason);
            }
            *seat.lease_slot() = Arc::clone(&lease);
            if state.session.authority() == before {
                seat.outlet.renew(&lease);
            } else {
                Self::restart(seat, state, before);
            }
            out
        } else if state.awaits_renewal {
            return Step::At(ends_at);
        } else {
            match self.next_work(seat, state, cell, (now, pulses)) {
                Ok(out) => out,
                Err(Step::At(at)) => return Step::At(at.min(ends_at)),
                Err(step) => return step,
            }
        };
        if !out.is_empty()
            && let Err((code, reason)) = standing(cell, &seat.lease())
        {
            return Step::Ended(code, reason);
        }
        match self.hand_over((id, seat), state, out, clock) {
            Ok(()) => Step::Again,
            Err((code, reason)) => Step::Ended(code, reason),
        }
    }

    fn restart(seat: &Seat<O>, state: &State, before: u64) {
        if state.session.authority() != before {
            Self::restart_with(seat, &seat.lease());
        }
    }

    fn restart_with(seat: &Seat<O>, lease: &Arc<AuthLease>) {
        let again = seat.outlet.restart(lease).into_iter();
        seat.inbox
            .again(again.map(|id| serde_json::json!({ "type": "catchUp", "id": id }).to_string()));
    }

    fn next_work(
        &self,
        seat: &Seat<O>,
        state: &mut State,
        cell: &dyn LiveCell,
        (now, pulses): (Moment, u64),
    ) -> Result<Vec<Outgoing>, Step> {
        let keeps_up = state.session.keeps_up() && seat.outlet.has_room();
        if keeps_up {
            state.kept_up = now.ms;
        } else if now.ms.saturating_sub(state.kept_up) >= TOO_SLOW_MS {
            return Err(Step::Ended(TOO_SLOW.0, TOO_SLOW.1));
        }
        let owes_a_turn = std::mem::take(&mut state.heard) && keeps_up;
        let idle = owes_a_turn.then(|| self.own_work(seat, state, cell, (now, pulses)));
        let idle = match idle {
            Some(Ok(out)) => return Ok(out),
            Some(Err(step)) => Some(step),
            None => None,
        };
        let before = state.session.authority();
        match seat.inbox.take(keeps_up) {
            Ok(message) => {
                state.heard = true;
                let out = state.session.receive(&self.reads, cell, &message);
                Self::restart(seat, state, before);
                return Ok(out);
            }
            Err(nothing) if nothing.full && !state.session.keeps_up() => {
                return Err(Step::Ended(TOO_MANY_WAITING.0, TOO_MANY_WAITING.1));
            }
            Err(_) => {}
        }
        if !keeps_up {
            return Err(Step::At(state.kept_up.saturating_add(TOO_SLOW_MS)));
        }
        idle.map_or_else(|| self.own_work(seat, state, cell, (now, pulses)), Err)
    }

    fn own_work(
        &self,
        seat: &Seat<O>,
        state: &mut State,
        cell: &dyn LiveCell,
        (now, pulses): (Moment, u64),
    ) -> Result<Vec<Outgoing>, Step> {
        let reads = &self.reads;
        let before = state.session.authority();
        if let Some(out) = state.session.next_due(reads, cell) {
            Self::restart(seat, state, before);
            return Ok(out);
        }
        let epoch = reads.epoch();
        let out = if state.pulse != pulses {
            state.pulse = pulses;
            state.epoch = epoch;
            state.settle = None;
            state.looked = now.ms;
            state.session.begin_pulse(reads, cell)
        } else if state.epoch != epoch {
            state.epoch = epoch;
            state.looked = now.ms;
            state
                .settle
                .get_or_insert_with(|| now.ms.saturating_add(SETTLE_MS));
            state.session.begin_likely(reads, cell)
        } else if state.settle.is_some_and(|at| at <= now.ms) && state.session.overdue(reads) {
            state.settle = Some(now.ms.saturating_add(BETWEEN_TURNS_MS));
            state.session.refresh_oldest(reads, cell)
        } else if state.session.behind() && now.ms.saturating_sub(state.looked) >= QUIET_MS {
            state.looked = now.ms;
            state.session.refresh_behind(reads, cell)
        } else {
            state.settle = state.settle.filter(|_| state.session.overdue(reads));
            let retry = state
                .session
                .behind()
                .then(|| state.looked.saturating_add(QUIET_MS));
            let at = state.settle.into_iter().chain(retry).min();
            return Err(Step::At(at.unwrap_or(u64::MAX)));
        };
        Self::restart(seat, state, before);
        Ok(out)
    }

    fn hand_over(
        &self,
        (id, seat): (u64, &Seat<O>),
        state: &mut State,
        out: Vec<Outgoing>,
        clock: &dyn Fn() -> Moment,
    ) -> Result<(), (u16, &'static str)> {
        if let Some(closing) = closing_step(&out) {
            return Err(closing);
        }
        for outgoing in out {
            let (purpose, text) = match outgoing {
                Outgoing::Close { code, reason } => return Err((code, reason)),
                Outgoing::Renew { mut token, .. } => {
                    state.awaits_renewal = true;
                    let sign_in = if self.resolver.names_callers_in_headers(&token) {
                        seat.asserted.with_token(&token)
                    } else {
                        Asserted::default().with_token(&token)
                    };
                    self.table().renewals.push(Renewal {
                        seat: id,
                        person: seat.person.clone(),
                        sign_in,
                    });
                    token.zeroize();
                    self.asked.notify_one();
                    (self.bell)();
                    continue;
                }
                Outgoing::Message(text) => (text.purpose().clone(), text),
            };
            let frame = text.pack(state.session.speaks_changes());
            let bytes = frame.len();
            self.deliver(seat, (purpose, frame), clock())?;
            if let Some(ask) = state.session.sent(bytes) {
                let ask = Frame::text(ask.to_owned());
                self.deliver(seat, (Purpose::Notice, ask), clock())?;
            }
        }
        Ok(())
    }

    fn deliver(
        &self,
        seat: &Seat<O>,
        (purpose, frame): (Purpose, Frame),
        now: Moment,
    ) -> Result<(), (u16, &'static str)> {
        let lease = seat.lease();
        let signed_in = match self.resolver.evidence(&lease) {
            Evidence::Local { accepted } => accepted,
            Evidence::Signed { signed, key } => {
                crate::auth_lease_core::stands(signed, now.secs(), key)
            }
        };
        if signed_in && seat.outlet.send(&lease, purpose, frame) {
            Ok(())
        } else {
            Err(SIGNED_OUT)
        }
    }
}

fn closing_step(out: &[Outgoing]) -> Option<(u16, &'static str)> {
    out.iter().find_map(|outgoing| match *outgoing {
        Outgoing::Close { code, reason } => Some((code, reason)),
        Outgoing::Message(_) | Outgoing::Renew { .. } => None,
    })
}

fn standing(cell: &dyn LiveCell, lease: &AuthLease) -> Result<(), (u16, &'static str)> {
    let who = lease.who();
    for person in who.answers_for() {
        let epoch = cell.revocation_epoch(person).ok_or(ACCESS_UNKNOWN)?;
        if !who.outlives(epoch) {
            return Err(SIGNED_OUT);
        }
    }
    Ok(())
}

impl<O> Seat<O> {
    fn lease_slot(&self) -> MutexGuard<'_, Arc<AuthLease>> {
        self.lease.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lease(&self) -> Arc<AuthLease> {
        Arc::clone(&self.lease_slot())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
