#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn gap_spec(held: Option<(u64, u64)>, commit: u64) -> u64 {
        match held {
            Some((written, gap)) => if written + 1 == commit as int { gap } else { commit },
            None => commit,
        }
    }

    pub(crate) closed spec fn covers_spec(
        held: Option<(u64, u64)>, newest: u64, since: u64,
    ) -> bool {
        newest <= since || (held matches Some((written, gap)) && written == newest && gap <= since + 1)
    }

    pub(crate) closed spec fn unbroken(recorded: Set<int>, held: Option<(u64, u64)>) -> bool {
        held matches Some((written, gap)) ==>
            forall|commit: int| gap <= commit <= written ==> recorded.contains(commit)
    }

    proof fn recording_keeps_the_run(recorded: Set<int>, held: Option<(u64, u64)>, commit: u64)
        requires unbroken(recorded, held),
        ensures unbroken(recorded.insert(commit as int), Some((commit, gap_spec(held, commit)))),
    {}

    proof fn a_covered_type_missed_no_commit(
        recorded: Set<int>, held: Option<(u64, u64)>, newest: u64, since: u64,
    )
        requires unbroken(recorded, held), covers_spec(held, newest, since),
        ensures forall|commit: int| since < commit <= newest ==> recorded.contains(commit),
    {}

    proof fn an_unrecorded_commit_is_never_covered(
        recorded: Set<int>, held: Option<(u64, u64)>, newest: u64, since: u64, missed: u64,
    )
        requires
            unbroken(recorded, held), since < missed <= newest, !recorded.contains(missed as int),
        ensures !covers_spec(held, newest, since),
    {}

    proof fn a_full_run_is_covered(newest: u64, since: u64)
        requires since < newest,
        ensures covers_spec(Some((newest, (since + 1) as u64)), newest, since),
    {}
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == (before + 1 == after)))]
const fn is_next(before: u64, after: u64) -> bool {
    match before.checked_add(1) {
        Some(next) => next == after,
        None => false,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == gap_spec(held, commit)))]
pub(crate) const fn next_gap(held: Option<(u64, u64)>, commit: u64) -> u64 {
    match held {
        Some((written, gap)) if is_next(written, commit) => gap,
        Some(_) | None => commit,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == covers_spec(held, newest, since)))]
pub(crate) const fn covers(held: Option<(u64, u64)>, newest: u64, since: u64) -> bool {
    if newest <= since {
        return true;
    }
    match held {
        Some((written, gap)) => written == newest && (gap <= since || is_next(since, gap)),
        None => false,
    }
}
