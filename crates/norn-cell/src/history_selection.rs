#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn select_known_spec(
        cutoff: u64,
        selected: Option<u64>,
        version: u64,
        recorded_at: u64,
    ) -> Option<u64> {
        if recorded_at <= cutoff {
            match selected {
                Some(prior) => if prior >= version { Some(prior) } else { Some(version) },
                None => Some(version),
            }
        } else {
            selected
        }
    }

    pub(crate) closed spec fn receipt_last_spec(first: u64, count: u64, result: Option<u64>) -> bool {
        let wide = first as int - 1 + count as int;
        match result {
            Some(last) => first >= 1 && wide <= u64::MAX as int && last as int == wide,
            None => first == 0 || wide > u64::MAX as int,
        }
    }

    pub(crate) closed spec fn next_known_spec(
        old_frontier: u64,
        old_clock: u64,
        new_frontier: u64,
        new_clock: u64,
    ) -> bool {
        new_frontier >= old_frontier
            && new_frontier as int <= old_frontier as int + 1
            && new_clock >= old_clock
    }

    pub(crate) closed spec fn next_visible_spec(
        old_frontier: u64,
        old_clock: u64,
        next_frontier: Option<u64>,
        new_frontier: u64,
        new_clock: u64,
    ) -> bool {
        new_clock >= old_clock
            && (new_frontier == old_frontier
                || match next_frontier {
                    Some(expected) => expected > old_frontier && new_frontier == expected,
                    None => false,
                })
    }

    proof fn selection_commutes_and_future_knowledge_preserves_old_answers(
        cutoff: u64,
        a: u64,
        a_at: u64,
        b: u64,
        b_at: u64,
    )
        ensures
            ({
                let old = select_known_spec(cutoff, None, a, a_at);
                let forward = select_known_spec(cutoff, old, b, b_at);
                let reverse = select_known_spec(
                    cutoff,
                    select_known_spec(cutoff, None, b, b_at),
                    a,
                    a_at,
                );
                forward == reverse
                    && (a_at > cutoff ==> old is None)
                    && (a_at <= cutoff ==> old == Some(a))
                    && (b_at > cutoff ==> forward == old)
            }),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == select_known_spec(cutoff, selected, version, recorded_at),
))]
pub(crate) const fn select_known_version(
    cutoff: u64,
    selected: Option<u64>,
    version: u64,
    recorded_at: u64,
) -> Option<u64> {
    if recorded_at <= cutoff {
        match selected {
            Some(prior) if prior >= version => Some(prior),
            Some(_) | None => Some(version),
        }
    } else {
        selected
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result.is_some() <==> (chain@.len() > 0 && chain@.last()@ == requested@),
    result.is_some() ==> result.unwrap()@ == chain@[0]@,
))]
pub(crate) fn storage_root<'a>(requested: &str, chain: &'a [String]) -> Option<&'a str> {
    if chain.last()?.as_str() != requested {
        return None;
    }
    Some(chain.first()?.as_str())
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == match raw {
        None => Some(0u64),
        Some(stored) => if 0 <= stored <= limit { Some(stored as u64) } else { None },
    },
))]
pub(crate) fn decode_high_water(raw: Option<i64>, limit: i64) -> Option<u64> {
    match raw {
        None => Some(0_u64),
        Some(stored) if stored <= limit => u64::try_from(stored).ok(),
        Some(_) => None,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    receipt_last_spec(first, count, r),
))]
pub(crate) const fn receipt_last_sequence(first: u64, count: u64) -> Option<u64> {
    match first.checked_sub(1_u64) {
        Some(prior) => prior.checked_add(count),
        None => None,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == next_known_spec(old_frontier, old_clock, new_frontier, new_clock),
))]
pub(crate) const fn next_known_slice(
    old_frontier: u64,
    old_clock: u64,
    new_frontier: u64,
    new_clock: u64,
) -> bool {
    match new_frontier.checked_sub(old_frontier) {
        Some(delta) => delta <= 1_u64 && new_clock >= old_clock,
        None => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == next_visible_spec(old_frontier, old_clock, next_frontier, new_frontier, new_clock),
))]
pub(crate) const fn next_visible_slice(
    old_frontier: u64,
    old_clock: u64,
    next_frontier: Option<u64>,
    new_frontier: u64,
    new_clock: u64,
) -> bool {
    match next_frontier {
        Some(expected) if expected > old_frontier && new_frontier == expected => {
            new_clock >= old_clock
        }
        Some(_) | None => {
            new_frontier == old_frontier
                && next_known_slice(old_frontier, old_clock, new_frontier, new_clock)
        }
    }
}
