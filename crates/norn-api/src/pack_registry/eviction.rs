#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Row {
    pub(crate) charge: usize,
    pub(crate) owners: usize,
}

#[cfg(verus_keep_ghost)]
verus! {
    closed spec fn victims(rows: Seq<Row>, end: int) -> Set<int> {
        vstd::set_lib::set_int_range(0, rows.len() as int)
            .filter(|i: int| 0 <= i < rows.len() && i < end && rows[i].owners == 0)
    }

    closed spec fn retained(rows: Seq<Row>, removed: Set<int>, n: int) -> nat
        decreases n,
    {
        if n <= 0 {
            0
        } else {
            retained(rows, removed, n - 1)
                + if removed.contains(n - 1) { 0nat } else { rows[n - 1].charge as nat }
        }
    }

    closed spec fn feasible(rows: Seq<Row>, w: usize, budget: usize, removed: Set<int>) -> bool {
        removed.subset_of(victims(rows, rows.len() as int))
            && w + retained(rows, removed, rows.len() as int) <= budget
    }

    closed spec fn optimal(rows: Seq<Row>, w: usize, budget: usize, answer: Option<usize>) -> bool {
        match answer {
            None => forall |removed: Set<int>| ! (#[trigger] feasible(rows, w, budget, removed)),
            Some(k) => k <= rows.len()
                && feasible(rows, w, budget, victims(rows, k as int))
                && (k == 0 || (rows[k - 1].owners == 0
                    && w + retained(rows, victims(rows, k as int), rows.len() as int)
                        + rows[k - 1].charge > budget)),
        }
    }

    proof fn pinned_lower_bound(rows: Seq<Row>, removed: Set<int>, n: int)
        requires 0 <= n <= rows.len(), removed.subset_of(victims(rows, rows.len() as int)),
        ensures retained(rows, victims(rows, rows.len() as int), n) <= retained(rows, removed, n),
        decreases n,
    {
        if n > 0 {
            pinned_lower_bound(rows, removed, n - 1);
            assert(removed.contains(n - 1) ==> victims(rows, rows.len() as int).contains(n - 1));
        }
    }

    proof fn no_fit(rows: Seq<Row>, w: usize, budget: usize, n: int)
        requires 0 <= n <= rows.len(),
            w + retained(rows, victims(rows, rows.len() as int), n) > budget,
        ensures optimal(rows, w, budget, None),
        decreases rows.len() - n,
    {
        if n < rows.len() {
            assert(retained(rows, victims(rows, rows.len() as int), n + 1)
                >= retained(rows, victims(rows, rows.len() as int), n));
            no_fit(rows, w, budget, n + 1);
        } else {
            assert forall |removed: Set<int>| ! (#[trigger] feasible(rows, w, budget, removed)) by {
                if removed.subset_of(victims(rows, rows.len() as int)) {
                    pinned_lower_bound(rows, removed, n);
                }
            }
        }
    }

    proof fn restore(rows: Seq<Row>, k: int, n: int)
        requires 0 <= k < rows.len(), 0 <= n <= rows.len(),
        ensures retained(rows, victims(rows, k), n)
            == retained(rows, victims(rows, k + 1), n)
                + if k < n && rows[k].owners == 0 { rows[k].charge as nat } else { 0nat },
        decreases n,
    {
        if n > 0 {
            restore(rows, k, n - 1);
            if n - 1 == k {
                assert(!victims(rows, k).contains(k));
                assert(victims(rows, k + 1).contains(k) == (rows[k].owners == 0));
            } else {
                assert(victims(rows, k).contains(n - 1) == victims(rows, k + 1).contains(n - 1));
            }
        }
    }

    proof fn prefix_eligible(rows: Seq<Row>, end: int)
        requires 0 <= end <= rows.len(),
        ensures victims(rows, end).subset_of(victims(rows, rows.len() as int)),
    {
        assert forall |i: int| #[trigger] victims(rows, end).contains(i)
            implies victims(rows, rows.len() as int).contains(i) by {}
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    optimal(rows@, incoming, budget, result),
))]
pub(crate) fn plan(rows: &[Row], incoming: usize, budget: usize) -> Option<usize> {
    if incoming > budget {
        #[cfg(verus_keep_ghost)]
        proof! { no_fit(rows@, incoming, budget, 0); }
        return None;
    }
    let mut room = budget.saturating_sub(incoming);
    let mut index = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= rows.len(),
            room + incoming + retained(rows@, victims(rows@, rows@.len() as int), index as int) == budget,
        decreases rows.len() - index,
    ))]
    while index < rows.len() {
        let row = rows.get(index)?;
        if row.owners != 0 {
            if row.charge > room {
                #[cfg(verus_keep_ghost)]
                proof! { no_fit(rows@, incoming, budget, index as int + 1); }
                return None;
            }
            room = room.saturating_sub(row.charge);
        }
        index = index.saturating_add(1);
    }
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= rows.len(),
            room + incoming + retained(rows@, victims(rows@, index as int), rows@.len() as int) == budget,
        decreases index,
    ))]
    while index > 0 {
        index = index.saturating_sub(1);
        let row = rows.get(index)?;
        #[cfg(verus_keep_ghost)]
        proof! { restore(rows@, index as int, rows@.len() as int); }
        if row.owners == 0 {
            if row.charge > room {
                #[cfg(verus_keep_ghost)]
                proof! { prefix_eligible(rows@, index as int + 1); }
                return Some(index.saturating_add(1));
            }
            room = room.saturating_sub(row.charge);
        }
    }
    #[cfg(verus_keep_ghost)]
    proof! { prefix_eligible(rows@, 0); }
    Some(0)
}
