#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum RowChange {
    Put { slot: usize, version: u64 },
    Delete { version: u64 },
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum RowSource<'p, T> {
    Before,
    Put { row: &'p T, version: u64 },
    Deleted { tombstone: u64 },
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum EdgePresence {
    Present,
    Absent,
}

impl EdgePresence {
    pub(crate) const fn from_live(live: bool) -> Self {
        if live { Self::Present } else { Self::Absent }
    }
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum EdgeMutation {
    Add,
    Remove,
}

impl EdgeMutation {
    pub(crate) const fn from_add(add: bool) -> Self {
        if add { Self::Add } else { Self::Remove }
    }
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum EdgeDelta {
    Insert,
    Remove,
    Keep,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn row_after<'p, T>(puts: Seq<T>, change: Option<RowChange>, r: Option<RowSource<'p, T>>) -> bool {
        match change {
            Some(RowChange::Put { slot, version }) => if slot < puts.len() {
                r matches Some(RowSource::Put { row, version: v }) && *row == puts[slot as int] && v == version
            } else {
                r is None
            },
            Some(RowChange::Delete { version }) => r == Some(RowSource::<'p, T>::Deleted { tombstone: version }),
            None => r == Some(RowSource::<'p, T>::Before),
        }
    }

    spec fn delta(before: bool, add: bool) -> EdgeDelta {
        if before == add { EdgeDelta::Keep } else if add { EdgeDelta::Insert } else { EdgeDelta::Remove }
    }

    spec fn apply(member: bool, d: EdgeDelta) -> bool {
        match d {
            EdgeDelta::Insert => true,
            EdgeDelta::Remove => false,
            EdgeDelta::Keep => member,
        }
    }

    spec fn fold(before: bool, adds: Seq<bool>) -> bool
        decreases adds.len(),
    {
        if adds.len() == 0 { before } else { fold(apply(before, delta(before, adds[0])), adds.drop_first()) }
    }

    proof fn overlay_frame<'p, T>(puts: Seq<T>, r: Option<RowSource<'p, T>>)
        requires row_after(puts, None, r),
        ensures r == Some(RowSource::<'p, T>::Before),
    {}

    proof fn written_never_before<'p, T>(puts: Seq<T>, change: RowChange, r: Option<RowSource<'p, T>>)
        requires row_after(puts, Some(change), r),
        ensures !(r matches Some(RowSource::Before)),
    {}

    proof fn deletion_excludes<'p, T>(puts: Seq<T>, version: u64, r: Option<RowSource<'p, T>>)
        requires row_after(puts, Some(RowChange::Delete { version }), r),
        ensures
            !(r matches Some(RowSource::Put { .. })),
            !(r matches Some(RowSource::Before)),
    {}

    proof fn row_after_functional<'p, T>(
        puts: Seq<T>, change: Option<RowChange>, a: Option<RowSource<'p, T>>, b: Option<RowSource<'p, T>>,
    )
        requires row_after(puts, change, a), row_after(puts, change, b),
        ensures a == b,
    {}

    proof fn edge_apply_exact(before: bool, add: bool)
        ensures apply(before, delta(before, add)) == add,
    {}

    proof fn edge_idempotent(before: bool, add: bool)
        ensures
            delta(apply(before, delta(before, add)), add) == EdgeDelta::Keep,
            delta(before, add) != EdgeDelta::Keep ==> before != add,
    {}

    proof fn edge_fold_exact(before: bool, adds: Seq<bool>)
        ensures fold(before, adds) == if adds.len() == 0 { before } else { adds.last() },
        decreases adds.len(),
    {
        if adds.len() > 0 {
            edge_fold_exact(apply(before, delta(before, adds[0])), adds.drop_first());
            if adds.len() > 1 {
                assert(adds.drop_first().last() == adds.last());
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("resolve")]
    row_after(puts@, change, r),
))]
#[allow(
    clippy::manual_map,
    reason = "Verus checks this match; `Option::map` would hide the row behind a closure"
)]
pub(crate) fn resolve<T>(puts: &[T], change: Option<RowChange>) -> Option<RowSource<'_, T>> {
    match change {
        Some(RowChange::Put { slot, version }) => match puts.get(slot) {
            Some(row) => Some(RowSource::Put { row, version }),
            None => None,
        },
        Some(RowChange::Delete { version }) => Some(RowSource::Deleted { tombstone: version }),
        None => Some(RowSource::Before),
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("edge_delta")]
    r == delta(before == EdgePresence::Present, mutation == EdgeMutation::Add),
))]
pub(crate) const fn edge_delta(before: EdgePresence, mutation: EdgeMutation) -> EdgeDelta {
    match (before, mutation) {
        (EdgePresence::Absent, EdgeMutation::Add) => EdgeDelta::Insert,
        (EdgePresence::Present, EdgeMutation::Remove) => EdgeDelta::Remove,
        (EdgePresence::Absent, EdgeMutation::Remove)
        | (EdgePresence::Present, EdgeMutation::Add) => EdgeDelta::Keep,
    }
}
