#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Moving {
    pub(crate) from_itself: bool,
    pub(crate) holds_old_base: bool,
    pub(crate) untouched: bool,
    pub(crate) old_base: u64,
    pub(crate) new_base: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Step {
    Install,
    Replay,
    Refused,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn moves(seen: Moving) -> bool {
        &&& !seen.from_itself
        &&& seen.holds_old_base
        &&& seen.untouched
        &&& seen.old_base <= seen.new_base
    }

    pub(crate) closed spec fn step_spec(same_source: Option<bool>, seen: Option<Moving>) -> Step {
        match same_source {
            Some(true) => Step::Replay,
            Some(false) => Step::Refused,
            None => if seen matches Some(facts) && moves(facts) { Step::Install } else { Step::Refused },
        }
    }

    pub(crate) closed spec fn kept(held: Option<u64>, source: u64, seen: Option<Moving>) -> Option<u64> {
        let same = match held { Some(first) => Some(first == source), None => None };
        if step_spec(same, seen) is Install { Some(source) } else { held }
    }

    pub(crate) closed spec fn kept_after(asked: Seq<(u64, Option<Moving>)>) -> Option<u64>
        decreases asked.len()
    {
        if asked.len() == 0 {
            None
        } else {
            kept(kept_after(asked.drop_last()), asked.last().0, asked.last().1)
        }
    }

    proof fn one_fork_is_moved_once(asked: Seq<(u64, Option<Moving>)>, next: (u64, Option<Moving>))
        requires kept_after(asked) is Some,
        ensures kept_after(asked.push(next)) == kept_after(asked),
    {
        assert(asked.push(next).drop_last() =~= asked);
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == step_spec(same_source, seen),
    r is Install ==> same_source is None && seen is Some && moves(seen->0),
))]
pub(crate) const fn step(same_source: Option<bool>, seen: Option<Moving>) -> Step {
    match (same_source, seen) {
        (Some(true), _) => Step::Replay,
        (None, Some(facts)) => {
            if !facts.from_itself
                && facts.holds_old_base
                && facts.untouched
                && facts.old_base <= facts.new_base
            {
                Step::Install
            } else {
                Step::Refused
            }
        }
        (Some(false), _) | (None, None) => Step::Refused,
    }
}
