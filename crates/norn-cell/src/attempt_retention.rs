#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn expired_through(
        first: u64,
        times: Seq<u64>,
        before: u64,
        result: Option<u64>,
    ) -> bool {
        match result {
            Some(through) => {
                let last = through as int - first as int;
                &&& 0 <= last < times.len()
                &&& forall |i: int| 0 <= i <= last ==> #[trigger] times[i] < before
                &&& last + 1 == times.len() || times[last + 1] >= before || through == u64::MAX
            },
            None => times.len() == 0 || times[0] >= before,
        }
    }

    #[verifier::verify]
    pub(crate) proof fn an_attempt_within_the_kept_time_is_never_removed(
        first: u64,
        times: Seq<u64>,
        before: u64,
        through: u64,
        kept: int,
    )
        requires
            expired_through(first, times, before, Some(through)),
            0 <= kept < times.len(),
            times[kept] >= before,
        ensures first as int + kept > through as int,
    {
        if first as int + kept <= through as int {
            assert(times[kept] < before);
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    expired_through(first, times@, before, result),
))]
pub(crate) fn removable_through(first: u64, times: &[u64], before: u64) -> Option<u64> {
    let mut through: Option<u64> = None;
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= times@.len(),
            forall |i: int| 0 <= i < index as int ==> #[trigger] times@[i] < before,
            match through {
                None => index == 0,
                Some(last) => index > 0 && last as int == first as int + index as int - 1,
            },
        decreases times.len() - index,
    ))]
    while index < times.len() {
        let Some(at) = times.get(index) else {
            return through;
        };
        if *at >= before {
            return through;
        }
        let next = match through {
            None => Some(first),
            Some(last) => last.checked_add(1_u64),
        };
        if next.is_none() {
            return through;
        }
        through = next;
        index = index.saturating_add(1);
    }
    through
}

#[cfg(test)]
mod tests {
    use super::removable_through;
    use crate::hegel_support::{Gen, TestCase, VecOf, cases, draw, gs};

    #[hegel::test(cases(256))]
    fn only_the_oldest_run_before_the_limit_is_removed(tc: TestCase) {
        let times = draw(&tc, VecOf(Gen(gs::integers::<u64>()), 0..64));
        let before = draw(&tc, 0u64..u64::MAX);
        let first = draw(&tc, 1u64..1_000_000);
        let run = times.iter().take_while(|at| **at < before).count();
        assert_eq!(
            removable_through(first, &times, before),
            run.checked_sub(1)
                .and_then(|last| u64::try_from(last).ok())
                .and_then(|last| first.checked_add(last))
        );
    }
}
