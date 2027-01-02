#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Aim {
    Toward,
    Back,
    Open,
    TooFar,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn aim_spec(now: u64, open: Option<u64>, limit: u64, to: u64) -> Aim {
        if to < now {
            Aim::Back
        } else if to == now {
            Aim::Toward
        } else if open matches Some(target) && to < target {
            Aim::Open
        } else if to > limit {
            Aim::TooFar
        } else {
            Aim::Toward
        }
    }

    pub(crate) closed spec fn reached_spec(now: u64, due: u64) -> u64 {
        if due > now { due } else { now }
    }

    pub(crate) closed spec fn time_after(from: u64, dues: Seq<u64>) -> u64
        decreases dues.len()
    {
        if dues.len() == 0 {
            from
        } else {
            reached_spec(time_after(from, dues.drop_last()), dues.last())
        }
    }

    proof fn time_moves_forward_and_stops_at_the_target(from: u64, dues: Seq<u64>, target: u64)
        requires
            from <= target,
            forall|i: int| 0 <= i < dues.len() ==> #[trigger] dues[i] <= target,
        ensures
            from <= time_after(from, dues) <= target,
            forall|i: int| 0 <= i < dues.len() ==> #[trigger] dues[i] <= time_after(from, dues),
        decreases dues.len(),
    {
        if dues.len() > 0 {
            let before = dues.drop_last();
            assert forall|i: int| 0 <= i < before.len() implies #[trigger] before[i] <= target by {
                assert(before[i] == dues[i]);
            }
            time_moves_forward_and_stops_at_the_target(from, before, target);
            assert forall|i: int| 0 <= i < dues.len() implies #[trigger] dues[i] <= time_after(from, dues) by {
                if i < before.len() {
                    assert(before[i] == dues[i]);
                }
            }
        }
    }

    proof fn a_timer_runs_at_its_own_time(from: u64, dues: Seq<u64>, next: u64)
        requires
            from <= next,
            forall|i: int| 0 <= i < dues.len() ==> #[trigger] dues[i] <= next,
        ensures time_after(from, dues.push(next)) == next,
    {
        time_moves_forward_and_stops_at_the_target(from, dues, next);
        assert(dues.push(next).drop_last() =~= dues);
    }

    pub(crate) closed spec fn tried_after(asked: Seq<(u64, Set<int>)>) -> (Option<u64>, Set<int>)
        decreases asked.len()
    {
        if asked.len() == 0 {
            (None, Set::empty())
        } else {
            let (last, tried) = tried_after(asked.drop_last());
            let (to, refused) = asked.last();
            (Some(to), if last != Some(to) { refused } else { tried.union(refused) })
        }
    }

    proof fn asking_again_never_forgets_a_tried_timer(asked: Seq<(u64, Set<int>)>, again: Set<int>)
        requires asked.len() > 0,
        ensures tried_after(asked).1.subset_of(tried_after(asked.push((asked.last().0, again))).1),
    {
        assert(asked.push((asked.last().0, again)).drop_last() =~= asked);
    }

    proof fn only_a_target_within_the_limit_is_taken(now: u64, open: Option<u64>, limit: u64, to: u64)
        ensures
            aim_spec(now, open, limit, to) is Toward ==> to == now || now < to <= limit,
            aim_spec(now, open, limit, to) is Toward && open is Some ==> to == now || open->0 <= to,
            aim_spec(now, open, limit, now) is Toward,
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == aim_spec(now, open, limit, to)))]
pub(crate) const fn aim(now: u64, open: Option<u64>, limit: u64, to: u64) -> Aim {
    if to < now {
        return Aim::Back;
    }
    if to == now {
        return Aim::Toward;
    }
    match open {
        Some(target) if to < target => Aim::Open,
        Some(_) | None => {
            if to > limit {
                Aim::TooFar
            } else {
                Aim::Toward
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == reached_spec(now, due),
    r >= now,
    r >= due,
    r == now || r == due,
))]
pub(crate) const fn reached(now: u64, due: u64) -> u64 {
    if due > now { due } else { now }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (last != Some(to)),
))]
pub(crate) const fn tries_again(last: Option<u64>, to: u64) -> bool {
    match last {
        Some(target) => target != to,
        None => true,
    }
}
