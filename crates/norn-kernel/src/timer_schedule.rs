#![doc = " Pure timer ordering and deadline arithmetic; the cell owns persistence and authority."]
#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn first_wake(left: Option<u64>, right: Option<u64>, wake: Option<u64>) -> bool {
        match wake {
            None => left == None && right == None,
            Some(at) => (wake == left || wake == right)
                && (match left { Some(l) => at <= l, None => true })
                && (match right { Some(r) => at <= r, None => true }),
        }
    }

    pub open spec fn effective_now_spec(sample: u64, floor: u64) -> int {
        if sample < floor { floor as int } else { sample as int }
    }

    pub open spec fn deadline_spec(
        sample: u64,
        floor: u64,
        after_millis: u64,
        result: Option<u64>,
    ) -> bool {
        let now = effective_now_spec(sample, floor);
        match result {
            Some(due) => due as int == now + after_millis as int && due as int >= now,
            None => now + after_millis as int > u64::MAX as int,
        }
    }

    proof fn deadline_never_wraps_or_precedes_floor(
        sample: u64,
        floor: u64,
        delay: u64,
        now: u64,
        result: Option<u64>,
    )
        requires
            now as int == effective_now_spec(sample, floor),
            deadline_spec(sample, floor, delay, result),
        ensures
            now >= floor && now >= sample,
            match result {
                Some(due) => due >= now && due - now == delay,
                None => delay > u64::MAX - now,
            },
    {}

    #[doc = " Scheduling the same delay at a later clock sample cannot create an"]
    #[doc = " earlier deadline when both additions are representable."]
    proof fn fixed_delay_preserves_deadline_order(
        earlier_sample: u64,
        later_sample: u64,
        floor: u64,
        delay: u64,
        earlier_due: u64,
        later_due: u64,
    )
        requires
            earlier_sample <= later_sample,
            deadline_spec(earlier_sample, floor, delay, Some(earlier_due)),
            deadline_spec(later_sample, floor, delay, Some(later_due)),
        ensures earlier_due <= later_due,
    {}

    proof fn due_survives_clock_rollback(due: u64, previous: u64, sample: u64, floor: u64)
        requires due <= previous, previous <= floor,
        ensures due <= effective_now_spec(sample, floor),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (due <= sample || due <= floor),
))]
const fn eligible(due: u64, sample: u64, floor: u64) -> bool {
    due <= effective_now(sample, floor)
}

#[doc = " The durable ordering fields of a pending timer. One incarnation per id is live."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimerDeadline<'a> {
    #[doc = " Absolute logical deadline in milliseconds."]
    pub due: u64,
    #[doc = " Stable timer identity, compared by UTF-8 bytes."]
    pub id: &'a str,
}

#[doc = " A failure counts against this incarnation only. A saturated count never wraps."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r >= 1,
    match previous {
        None => r == 1,
        Some((generation, count)) => {
            if generation != incarnation { r == 1 }
            else if count == u32::MAX { r == u32::MAX }
            else { r as int == count as int + 1 }
        },
    },
))]
pub const fn retry_attempt(incarnation: u64, previous: Option<(u64, u32)>) -> u32 {
    match previous {
        Some((generation, count)) if generation == incarnation => {
            let Some(next) = count.checked_add(1) else {
                return u32::MAX;
            };
            next
        }
        None | Some(_) => 1,
    }
}

#[doc = " One exponential retry step, capped even if the mathematical sum overflows."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r <= cap,
    delay <= cap ==> r >= delay,
    if (delay as int + delay as int) < cap as int {
        r as int == delay as int + delay as int
    } else {
        r == cap
    },
))]
pub const fn double_backoff(delay: u64, cap: u64) -> u64 {
    match delay.checked_add(delay) {
        Some(sum) if sum < cap => sum,
        None | Some(_) => cap,
    }
}

#[doc = " A retry defers precisely the incarnation that failed. A stale record"]
#[doc = " cannot postpone a new item that reused its key."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r >= due,
    match retry {
        None => r == due,
        Some((generation, at)) => {
            if generation == incarnation {
                r >= at && (r == due || r == at)
            } else {
                r == due
            }
        },
    },
))]
pub const fn retry_deadline(due: u64, incarnation: u64, retry: Option<(u64, u64)>) -> u64 {
    match retry {
        Some((generation, at)) if generation == incarnation && at > due => at,
        None | Some(_) => due,
    }
}

#[doc = " Combine independent wake requests without inventing a deadline or delaying either one."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures first_wake(left, right, r),))]
pub const fn earliest(left: Option<u64>, right: Option<u64>) -> Option<u64> {
    match (left, right) {
        (Some(a), Some(b)) => {
            if a <= b {
                left
            } else {
                right
            }
        }
        (Some(_), None) => left,
        (None, _) => right,
    }
}

#[doc = " Bound the dispatched prefix and retain an immediate wake for any overflow."]
#[doc = " The host probes one extra item, so the count may be a lower bound."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r.0 <= available,
    r.0 <= budget,
    r.0 == available || r.0 == budget,
    r.1 == (r.0 < available),
    available > 0 && budget > 0 ==> r.0 > 0,
))]
pub const fn dispatch_window(available: usize, budget: usize) -> (usize, bool) {
    if available > budget {
        (budget, true)
    } else {
        (available, false)
    }
}

#[doc = " A truncated batch needs an immediate continuation. Otherwise wake for"]
#[doc = " the first outstanding deadline, including an unfinished history scrub."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    more ==> r == Some(now),
    !more ==> first_wake(pending, scrub, r),
))]
pub const fn wake_after_turn(
    now: u64,
    more: bool,
    pending: Option<u64>,
    scrub: Option<u64>,
) -> Option<u64> {
    if more {
        Some(now)
    } else {
        earliest(pending, scrub)
    }
}

#[doc = " FLOW-TIME-1: a backwards clock sample never precedes the persisted floor."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r as int == effective_now_spec(sample, floor),
    r >= sample,
    r >= floor,
))]
pub const fn effective_now(sample: u64, floor: u64) -> u64 {
    if sample < floor { floor } else { sample }
}

#[doc = " FLOW-TIME-1: schedule relative to trusted logical time, refusing overflow."]
#[doc = ""]
#[doc = " `None` must refuse the whole scheduling commit, never clamp the deadline."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    deadline_spec(sample, floor, after_millis, r),
))]
pub const fn deadline(sample: u64, floor: u64, after_millis: u64) -> Option<u64> {
    effective_now(sample, floor).checked_add(after_millis)
}

#[doc = " FLOW-ORDER-1: select the least eligible `(due, id)` independently of input order."]
#[doc = ""]
#[doc = " Selection neither consumes the timer nor grants authority. The caller must"]
#[doc = " fence its incarnation and consume it atomically with the governed action."]
#[must_use]
pub fn next_due<'a, 'id>(
    timers: &'a [TimerDeadline<'id>],
    sample: u64,
    floor: u64,
) -> Option<&'a TimerDeadline<'id>> {
    timers
        .iter()
        .filter(|timer| eligible(timer.due, sample, floor))
        .min_by_key(|timer| (timer.due, timer.id))
}
