#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(
    not(verus_keep_ghost),
    derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)
)]
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), serde(rename_all = "snake_case"))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum ReservationStatus {
    Open,
    Posted,
    Void,
    Expired,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Action {
    Post,
    Void,
    Expire,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Refusal {
    Terminal,
    Expired,
    NotExpired,
    InvalidPostingId,
}

#[cfg(verus_keep_ghost)]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct BookingState {
    pub capacity: i128,
    pub total: i128,
    pub posted: i128,
    pub held: i128,
    pub released: i128,
    pub now: u64,
    pub deadline: u64,
    pub status: ReservationStatus,
}

#[cfg(verus_keep_ghost)]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum BookingAction {
    Advance,
    Post {
        amount: i128,
        posting_id_valid: bool,
    },
    Void {
        amount: i128,
    },
    Expire,
}

#[cfg(verus_keep_ghost)]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct BookingEvent {
    pub clock: u64,
    pub action: BookingAction,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn expected_decision(
        status: ReservationStatus,
        action: Action,
        now: u64,
        deadline: u64,
        posting_id_valid: bool,
    ) -> Result<ReservationStatus, Refusal> {
        if status != ReservationStatus::Open {
            Err(Refusal::Terminal)
        } else {
            let expired = now >= deadline;
            match action {
                Action::Expire => {
                    if expired {
                        Ok(ReservationStatus::Expired)
                    } else {
                        Err(Refusal::NotExpired)
                    }
                }
                Action::Void => {
                    if expired {
                        Err(Refusal::Expired)
                    } else {
                        Ok(ReservationStatus::Void)
                    }
                }
                Action::Post => {
                    if expired {
                        Err(Refusal::Expired)
                    } else if !posting_id_valid {
                        Err(Refusal::InvalidPostingId)
                    } else {
                        Ok(ReservationStatus::Posted)
                    }
                }
            }
        }
    }

    pub open spec fn expected_finish(
        target: ReservationStatus,
        complete: bool,
    ) -> ReservationStatus {
        if complete { target } else { ReservationStatus::Open }
    }

    pub open spec fn deadline_in_future(now: u64, deadline: u64) -> bool {
        now < deadline
    }

    pub open spec fn valid_leg_remaining(remaining: i128, total: i128) -> bool {
        (remaining >= 0 && total >= 0 && remaining <= total)
            || (remaining >= total && total < 0 && remaining <= 0)
    }

    pub open spec fn valid_leg_slice(remaining: i128, selected: i128) -> bool {
        (selected > 0 && remaining > 0 && selected <= remaining)
            || (selected >= remaining && remaining < 0 && selected < 0)
    }

    pub open spec fn expected_slice_remainder(
        remaining: i128,
        selected: i128,
    ) -> Option<i128> {
        if valid_leg_slice(remaining, selected) {
            Some((remaining as int - selected as int) as i128)
        } else {
            None
        }
    }

    pub open spec fn expected_subtract_remaining(
        remaining: i128,
        selected: i128,
    ) -> Option<i128> {
        if selected == 0 {
            Some(remaining)
        } else {
            expected_slice_remainder(remaining, selected)
        }
    }

    pub open spec fn checked_add_i128(a: i128, b: i128) -> Option<i128> {
        let sum = a as int + b as int;
        if i128::MIN as int <= sum && sum <= i128::MAX as int {
            Some(sum as i128)
        } else {
            None
        }
    }

    pub open spec fn booking_max_u64(a: u64, b: u64) -> u64 {
        if a < b { b } else { a }
    }

    pub(crate) closed spec fn step(
        status: ReservationStatus,
        deadline: u64,
        attempt: (Action, u64, bool, bool),
    ) -> ReservationStatus {
        match expected_decision(status, attempt.0, attempt.1, deadline, attempt.2) {
            Ok(target) => expected_finish(target, attempt.3),
            Err(_) => status,
        }
    }

    pub(crate) closed spec fn run(
        status: ReservationStatus,
        deadline: u64,
        attempts: Seq<(Action, u64, bool, bool)>,
    ) -> ReservationStatus
        decreases attempts.len(),
    {
        if attempts.len() == 0 {
            status
        } else {
            run(step(status, deadline, attempts[0]), deadline, attempts.drop_first())
        }
    }

    pub(crate) closed spec fn successful_closes(
        status: ReservationStatus,
        deadline: u64,
        attempts: Seq<(Action, u64, bool, bool)>,
    ) -> nat
        decreases attempts.len(),
    {
        if attempts.len() == 0 {
            0
        } else {
            let attempt = attempts[0];
            let accepted = expected_decision(status, attempt.0, attempt.1, deadline, attempt.2) is Ok;
            let count = if attempt.3 && accepted { 1nat } else { 0nat };
            count + successful_closes(
                step(status, deadline, attempt), deadline, attempts.drop_first(),
            )
        }
    }

    pub(crate) closed spec fn accepted(action: Action, now: u64, deadline: u64, valid: bool) -> bool {
        expected_decision(ReservationStatus::Open, action, now, deadline, valid) is Ok
    }

    pub open spec fn booking_conserved(s: BookingState) -> bool {
        s.posted >= 0
            && s.held >= 0
            && s.released >= 0
            && s.total >= 0
            && s.posted as int + s.held as int + s.released as int == s.total as int
    }

    pub open spec fn booking_within_capacity(s: BookingState) -> bool {
        0 <= s.total && s.total <= s.capacity
    }

    pub open spec fn booking_terminal(s: BookingState) -> bool {
        s.status == ReservationStatus::Posted
            || s.status == ReservationStatus::Void
            || s.status == ReservationStatus::Expired
    }

    pub open spec fn booking_due(s: BookingState) -> bool {
        s.status == ReservationStatus::Open && s.deadline <= s.now
    }

    pub open(crate) spec fn booking_tick(s: BookingState, e: BookingEvent) -> BookingState {
        let now = booking_max_u64(s.now, e.clock);
        let advanced = BookingState {
            capacity: s.capacity,
            total: s.total,
            posted: s.posted,
            held: s.held,
            released: s.released,
            now,
            deadline: s.deadline,
            status: s.status,
        };
        match e.action {
            BookingAction::Advance => advanced,
            BookingAction::Post { amount, posting_id_valid } => {
                match expected_decision(s.status, Action::Post, now, s.deadline, posting_id_valid) {
                    Ok(target) => match expected_slice_remainder(s.held, amount) {
                        Some(rem) => match checked_add_i128(s.posted, amount) {
                            Some(posted) => BookingState {
                                capacity: s.capacity,
                                total: s.total,
                                posted,
                                held: rem,
                                released: s.released,
                                now,
                                deadline: s.deadline,
                                status: expected_finish(target, rem == 0),
                            },
                            None => advanced,
                        },
                        None => advanced,
                    },
                    Err(_) => advanced,
                }
            }
            BookingAction::Void { amount } => {
                match expected_decision(s.status, Action::Void, now, s.deadline, true) {
                    Ok(target) => match expected_slice_remainder(s.held, amount) {
                        Some(rem) => match checked_add_i128(s.released, amount) {
                            Some(released) => BookingState {
                                capacity: s.capacity,
                                total: s.total,
                                posted: s.posted,
                                held: rem,
                                released,
                                now,
                                deadline: s.deadline,
                                status: expected_finish(target, rem == 0),
                            },
                            None => advanced,
                        },
                        None => advanced,
                    },
                    Err(_) => advanced,
                }
            }
            BookingAction::Expire => {
                match expected_decision(s.status, Action::Expire, now, s.deadline, true) {
                    Ok(target) => match expected_subtract_remaining(s.held, s.held) {
                        Some(rem) => match checked_add_i128(s.released, s.held) {
                            Some(released) => BookingState {
                                capacity: s.capacity,
                                total: s.total,
                                posted: s.posted,
                                held: rem,
                                released,
                                now,
                                deadline: s.deadline,
                                status: expected_finish(target, rem == 0),
                            },
                            None => advanced,
                        },
                        None => advanced,
                    },
                    Err(_) => advanced,
                }
            }
        }
    }

    pub open spec fn booking_fold(
        initial: BookingState,
        events: Seq<BookingEvent>,
    ) -> BookingState
        decreases events.len(),
    {
        if events.len() == 0 {
            initial
        } else {
            booking_tick(booking_fold(initial, events.drop_last()), events.last())
        }
    }

    pub open spec fn booking_fold_closes(
        initial: BookingState,
        events: Seq<BookingEvent>,
    ) -> nat
        decreases events.len(),
    {
        if events.len() == 0 {
            0
        } else {
            let prefix = events.drop_last();
            let prev = booking_fold(initial, prefix);
            let next = booking_tick(prev, events.last());
            let closed_now = if !booking_terminal(prev) && booking_terminal(next) {
                1nat
            } else {
                0nat
            };
            booking_fold_closes(initial, prefix) + closed_now
        }
    }

    pub open spec fn booking_run(
        initial: BookingState,
        events: spec_fn(nat) -> BookingEvent,
        n: nat,
    ) -> BookingState
        decreases n,
    {
        if n == 0 {
            initial
        } else {
            booking_tick(booking_run(initial, events, (n - 1) as nat), events((n - 1) as nat))
        }
    }

    pub open spec fn booking_due_at(
        initial: BookingState,
        events: spec_fn(nat) -> BookingEvent,
        t: nat,
    ) -> bool {
        booking_due(booking_run(initial, events, t))
    }

    pub open spec fn booking_expiry_fired_at(
        initial: BookingState,
        events: spec_fn(nat) -> BookingEvent,
        t: nat,
    ) -> bool {
        booking_due(booking_run(initial, events, t)) && events(t).action == BookingAction::Expire
    }

    pub open spec fn continuously_due_from(
        initial: BookingState,
        events: spec_fn(nat) -> BookingEvent,
        start: nat,
    ) -> bool {
        forall |t: nat| start <= t ==> #[trigger] booking_due_at(initial, events, t)
    }

    pub open spec fn fair_expiry(
        initial: BookingState,
        events: spec_fn(nat) -> BookingEvent,
    ) -> bool {
        forall |start: nat| #[trigger] continuously_due_from(initial, events, start)
            ==> exists |t: nat| start <= t && #[trigger] booking_expiry_fired_at(initial, events, t)
    }

    pub open spec fn due_booking_state(
        capacity: i128,
        total: i128,
        deadline: u64,
    ) -> BookingState {
        BookingState {
            capacity,
            total,
            posted: 0,
            held: total,
            released: 0,
            now: deadline,
            deadline,
            status: ReservationStatus::Open,
        }
    }

    pub open spec fn expiry_schedule(deadline: u64) -> spec_fn(nat) -> BookingEvent {
        |_n: nat| BookingEvent { clock: deadline, action: BookingAction::Expire }
    }

    #[verifier::verify]
    pub(crate) proof fn terminal_status_refuses_every_attempt(
        status: ReservationStatus,
        deadline: u64,
        attempts: Seq<(Action, u64, bool, bool)>,
    )
        requires status != ReservationStatus::Open,
        ensures
            run(status, deadline, attempts) == status,
            successful_closes(status, deadline, attempts) == 0,
        decreases attempts.len(),
    {
        if attempts.len() > 0 {
            let attempt = attempts[0];
            assert(expected_decision(status, attempt.0, attempt.1, deadline, attempt.2) is Err);
            assert(step(status, deadline, attempt) == status);
            terminal_status_refuses_every_attempt(status, deadline, attempts.drop_first());
        }
    }

    #[verifier::verify]
    pub(crate) proof fn one_successful_full_resolution_at_most(
        status: ReservationStatus,
        deadline: u64,
        attempts: Seq<(Action, u64, bool, bool)>,
    )
        ensures successful_closes(status, deadline, attempts) <= 1,
        decreases attempts.len(),
    {
        if attempts.len() > 0 {
            let attempt = attempts[0];
            let decision = expected_decision(status, attempt.0, attempt.1, deadline, attempt.2);
            let next = step(status, deadline, attempt);
            let count = if attempt.3 && decision is Ok { 1nat } else { 0nat };
            assert(successful_closes(status, deadline, attempts)
                == count + successful_closes(next, deadline, attempts.drop_first()));
            if count == 1 {
                assert(attempt.3);
                assert(decision is Ok);
                assert(next != ReservationStatus::Open);
                terminal_status_refuses_every_attempt(next, deadline, attempts.drop_first());
                assert(successful_closes(next, deadline, attempts.drop_first()) == 0);
            } else {
                one_successful_full_resolution_at_most(next, deadline, attempts.drop_first());
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn partial_resolution_preserves_open_right(
        action: Action,
        now: u64,
        deadline: u64,
        valid: bool,
    )
        requires accepted(action, now, deadline, valid),
        ensures step(ReservationStatus::Open, deadline, (action, now, valid, false))
            == ReservationStatus::Open,
    {
        assert(step(ReservationStatus::Open, deadline, (action, now, valid, false))
            == ReservationStatus::Open);
    }

    #[verifier::verify]
    pub(crate) proof fn expiry_and_posting_domains_are_disjoint(
        now: u64,
        deadline: u64,
        valid: bool,
    )
        ensures
            accepted(Action::Expire, now, deadline, valid)
                ==> !accepted(Action::Post, now, deadline, valid)
                    && !accepted(Action::Void, now, deadline, valid),
    {}

    #[verifier::verify]
    pub(crate) proof fn leg_remaining_reflexive(total: i128)
        ensures valid_leg_remaining(total, total),
    {}

    #[verifier::verify]
    pub(crate) proof fn leg_remaining_transitive(rem: i128, mid: i128, total: i128)
        requires
            valid_leg_remaining(rem, mid),
            valid_leg_remaining(mid, total),
        ensures
            valid_leg_remaining(rem, total),
    {}

    #[verifier::verify]
    pub(crate) proof fn slice_remainder_conserves_and_bounds(
        total: i128,
        remaining: i128,
        selected: i128,
        rem: i128,
    )
        requires
            valid_leg_remaining(remaining, total),
            expected_slice_remainder(remaining, selected) == Some(rem),
        ensures
            rem as int + selected as int == remaining as int,
            valid_leg_remaining(rem, remaining),
            valid_leg_remaining(rem, total),
            selected != 0,
            rem == 0 <==> selected == remaining,
    {
        leg_remaining_transitive(rem, remaining, total);
    }

    #[verifier::verify]
    pub(crate) proof fn partial_slice_leaves_open_status(
        action: Action,
        now: u64,
        deadline: u64,
        valid: bool,
        remaining: i128,
        selected: i128,
        rem: i128,
    )
        requires
            accepted(action, now, deadline, valid),
            expected_slice_remainder(remaining, selected) == Some(rem),
            selected != remaining,
        ensures
            rem != 0,
            expected_finish(
                expected_decision(ReservationStatus::Open, action, now, deadline, valid)->Ok_0,
                rem == 0,
            ) == ReservationStatus::Open,
    {}

    #[verifier::verify]
    pub(crate) proof fn reserve_starts_open_and_not_due(now: u64, deadline: u64)
        requires deadline_in_future(now, deadline),
        ensures
            expected_decision(ReservationStatus::Open, Action::Expire, now, deadline, true)
                == Err(Refusal::NotExpired),
            expected_decision(ReservationStatus::Open, Action::Post, now, deadline, true)
                == Ok(ReservationStatus::Posted),
            expected_decision(ReservationStatus::Open, Action::Void, now, deadline, true)
                == Ok(ReservationStatus::Void),
    {}

    #[verifier::verify]
    pub(crate) proof fn booking_tick_conserves(s: BookingState, e: BookingEvent)
        requires booking_conserved(s),
        ensures booking_conserved(booking_tick(s, e)),
    {
        match e.action {
            BookingAction::Advance => {},
            BookingAction::Post { amount, posting_id_valid } => {
                let now = booking_max_u64(s.now, e.clock);
                if expected_decision(s.status, Action::Post, now, s.deadline, posting_id_valid) is Ok {
                    match expected_slice_remainder(s.held, amount) {
                        Some(rem) => {
                            assert(rem as int + amount as int == s.held as int);
                            assert(amount > 0 && rem >= 0);
                            assert(s.posted as int + amount as int <= s.total as int);
                            assert(checked_add_i128(s.posted, amount) is Some);
                        }
                        None => {},
                    }
                }
            }
            BookingAction::Void { amount } => {
                let now = booking_max_u64(s.now, e.clock);
                if expected_decision(s.status, Action::Void, now, s.deadline, true) is Ok {
                    match expected_slice_remainder(s.held, amount) {
                        Some(rem) => {
                            assert(rem as int + amount as int == s.held as int);
                            assert(amount > 0 && rem >= 0);
                            assert(s.released as int + amount as int <= s.total as int);
                            assert(checked_add_i128(s.released, amount) is Some);
                        }
                        None => {},
                    }
                }
            }
            BookingAction::Expire => {
                let now = booking_max_u64(s.now, e.clock);
                if expected_decision(s.status, Action::Expire, now, s.deadline, true) is Ok {
                    assert(expected_subtract_remaining(s.held, s.held) == Some(0i128));
                    assert(s.released as int + s.held as int <= s.total as int);
                    assert(checked_add_i128(s.released, s.held) is Some);
                }
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn booking_tick_preserves_invariants(s: BookingState, e: BookingEvent)
        ensures
            booking_tick(s, e).total == s.total,
            booking_tick(s, e).capacity == s.capacity,
            booking_tick(s, e).deadline == s.deadline,
            s.now <= booking_tick(s, e).now,
    {
        match e.action {
            BookingAction::Advance
            | BookingAction::Post { .. }
            | BookingAction::Void { .. }
            | BookingAction::Expire => {},
        }
    }

    #[verifier::verify]
    pub(crate) proof fn booking_terminal_stays_terminal_and_unchanged(
        s: BookingState,
        e: BookingEvent,
    )
        requires booking_terminal(s),
        ensures
            booking_terminal(booking_tick(s, e)),
            booking_tick(s, e).posted == s.posted,
            booking_tick(s, e).held == s.held,
            booking_tick(s, e).released == s.released,
            booking_tick(s, e).status == s.status,
    {
        match e.action {
            BookingAction::Advance
            | BookingAction::Post { .. }
            | BookingAction::Void { .. }
            | BookingAction::Expire => {},
        }
    }

    #[verifier::verify]
    pub(crate) proof fn booking_partial_post_stays_open(
        s: BookingState,
        amount: i128,
        clock: u64,
    )
        requires
            booking_conserved(s),
            s.status == ReservationStatus::Open,
            booking_max_u64(s.now, clock) < s.deadline,
            0 < amount,
            amount < s.held,
        ensures
            booking_tick(
                s,
                BookingEvent { clock, action: BookingAction::Post { amount, posting_id_valid: true } },
            ).status == ReservationStatus::Open,
            booking_tick(
                s,
                BookingEvent { clock, action: BookingAction::Post { amount, posting_id_valid: true } },
            ).posted as int == s.posted as int + amount as int,
            booking_tick(
                s,
                BookingEvent { clock, action: BookingAction::Post { amount, posting_id_valid: true } },
            ).held as int == s.held as int - amount as int,
            booking_tick(
                s,
                BookingEvent { clock, action: BookingAction::Post { amount, posting_id_valid: true } },
            ).released == s.released,
    {
        let now = booking_max_u64(s.now, clock);
        let event = BookingEvent {
            clock,
            action: BookingAction::Post { amount, posting_id_valid: true },
        };
        assert(expected_decision(s.status, Action::Post, now, s.deadline, true)
            == Ok(ReservationStatus::Posted));
        let rem: i128 = (s.held as int - amount as int) as i128;
        assert(expected_slice_remainder(s.held, amount) == Some(rem));
        assert(rem > 0);
        assert(s.posted as int + amount as int <= s.total as int);
        assert(checked_add_i128(s.posted, amount)
            == Some((s.posted as int + amount as int) as i128));
        assert(expected_finish(ReservationStatus::Posted, rem == 0) == ReservationStatus::Open);
        assert(booking_tick(s, event).status == ReservationStatus::Open);
    }

    #[verifier::verify]
    pub(crate) proof fn booking_partial_void_stays_open(
        s: BookingState,
        amount: i128,
        clock: u64,
    )
        requires
            booking_conserved(s),
            s.status == ReservationStatus::Open,
            booking_max_u64(s.now, clock) < s.deadline,
            0 < amount,
            amount < s.held,
        ensures
            booking_tick(
                s,
                BookingEvent { clock, action: BookingAction::Void { amount } },
            ).status == ReservationStatus::Open,
            booking_tick(
                s,
                BookingEvent { clock, action: BookingAction::Void { amount } },
            ).released as int == s.released as int + amount as int,
            booking_tick(
                s,
                BookingEvent { clock, action: BookingAction::Void { amount } },
            ).held as int == s.held as int - amount as int,
            booking_tick(
                s,
                BookingEvent { clock, action: BookingAction::Void { amount } },
            ).posted == s.posted,
    {
        let now = booking_max_u64(s.now, clock);
        let event = BookingEvent { clock, action: BookingAction::Void { amount } };
        assert(expected_decision(s.status, Action::Void, now, s.deadline, true)
            == Ok(ReservationStatus::Void));
        let rem: i128 = (s.held as int - amount as int) as i128;
        assert(expected_slice_remainder(s.held, amount) == Some(rem));
        assert(rem > 0);
        assert(s.released as int + amount as int <= s.total as int);
        assert(checked_add_i128(s.released, amount)
            == Some((s.released as int + amount as int) as i128));
        assert(expected_finish(ReservationStatus::Void, rem == 0) == ReservationStatus::Open);
        assert(booking_tick(s, event).status == ReservationStatus::Open);
    }

    #[verifier::verify]
    pub(crate) proof fn booking_fold_preserves_invariants(
        initial: BookingState,
        events: Seq<BookingEvent>,
    )
        ensures
            booking_fold(initial, events).total == initial.total,
            booking_fold(initial, events).capacity == initial.capacity,
            booking_fold(initial, events).deadline == initial.deadline,
            initial.now <= booking_fold(initial, events).now,
            booking_within_capacity(initial)
                ==> booking_within_capacity(booking_fold(initial, events)),
        decreases events.len(),
    {
        if events.len() > 0 {
            let prefix = events.drop_last();
            booking_fold_preserves_invariants(initial, prefix);
            booking_tick_preserves_invariants(booking_fold(initial, prefix), events.last());
        }
    }

    #[verifier::verify]
    pub(crate) proof fn booking_fold_conserves(
        initial: BookingState,
        events: Seq<BookingEvent>,
    )
        requires booking_conserved(initial),
        ensures
            booking_conserved(booking_fold(initial, events)),
            booking_fold(initial, events).posted as int
                + booking_fold(initial, events).held as int
                + booking_fold(initial, events).released as int
                == initial.total as int,
            valid_leg_remaining(booking_fold(initial, events).held, initial.total),
            (initial.posted == 0 && initial.released == 0)
                ==> booking_fold(initial, events).posted as int
                    + booking_fold(initial, events).held as int
                    + booking_fold(initial, events).released as int
                    == initial.held as int,
        decreases events.len(),
    {
        booking_fold_preserves_invariants(initial, events);
        if events.len() > 0 {
            let prefix = events.drop_last();
            booking_fold_conserves(initial, prefix);
            booking_tick_conserves(booking_fold(initial, prefix), events.last());
        }
    }

    #[verifier::verify]
    pub(crate) proof fn booking_fold_terminal_unchanged(
        initial: BookingState,
        events: Seq<BookingEvent>,
    )
        requires booking_terminal(initial),
        ensures
            booking_terminal(booking_fold(initial, events)),
            booking_fold(initial, events).posted == initial.posted,
            booking_fold(initial, events).held == initial.held,
            booking_fold(initial, events).released == initial.released,
            booking_fold(initial, events).status == initial.status,
        decreases events.len(),
    {
        if events.len() > 0 {
            let prefix = events.drop_last();
            booking_fold_terminal_unchanged(initial, prefix);
            booking_terminal_stays_terminal_and_unchanged(
                booking_fold(initial, prefix),
                events.last(),
            );
        }
    }

    #[verifier::verify]
    pub(crate) proof fn booking_fold_at_most_one_close(
        initial: BookingState,
        events: Seq<BookingEvent>,
    )
        ensures
            booking_fold_closes(initial, events) <= 1,
            booking_terminal(initial) ==> (
                booking_fold_closes(initial, events) == 0
                    && booking_terminal(booking_fold(initial, events))
            ),
            booking_fold_closes(initial, events) == 1
                ==> booking_terminal(booking_fold(initial, events)),
        decreases events.len(),
    {
        if events.len() > 0 {
            let prefix = events.drop_last();
            let prev = booking_fold(initial, prefix);
            let next = booking_tick(prev, events.last());
            booking_fold_at_most_one_close(initial, prefix);
            if booking_terminal(prev) {
                booking_terminal_stays_terminal_and_unchanged(prev, events.last());
                assert(booking_terminal(next));
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn booking_fold_deadline_expiry_closes(
        initial: BookingState,
        events: Seq<BookingEvent>,
        idx: int,
    )
        requires
            booking_conserved(initial),
            0 <= idx < events.len(),
            events[idx].action == BookingAction::Expire,
            initial.deadline <= events[idx].clock
                || initial.deadline <= booking_fold(initial, events.take(idx)).now,
        ensures
            booking_terminal(booking_fold(initial, events)),
        decreases events.len(),
    {
        let last_idx = events.len() - 1;
        let prefix = events.drop_last();
        if idx < last_idx {
            assert(prefix.len() == last_idx);
            assert(prefix[idx] == events[idx]);
            assert(prefix.take(idx) =~= events.take(idx));
            booking_fold_deadline_expiry_closes(initial, prefix, idx);
            booking_terminal_stays_terminal_and_unchanged(
                booking_fold(initial, prefix),
                events.last(),
            );
        } else {
            assert(idx == last_idx);
            assert(events.take(idx) =~= prefix);
            assert(events.last() == events[idx]);
            let prev = booking_fold(initial, prefix);
            booking_fold_preserves_invariants(initial, prefix);
            booking_fold_conserves(initial, prefix);
            if booking_terminal(prev) {
                booking_terminal_stays_terminal_and_unchanged(prev, events.last());
            } else {
                match prev.status {
                    ReservationStatus::Open => {},
                    ReservationStatus::Posted
                    | ReservationStatus::Void
                    | ReservationStatus::Expired => {},
                }
                let now = booking_max_u64(prev.now, events.last().clock);
                assert(prev.deadline == initial.deadline);
                assert(prev.deadline <= now);
                assert(expected_decision(prev.status, Action::Expire, now, prev.deadline, true)
                    == Ok(ReservationStatus::Expired));
                assert(expected_subtract_remaining(prev.held, prev.held) == Some(0i128));
                assert(prev.released as int + prev.held as int <= prev.total as int);
                assert(checked_add_i128(prev.released, prev.held) is Some);
                assert(booking_tick(prev, events.last()).status == ReservationStatus::Expired);
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn booking_fold_matches_run(
        initial: BookingState,
        events: spec_fn(nat) -> BookingEvent,
        trace: Seq<BookingEvent>,
    )
        requires
            forall |i: int| 0 <= i < trace.len() ==> #[trigger] trace[i] == events(i as nat),
        ensures
            booking_fold(initial, trace) == booking_run(initial, events, trace.len()),
        decreases trace.len(),
    {
        if trace.len() > 0 {
            let prefix = trace.drop_last();
            assert forall |i: int| 0 <= i < prefix.len()
                implies #[trigger] prefix[i] == events(i as nat) by {
                assert(trace[i] == events(i as nat));
            }
            booking_fold_matches_run(initial, events, prefix);
            assert(trace[trace.len() - 1] == events((trace.len() - 1) as nat));
            assert((trace.len() - 1) as nat == prefix.len());
        }
    }

    #[verifier::verify]
    pub(crate) proof fn booking_run_invariants(
        initial: BookingState,
        events: spec_fn(nat) -> BookingEvent,
        n: nat,
    )
        ensures
            booking_run(initial, events, n).total == initial.total,
            booking_run(initial, events, n).capacity == initial.capacity,
            booking_run(initial, events, n).deadline == initial.deadline,
            booking_run(initial, events, n).now <= booking_run(initial, events, n + 1).now,
            booking_within_capacity(initial)
                ==> booking_within_capacity(booking_run(initial, events, n)),
            booking_conserved(initial) ==> (
                booking_conserved(booking_run(initial, events, n))
                    && booking_run(initial, events, n).posted as int
                        + booking_run(initial, events, n).held as int
                        + booking_run(initial, events, n).released as int
                        == initial.total as int
                    && valid_leg_remaining(booking_run(initial, events, n).held, initial.total)
                    && ((initial.posted == 0 && initial.released == 0)
                        ==> booking_run(initial, events, n).posted as int
                            + booking_run(initial, events, n).held as int
                            + booking_run(initial, events, n).released as int
                            == initial.held as int)
            ),
        decreases n,
    {
        if n > 0 {
            let prev_n = (n - 1) as nat;
            booking_run_invariants(initial, events, prev_n);
            let prev = booking_run(initial, events, prev_n);
            let event = events(prev_n);
            booking_tick_preserves_invariants(prev, event);
            if booking_conserved(initial) {
                booking_tick_conserves(prev, event);
            }
        }
        let next_n: nat = n + 1;
        assert((next_n - 1) as nat == n);
        booking_tick_preserves_invariants(booking_run(initial, events, n), events(n));
    }

    #[verifier::verify]
    pub(crate) proof fn booking_run_time_nondecreasing(
        initial: BookingState,
        events: spec_fn(nat) -> BookingEvent,
        first: nat,
        last: nat,
    )
        requires first <= last,
        ensures booking_run(initial, events, first).now <= booking_run(initial, events, last).now,
        decreases last - first,
    {
        if first < last {
            let prev_n = (last - 1) as nat;
            booking_run_time_nondecreasing(initial, events, first, prev_n);
            booking_tick_preserves_invariants(
                booking_run(initial, events, prev_n),
                events(prev_n),
            );
        }
    }

    #[verifier::verify]
    pub(crate) proof fn booking_expiry_finishes_fair_run(
        initial: BookingState,
        events: spec_fn(nat) -> BookingEvent,
        deadline_step: nat,
    )
        requires
            booking_conserved(initial),
            fair_expiry(initial, events),
            initial.deadline <= booking_run(initial, events, deadline_step).now,
        ensures
            exists |n: nat| #[trigger] booking_terminal(booking_run(initial, events, n)),
    {
        if !exists |n: nat| #[trigger] booking_terminal(booking_run(initial, events, n)) {
            assert forall |t: nat| deadline_step <= t
                implies #[trigger] booking_due_at(initial, events, t) by {
                let s = booking_run(initial, events, t);
                assert(!booking_terminal(s));
                match s.status {
                    ReservationStatus::Open => {},
                    ReservationStatus::Posted
                    | ReservationStatus::Void
                    | ReservationStatus::Expired => {},
                }
                assert(s.status == ReservationStatus::Open);
                booking_run_invariants(initial, events, t);
                booking_run_time_nondecreasing(initial, events, deadline_step, t);
                assert(s.deadline == initial.deadline);
                assert(s.deadline <= s.now);
                assert(booking_due(s));
            }
            assert(continuously_due_from(initial, events, deadline_step));
            assert(exists |t: nat| deadline_step <= t
                && #[trigger] booking_expiry_fired_at(initial, events, t));
            let fired_at = choose |t: nat| deadline_step <= t
                && #[trigger] booking_expiry_fired_at(initial, events, t);
            let s_at = booking_run(initial, events, fired_at);
            let e_at = events(fired_at);
            booking_run_invariants(initial, events, fired_at);
            let next_n: nat = fired_at + 1;
            assert((next_n - 1) as nat == fired_at);
            assert(booking_run(initial, events, next_n) == booking_tick(s_at, e_at));
            let now = booking_max_u64(s_at.now, e_at.clock);
            assert(now >= s_at.now);
            assert(now >= s_at.deadline);
            assert(s_at.status == ReservationStatus::Open);
            assert(e_at.action == BookingAction::Expire);
            assert(expected_decision(s_at.status, Action::Expire, now, s_at.deadline, true)
                == Ok(ReservationStatus::Expired));
            assert(s_at.held >= 0 && s_at.released >= 0);
            assert(s_at.released as int + s_at.held as int <= s_at.total as int);
            assert(expected_subtract_remaining(s_at.held, s_at.held) == Some(0i128));
            assert(checked_add_i128(s_at.released, s_at.held) is Some);
            assert(booking_tick(s_at, e_at).status == ReservationStatus::Expired);
            assert(booking_terminal(booking_run(initial, events, next_n)));
        }
    }

    #[verifier::verify]
    pub(crate) proof fn booking_nonvacuous_fair_expiry(
        capacity: i128,
        total: i128,
        deadline: u64,
    )
        requires
            0 < total,
            total <= capacity,
        ensures
            booking_conserved(due_booking_state(capacity, total, deadline)),
            booking_within_capacity(due_booking_state(capacity, total, deadline)),
            0 < due_booking_state(capacity, total, deadline).held,
            fair_expiry(due_booking_state(capacity, total, deadline), expiry_schedule(deadline)),
            booking_terminal(booking_run(
                due_booking_state(capacity, total, deadline),
                expiry_schedule(deadline),
                1,
            )),
    {
        let s0 = due_booking_state(capacity, total, deadline);
        let events = expiry_schedule(deadline);
        assert forall |start: nat| #[trigger] continuously_due_from(s0, events, start)
            implies exists |t: nat| start <= t
                && #[trigger] booking_expiry_fired_at(s0, events, t) by {
            assert(booking_due_at(s0, events, start));
            assert(events(start) == BookingEvent {
                clock: deadline,
                action: BookingAction::Expire,
            });
            assert(booking_expiry_fired_at(s0, events, start));
        }
        assert(booking_run(s0, events, 0) == s0);
        assert(booking_run(s0, events, 1) == booking_tick(s0, events(0)));
        assert(events(0) == BookingEvent { clock: deadline, action: BookingAction::Expire });
        assert(booking_tick(s0, events(0)).status == ReservationStatus::Expired);
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures result == expected_decision(status, action, now, deadline, posting_id_valid),
))]
pub(crate) const fn decide(
    status: ReservationStatus,
    action: Action,
    now: u64,
    deadline: u64,
    posting_id_valid: bool,
) -> Result<ReservationStatus, Refusal> {
    if !matches!(status, ReservationStatus::Open) {
        return Err(Refusal::Terminal);
    }
    let expired = now >= deadline;
    match action {
        Action::Expire => {
            if expired {
                Ok(ReservationStatus::Expired)
            } else {
                Err(Refusal::NotExpired)
            }
        }
        Action::Void => {
            if expired {
                Err(Refusal::Expired)
            } else {
                Ok(ReservationStatus::Void)
            }
        }
        Action::Post => {
            if expired {
                Err(Refusal::Expired)
            } else if !posting_id_valid {
                Err(Refusal::InvalidPostingId)
            } else {
                Ok(ReservationStatus::Posted)
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures result == expected_finish(target, complete),
))]
pub(crate) const fn finish(target: ReservationStatus, complete: bool) -> ReservationStatus {
    if complete {
        target
    } else {
        ReservationStatus::Open
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures result == deadline_in_future(now, deadline),
))]
pub(crate) const fn reserve_deadline_valid(now: u64, deadline: u64) -> bool {
    now < deadline
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures result == valid_leg_remaining(remaining, total),
))]
pub(crate) const fn leg_remaining_valid(remaining: i128, total: i128) -> bool {
    (remaining >= 0_i128 && total >= 0_i128 && remaining <= total)
        || (remaining >= total && total < 0_i128 && remaining <= 0_i128)
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures
        result == expected_slice_remainder(remaining, selected),
        result matches Some(rem) ==> rem as int + selected as int == remaining as int
            && valid_leg_remaining(rem, remaining)
            && (rem == 0 <==> selected == remaining),
))]
pub(crate) const fn slice_remainder(remaining: i128, selected: i128) -> Option<i128> {
    let valid = (selected > 0_i128 && remaining > 0_i128 && selected <= remaining)
        || (selected >= remaining && remaining < 0_i128 && selected < 0_i128);
    if valid {
        remaining.checked_sub(selected)
    } else {
        None
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures
        result == expected_subtract_remaining(remaining, selected),
        result matches Some(rem) ==> rem as int + selected as int == remaining as int
            && valid_leg_remaining(rem, remaining),
))]
pub(crate) const fn subtract_remaining(remaining: i128, selected: i128) -> Option<i128> {
    if selected == 0_i128 {
        Some(remaining)
    } else {
        slice_remainder(remaining, selected)
    }
}
