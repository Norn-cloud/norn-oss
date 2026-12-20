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

#[cfg(test)]
mod tests {
    use super::{
        next_known_slice, next_visible_slice, receipt_last_sequence, select_known_version,
    };
    use crate::hegel_support::{Gen, OptionOf, TestCase, VecOf, cases, draw, gs};
    #[hegel::test(cases(256))]
    fn next_slice_matches_a_wide_no_rewind_no_gap_model(tc: TestCase) {
        let a = draw(&tc, Gen(gs::integers::<u64>()));
        let ka = draw(&tc, Gen(gs::integers::<u64>()));
        let b = draw(&tc, Gen(gs::integers::<u64>()));
        let kb = draw(&tc, Gen(gs::integers::<u64>()));
        assert_eq!(
            next_known_slice(a, ka, b, kb),
            b >= a && u128::from(b) <= u128::from(a) + 1 && kb >= ka
        );
    }

    #[hegel::test(cases(256))]
    fn next_visible_slice_advances_only_to_same_or_exact_next_visible_frontier(tc: TestCase) {
        let a = draw(&tc, Gen(gs::integers::<u64>()));
        let ka = draw(&tc, Gen(gs::integers::<u64>()));
        let next = draw(&tc, OptionOf(Gen(gs::integers::<u64>())));
        let b = draw(&tc, Gen(gs::integers::<u64>()));
        let kb = draw(&tc, Gen(gs::integers::<u64>()));
        let expected = kb >= ka && (b == a || matches!(next, Some(end) if end > a && b == end));
        assert_eq!(next_visible_slice(a, ka, next, b, kb), expected);
    }

    #[hegel::test(cases(256))]
    fn receipt_prefix_matches_wide_arithmetic(tc: TestCase) {
        let first = draw(&tc, Gen(gs::integers::<u64>()));
        let count = draw(&tc, Gen(gs::integers::<u64>()));
        let expected = u128::from(first)
            .checked_sub(1)
            .and_then(|n| n.checked_add(u128::from(count)))
            .and_then(|n| u64::try_from(n).ok());
        assert_eq!(receipt_last_sequence(first, count), expected);
    }

    #[hegel::test(cases(256))]
    fn selection_equals_rebuild_and_later_knowledge_preserves_old_answer(tc: TestCase) {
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
    }
}
