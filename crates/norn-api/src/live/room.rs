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
    Inbox, LiveCell, LiveReads, LiveSession, Outgoing, PULSE_MS, Position, QUIET_MS, SIGNED_OUT,
    TOO_SLOW, TOO_SLOW_MS,
};
use crate::auth_lease::AuthLease;
use crate::http_server::PrincipalResolver;

const SETTLE_MS: u64 = 50;
const BETWEEN_TURNS_MS: u64 = 1;
const BROKEN: (u16, &str) = (1011, "internal error");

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
    outlet: O,
    asserted: Asserted,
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
    lease: Arc<AuthLease>,
    renewed: Option<Answered>,
    awaits_renewal: bool,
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
    ready: VecDeque<u64>,
    wakes: BTreeSet<(u64, u64)>,
    pulses: u64,
    pulse_at: Option<u64>,
    renewals: Vec<Renewal>,
    driven: bool,
    closed: bool,
}

pub struct Renewal {
    pub seat: u64,
    pub sign_in: SignIn,
}

pub struct LiveRoom<O> {
    reads: LiveReads,
    resolver: Arc<PrincipalResolver>,
    limits: Seats,
    table: Mutex<Table<O>>,
    rung: Condvar,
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
                    self.ready.push_front(id);
                } else {
                    self.ready.push_back(id);
                }
            }
            Place::Served => taken.place = Place::ServedAgain,
            Place::Ready | Place::ServedAgain => {}
        }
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
        if !self.ready.is_empty() {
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
                ready: VecDeque::new(),
                wakes: BTreeSet::new(),
                pulses: 0,
                pulse_at: None,
                renewals: Vec::new(),
                driven: false,
                closed: false,
            }),
            rung: Condvar::new(),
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
        outlet: O,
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
            lease,
            renewed: None,
            awaits_renewal: false,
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
            self.tell(writer);
        }
    }

    pub fn committed(&self, cell: &dyn LiveCell, writer: Option<&str>) {
        self.reads.committed(cell, writer);
        self.tell(writer);
    }

    pub fn counted(&self) {
        self.reads.counted();
        self.tell(None);
    }

    fn tell(&self, writer: Option<&str>) {
        let mut table = self.table();
        let (own, others): (Vec<_>, Vec<_>) = table
            .seats
            .iter()
            .map(|(id, taken)| {
                (
                    *id,
                    writer.is_some() && taken.seat.person.as_deref() == writer,
                )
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
        self.close_all(code, reason);
    }

    pub fn close_all(&self, code: u16, reason: &'static str) {
        let mut table = self.table();
        let seats = std::mem::take(&mut table.seats);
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
        let _rested = self.rung.wait_timeout_while(table, longest, |table| {
            table.ready.is_empty() && table.renewals.is_empty() && !table.closed
        });
    }

    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.table().closed
    }

    pub fn turn(&self, cell: &dyn LiveCell, clock: &dyn Fn() -> Moment, slice: Slice) -> Pause {
        let begun = clock();
        self.table().come_due(begun.ms);
        for _ in 0..slice.seats {
            if clock().ms.saturating_sub(begun.ms) >= slice.ms.max(1) {
                break;
            }
            let mut table = self.table();
            let Some(id) = table.ready.pop_front() else {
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
                self.serve((id, &seat), cell, (clock, pulses))
            }));
            let step = served.unwrap_or(Step::Ended(BROKEN.0, BROKEN.1));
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
        if !self.resolver.stands(&state.lease, now.secs()) {
            return signed_out;
        }
        let ends_at = state
            .lease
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
            state.awaits_renewal = false;
            state.lease = Arc::new(lease);
            let before = state.session.authority();
            let actor = state.lease.actor().map(|actor| (**actor).clone());
            let mut out = state.session.become_actor(&self.reads, cell, actor);
            if state.session.authority() == before {
                seat.outlet.renew(&state.lease);
            } else {
                Self::restart(seat, state, before);
            }
            if !super::closes(&out) {
                out.extend(state.session.begin_pulse(&self.reads, cell));
                state.pulse = pulses;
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
        match self.hand_over((id, seat), state, out, clock) {
            Ok(()) => Step::Again,
            Err((code, reason)) => Step::Ended(code, reason),
        }
    }

    fn restart(seat: &Seat<O>, state: &State, before: u64) {
        if state.session.authority() != before {
            let again = seat.outlet.restart(&state.lease).into_iter();
            seat.inbox.again(
                again.map(|id| serde_json::json!({ "type": "catchUp", "id": id }).to_string()),
            );
        }
    }

    fn next_work(
        &self,
        seat: &Seat<O>,
        state: &mut State,
        cell: &dyn LiveCell,
        (now, pulses): (Moment, u64),
    ) -> Result<Vec<Outgoing>, Step> {
        let reads = &self.reads;
        let keeps_up = state.session.keeps_up() && seat.outlet.has_room();
        if keeps_up {
            state.kept_up = now.ms;
        } else if now.ms.saturating_sub(state.kept_up) >= TOO_SLOW_MS {
            return Err(Step::Ended(TOO_SLOW.0, TOO_SLOW.1));
        }
        let before = state.session.authority();
        if let Some(message) = seat.inbox.take(keeps_up) {
            let out = state.session.receive(reads, cell, &message);
            Self::restart(seat, state, before);
            return Ok(out);
        }
        if !keeps_up {
            return Err(Step::At(state.kept_up.saturating_add(TOO_SLOW_MS)));
        }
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
        for outgoing in out {
            let (purpose, text) = match outgoing {
                Outgoing::Close { code, reason } => return Err((code, reason)),
                Outgoing::Renew { mut token, .. } => {
                    state.awaits_renewal = true;
                    self.table().renewals.push(Renewal {
                        seat: id,
                        sign_in: seat.asserted.with_token(&token),
                    });
                    token.zeroize();
                    self.ring(false);
                    continue;
                }
                Outgoing::Message(text) => (text.purpose().clone(), text),
            };
            let frame = text.pack(state.session.speaks_changes());
            let bytes = frame.len();
            self.deliver(seat, state, (purpose, frame), clock())?;
            if let Some(ask) = state.session.sent(bytes) {
                let ask = Frame::text(ask.to_owned());
                self.deliver(seat, state, (Purpose::Notice, ask), clock())?;
            }
        }
        Ok(())
    }

    fn deliver(
        &self,
        seat: &Seat<O>,
        state: &State,
        (purpose, frame): (Purpose, Frame),
        now: Moment,
    ) -> Result<(), (u16, &'static str)> {
        if self.resolver.stands(&state.lease, now.secs())
            && seat.outlet.send(&state.lease, purpose, frame)
        {
            Ok(())
        } else {
            Err(SIGNED_OUT)
        }
    }
}

impl<O> Seat<O> {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
