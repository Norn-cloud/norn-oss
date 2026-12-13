//! ASOF-KNOWLEDGE-1: select the newest incarnation eligible at a knowledge cutoff.

#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    spec fn select_known_spec(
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

    spec fn receipt_last_spec(first: u64, count: u64, result: Option<u64>) -> bool {
        let wide = first as int - 1 + count as int;
        match result {
            Some(last) => first >= 1 && wide <= u64::MAX as int && last as int == wide,
            None => first == 0 || wide > u64::MAX as int,
        }
    }

    spec fn next_known_spec(
        old_frontier: u64,
        old_clock: u64,
        new_frontier: u64,
        new_clock: u64,
    ) -> bool {
        new_frontier >= old_frontier
            && new_frontier as int <= old_frontier as int + 1
            && new_clock >= old_clock
    }

    spec fn next_visible_spec(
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

/// Selection is independent of arrival order; future knowledge cannot replace it.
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

/// ASOF-KNOWLEDGE-1: event-free commits retain the preceding ledger sequence.
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    receipt_last_spec(first, count, r),
))]
pub(crate) const fn receipt_last_sequence(first: u64, count: u64) -> Option<u64> {
    match first.checked_sub(1_u64) {
        Some(prior) => prior.checked_add(count),
        None => None,
    }
}

/// RESTATE-HISTORY-1: a private generation advances at most one source receipt.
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

/// RESTATE-HISTORY-1: a private generation advances at most one visible
/// frontier step — either staying at `old_frontier` or moving to the exact
/// next visible frontier `next_frontier` (normally `old_frontier + 1`, or the
/// closing commit `end` of an atomic install+backfill span
/// `(old_frontier + 1)..=end`).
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

#[cfg(test)]
mod tests {
    use super::{
        next_known_slice, next_visible_slice, receipt_last_sequence, select_known_version,
    };
    use crate::hegel_support::{Gen, OptionOf, VecOf, assert_hegel, draw, gs};
    #[test]
    fn next_slice_matches_a_wide_no_rewind_no_gap_model() {
        assert_hegel(256, |tc| {
            let a = draw(&tc, Gen(gs::integers::<u64>()));
            let ka = draw(&tc, Gen(gs::integers::<u64>()));
            let b = draw(&tc, Gen(gs::integers::<u64>()));
            let kb = draw(&tc, Gen(gs::integers::<u64>()));
            assert_eq!(
                next_known_slice(a, ka, b, kb),
                b >= a && u128::from(b) <= u128::from(a) + 1 && kb >= ka
            );
        });
    }

    #[test]
    fn next_visible_slice_advances_only_to_same_or_exact_next_visible_frontier() {
        assert_hegel(256, |tc| {
            let a = draw(&tc, Gen(gs::integers::<u64>()));
            let ka = draw(&tc, Gen(gs::integers::<u64>()));
            let next = draw(&tc, OptionOf(Gen(gs::integers::<u64>())));
            let b = draw(&tc, Gen(gs::integers::<u64>()));
            let kb = draw(&tc, Gen(gs::integers::<u64>()));
            let expected = kb >= ka && (b == a || matches!(next, Some(end) if end > a && b == end));
            assert_eq!(next_visible_slice(a, ka, next, b, kb), expected);
        });
    }

    #[test]
    fn receipt_prefix_matches_wide_arithmetic() {
        assert_hegel(256, |tc| {
            let first = draw(&tc, Gen(gs::integers::<u64>()));
            let count = draw(&tc, Gen(gs::integers::<u64>()));
            let expected = u128::from(first)
                .checked_sub(1)
                .and_then(|n| n.checked_add(u128::from(count)))
                .and_then(|n| u64::try_from(n).ok());
            assert_eq!(receipt_last_sequence(first, count), expected);
        });
    }

    #[test]
    fn selection_equals_rebuild_and_later_knowledge_preserves_old_answer() {
        assert_hegel(256, |tc| {
            let recorded = draw(&tc, VecOf(Gen(gs::integers::<u64>()), 0..64));
            let cutoff = draw(&tc, 0u64..u64::MAX);
            let versions: Vec<_> = (1u64..).zip(recorded).collect();
            let selected = versions
                .iter()
                .fold(None, |s, &(v, k)| select_known_version(cutoff, s, v, k));
            let rebuilt = versions
                .iter()
                .filter(|(_, k)| *k <= cutoff)
                .map(|(v, _)| *v)
                .max();
            assert_eq!(selected, rebuilt);
            let reversed = versions
                .iter()
                .rev()
                .fold(None, |s, &(v, k)| select_known_version(cutoff, s, v, k));
            assert_eq!(selected, reversed);
            assert_eq!(
                select_known_version(cutoff, selected, u64::MAX, cutoff.saturating_add(1)),
                selected
            );
        });
    }
}
