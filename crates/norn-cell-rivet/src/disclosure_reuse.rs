#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Digest {
    pub(crate) high: u128,
    pub(crate) low: u128,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Stamp {
    pub(crate) scope: Digest,
    pub(crate) manifest: Digest,
    pub(crate) authority: Option<Digest>,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn reuses(held: Stamp, now: Stamp) -> bool {
        held.authority is Some && held == now
    }

    proof fn one_entry_answers_one_stamp(held: Stamp, a: Stamp, b: Stamp)
        requires reuses(held, a), reuses(held, b),
        ensures a == b, a.authority is Some,
    {}

    proof fn an_unknown_authority_reuses_nothing(held: Stamp, now: Stamp)
        requires held.authority is None || now.authority is None,
        ensures !reuses(held, now),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (held == now),
))]
const fn same(held: Digest, now: Digest) -> bool {
    held.high == now.high && held.low == now.low
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == reuses(held, now),
))]
pub(crate) const fn reusable(held: Stamp, now: Stamp) -> bool {
    match (held.authority, now.authority) {
        (Some(before), Some(current)) => {
            same(before, current)
                && same(held.scope, now.scope)
                && same(held.manifest, now.manifest)
        }
        _ => false,
    }
}
