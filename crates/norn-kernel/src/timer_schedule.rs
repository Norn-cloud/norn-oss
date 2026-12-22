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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimerDeadline<'a> {
    pub due: u64,
    pub id: &'a str,
}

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

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    match r {
        None => now == u64::MAX || now as int >= since as int + window as int,
        Some(at) => {
            &&& at > now
            &&& at as int <= since as int + window as int
            &&& pause > 0 ==> at as int <= now as int + pause as int
        },
    },
))]
pub const fn hold_retry(now: u64, since: u64, window: u64, pause: u64) -> Option<u64> {
    let end = match since.checked_add(window) {
        Some(at) => at,
        None => u64::MAX,
    };
    if now >= end {
        return None;
    }
    let step = if pause == 0 { 1 } else { pause };
    match now.checked_add(step) {
        Some(at) if at < end => Some(at),
        None | Some(_) => Some(end),
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    check_every == None ==> r == next,
    match next { Some(due) => r != None && r->0 <= due, None => true },
    match check_every {
        Some(every) => r != None && r->0 as int <= now as int + every as int,
        None => true,
    },
    r == None ==> next == None && check_every == None,
))]
pub const fn timer_wake(now: u64, next: Option<u64>, check_every: Option<u64>) -> Option<u64> {
    let check = match check_every {
        Some(every) => match now.checked_add(every) {
            Some(at) => Some(at),
            None => Some(u64::MAX),
        },
        None => None,
    };
    earliest(next, check)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    match next { Some(at) => r != None && r->0 <= at, None => true },
    match requested { Some(at) => r != None && r->0 <= at, None => true },
    match stored { Some(at) => r != None && r->0 <= at, None => true },
    r == next || r == requested || r == stored,
))]
pub const fn alarm_after_firing(
    next: Option<u64>,
    requested: Option<u64>,
    stored: Option<u64>,
) -> Option<u64> {
    earliest(earliest(next, requested), stored)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r >= wall,
    r >= anchor,
    r == wall || r as int <= anchor as int + elapsed as int / 2,
    r == u64::MAX || r as int >= anchor as int + elapsed as int / 2,
))]
pub const fn steady_now(wall: u64, anchor: u64, elapsed: u64) -> u64 {
    let half = match elapsed.checked_div(2) {
        Some(half) => half,
        None => 0,
    };
    let slow = match anchor.checked_add(half) {
        Some(at) => at,
        None => u64::MAX,
    };
    if wall >= slow { wall } else { slow }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r as int == effective_now_spec(sample, floor),
    r >= sample,
    r >= floor,
))]
pub const fn effective_now(sample: u64, floor: u64) -> u64 {
    if sample < floor { floor } else { sample }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    deadline_spec(sample, floor, after_millis, r),
))]
pub const fn deadline(sample: u64, floor: u64, after_millis: u64) -> Option<u64> {
    effective_now(sample, floor).checked_add(after_millis)
}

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
