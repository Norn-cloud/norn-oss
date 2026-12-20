#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[path = "../../crates/norn-kernel/src/quantity/resolution_core.rs"]
mod resolution_core;

use resolution_core::{
    Action, BookingAction, BookingEvent, BookingState, ReservationStatus, booking_conserved,
    booking_due, booking_expiry_finishes_fair_run, booking_fold, booking_fold_at_most_one_close,
    booking_fold_closes, booking_fold_conserves, booking_fold_deadline_expiry_closes,
    booking_fold_matches_run, booking_fold_preserves_invariants, booking_max_u64,
    booking_nonvacuous_fair_expiry, booking_partial_post_stays_open,
    booking_partial_void_stays_open, booking_run, booking_terminal,
    booking_terminal_stays_terminal_and_unchanged, booking_tick, booking_tick_conserves,
    booking_tick_preserves_invariants, booking_within_capacity, deadline_in_future, decide,
    due_booking_state, expiry_schedule, fair_expiry, finish, leg_remaining_valid,
    reserve_deadline_valid, slice_remainder, subtract_remaining, valid_leg_remaining,
};
use vstd::prelude::*;

verus! {
    #[verifier::verify]
    fn booking_open(
        capacity: i128,
        total: i128,
        now: u64,
        deadline: u64,
    ) -> (result: Option<BookingState>)
        ensures
            result.is_some()
                <==> (0 < total && total <= capacity && deadline_in_future(now, deadline)),
            result matches Some(s) ==> booking_conserved(s)
                && booking_within_capacity(s)
                && s.status == ReservationStatus::Open
                && s.posted == 0
                && s.released == 0
                && s.held == total
                && s.total == total
                && s.capacity == capacity
                && s.now == now
                && s.deadline == deadline
                && !booking_due(s),
    {
        if total <= 0_i128 || !leg_remaining_valid(total, capacity) {
            return None;
        }
        if !reserve_deadline_valid(now, deadline) {
            return None;
        }
        Some(BookingState {
            capacity,
            total,
            posted: 0_i128,
            held: total,
            released: 0_i128,
            now,
            deadline,
            status: ReservationStatus::Open,
        })
    }

    #[verifier::verify]
    fn booking_with(
        state: BookingState,
        now: u64,
        posted: i128,
        held: i128,
        released: i128,
        status: ReservationStatus,
    ) -> (result: BookingState)
        ensures
            result == (BookingState {
                capacity: state.capacity,
                total: state.total,
                posted,
                held,
                released,
                now,
                deadline: state.deadline,
                status,
            }),
    {
        BookingState {
            capacity: state.capacity,
            total: state.total,
            posted,
            held,
            released,
            now,
            deadline: state.deadline,
            status,
        }
    }

    #[verifier::verify]
    fn booking_step(state: BookingState, event: BookingEvent) -> (next: BookingState)
        ensures
            next == booking_tick(state, event),
            booking_conserved(state) ==> booking_conserved(next),
            booking_within_capacity(state) ==> booking_within_capacity(next),
            state.now <= next.now,
            next.total == state.total,
            next.capacity == state.capacity,
            next.deadline == state.deadline,
            booking_terminal(state) ==> (
                booking_terminal(next)
                    && next.posted == state.posted
                    && next.held == state.held
                    && next.released == state.released
                    && next.status == state.status
            ),
    {
        let now = if state.now < event.clock { event.clock } else { state.now };
        let advanced = booking_with(state, now, state.posted, state.held, state.released, state.status);
        let next = match event.action {
            BookingAction::Advance => advanced,
            BookingAction::Post { amount, posting_id_valid } => {
                match decide(state.status, Action::Post, now, state.deadline, posting_id_valid) {
                    Ok(target) => match slice_remainder(state.held, amount) {
                        Some(rem) => match state.posted.checked_add(amount) {
                            Some(posted) => booking_with(
                                state, now, posted, rem, state.released, finish(target, rem == 0_i128),
                            ),
                            None => advanced,
                        },
                        None => advanced,
                    },
                    Err(_) => advanced,
                }
            }
            BookingAction::Void { amount } => {
                match decide(state.status, Action::Void, now, state.deadline, true) {
                    Ok(target) => match slice_remainder(state.held, amount) {
                        Some(rem) => match state.released.checked_add(amount) {
                            Some(released) => booking_with(
                                state, now, state.posted, rem, released, finish(target, rem == 0_i128),
                            ),
                            None => advanced,
                        },
                        None => advanced,
                    },
                    Err(_) => advanced,
                }
            }
            BookingAction::Expire => {
                match decide(state.status, Action::Expire, now, state.deadline, true) {
                    Ok(target) => match subtract_remaining(state.held, state.held) {
                        Some(rem) => match state.released.checked_add(state.held) {
                            Some(released) => booking_with(
                                state, now, state.posted, rem, released, finish(target, rem == 0_i128),
                            ),
                            None => advanced,
                        },
                        None => advanced,
                    },
                    Err(_) => advanced,
                }
            }
        };
        proof {
            if booking_conserved(state) {
                booking_tick_conserves(state, event);
            }
            booking_tick_preserves_invariants(state, event);
            if booking_terminal(state) {
                booking_terminal_stays_terminal_and_unchanged(state, event);
            }
        }
        next
    }

    #[verifier::verify]
    fn booking_run_trace(
        initial: BookingState,
        events: &[BookingEvent],
    ) -> (final_state: BookingState)
        ensures
            final_state == booking_fold(initial, events@),
            booking_conserved(initial) ==> (
                booking_conserved(final_state)
                    && final_state.posted as int
                        + final_state.held as int
                        + final_state.released as int
                        == initial.total as int
                    && valid_leg_remaining(final_state.held, initial.total)
                    && ((initial.posted == 0 && initial.released == 0)
                        ==> final_state.posted as int
                            + final_state.held as int
                            + final_state.released as int
                            == initial.held as int)
            ),
            booking_within_capacity(initial) ==> booking_within_capacity(final_state),
            initial.now <= final_state.now,
            final_state.total == initial.total,
            final_state.capacity == initial.capacity,
            final_state.deadline == initial.deadline,
            booking_fold_closes(initial, events@) <= 1,
    {
        let mut current = initial;
        let mut i: usize = 0;
        while i < events.len()
            invariant
                i <= events.len(),
                current == booking_fold(initial, events@.take(i as int)),
            decreases events.len() - i,
        {
            current = booking_step(current, events[i]);
            proof {
                let next_prefix = events@.take(i as int + 1);
                assert(next_prefix.len() == i as int + 1);
                assert(next_prefix.drop_last() =~= events@.take(i as int));
                assert(next_prefix.last() == events@[i as int]);
                assert(booking_fold(initial, next_prefix)
                    == booking_tick(
                        booking_fold(initial, events@.take(i as int)),
                        events@[i as int],
                    ));
            }
            i += 1;
        }
        proof {
            assert(events@.take(events@.len() as int) =~= events@);
            booking_fold_preserves_invariants(initial, events@);
            if booking_conserved(initial) {
                booking_fold_conserves(initial, events@);
            }
            booking_fold_at_most_one_close(initial, events@);
        }
        current
    }

    spec fn opened_booking_state(
        capacity: i128,
        total: i128,
        now: u64,
        deadline: u64,
    ) -> BookingState {
        BookingState {
            capacity,
            total,
            posted: 0,
            held: total,
            released: 0,
            now,
            deadline,
            status: ReservationStatus::Open,
        }
    }

    #[verifier::verify]
    proof fn booking_history_conserves_initial_hold(
        capacity: i128,
        total: i128,
        now: u64,
        deadline: u64,
        events: Seq<BookingEvent>,
    )
        requires
            0 < total,
            total <= capacity,
            deadline_in_future(now, deadline),
        ensures
            booking_conserved(booking_fold(opened_booking_state(capacity, total, now, deadline), events)),
            booking_within_capacity(booking_fold(opened_booking_state(capacity, total, now, deadline), events)),
            booking_fold(opened_booking_state(capacity, total, now, deadline), events).posted as int
                + booking_fold(opened_booking_state(capacity, total, now, deadline), events).held as int
                + booking_fold(opened_booking_state(capacity, total, now, deadline), events).released as int
                == opened_booking_state(capacity, total, now, deadline).held as int,
            valid_leg_remaining(
                booking_fold(opened_booking_state(capacity, total, now, deadline), events).held,
                opened_booking_state(capacity, total, now, deadline).total,
            ),
            booking_fold_closes(opened_booking_state(capacity, total, now, deadline), events) <= 1,
    {
        let initial = opened_booking_state(capacity, total, now, deadline);
        booking_fold_preserves_invariants(initial, events);
        booking_fold_conserves(initial, events);
        booking_fold_at_most_one_close(initial, events);
    }

    #[verifier::verify]
    proof fn booking_partial_resolutions_stay_open(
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
                BookingEvent {
                    clock,
                    action: BookingAction::Post { amount, posting_id_valid: true },
                },
            ).status == ReservationStatus::Open,
            booking_tick(
                s,
                BookingEvent {
                    clock,
                    action: BookingAction::Post { amount, posting_id_valid: true },
                },
            ).posted as int == s.posted as int + amount as int,
            booking_tick(
                s,
                BookingEvent {
                    clock,
                    action: BookingAction::Post { amount, posting_id_valid: true },
                },
            ).held as int == s.held as int - amount as int,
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
    {
        booking_partial_post_stays_open(s, amount, clock);
        booking_partial_void_stays_open(s, amount, clock);
    }

    #[verifier::verify]
    proof fn booking_deadline_expiry_terminates_trace(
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
            booking_conserved(booking_fold(initial, events)),
    {
        booking_fold_deadline_expiry_closes(initial, events, idx);
        booking_fold_conserves(initial, events);
    }

    #[verifier::verify]
    proof fn booking_fair_expiry_terminates_schedule(
        initial: BookingState,
        events: spec_fn(nat) -> BookingEvent,
        deadline_step: nat,
        capacity: i128,
        total: i128,
        deadline: u64,
        prefix: Seq<BookingEvent>,
    )
        requires
            booking_conserved(initial),
            fair_expiry(initial, events),
            initial.deadline <= booking_run(initial, events, deadline_step).now,
            0 < total,
            total <= capacity,
            forall |i: int| 0 <= i < prefix.len() ==> #[trigger] prefix[i] == events(i as nat),
        ensures
            exists |n: nat| #[trigger] booking_terminal(booking_run(initial, events, n)),
            booking_fold(initial, prefix) == booking_run(initial, events, prefix.len()),
            fair_expiry(due_booking_state(capacity, total, deadline), expiry_schedule(deadline)),
            booking_terminal(booking_run(
                due_booking_state(capacity, total, deadline),
                expiry_schedule(deadline),
                1,
            )),
    {
        booking_expiry_finishes_fair_run(initial, events, deadline_step);
        booking_fold_matches_run(initial, events, prefix);
        booking_nonvacuous_fair_expiry(capacity, total, deadline);
    }
}
