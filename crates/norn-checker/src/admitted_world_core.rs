#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub closed spec fn seq_contains_u64(items: Seq<u64>, target: u64) -> bool {
        exists |i: int| 0 <= i < items.len() && items[i] == target
    }

    pub closed spec fn prefix_contains_u64(items: Seq<u64>, limit: int, target: u64) -> bool {
        exists |i: int| 0 <= i < limit && i < items.len() && items[i] == target
    }

    pub closed spec fn unique_u64(items: Seq<u64>) -> bool {
        forall |i: int, j: int| 0 <= i < j < items.len() ==> items[i] != items[j]
    }

    pub closed spec fn in_effective_sources(
        direct: Seq<u64>,
        ancestor: Seq<u64>,
        iface: Seq<u64>,
        shared: Seq<u64>,
        extension: Seq<u64>,
        include_carried: bool,
        carried: Seq<u64>,
        target: u64,
    ) -> bool {
        seq_contains_u64(direct, target)
            || seq_contains_u64(ancestor, target)
            || seq_contains_u64(iface, target)
            || seq_contains_u64(shared, target)
            || seq_contains_u64(extension, target)
            || (include_carried && seq_contains_u64(carried, target))
    }

    pub closed spec fn all_order_keys_resolved(
        select_ids: Seq<u64>,
        order_cols: Seq<u64>,
        order_dirs: Seq<u8>,
        plan: Seq<(usize, u8)>,
    ) -> bool {
        plan.len() == order_cols.len()
            && forall |i: int| 0 <= i < plan.len() ==> (
                ((#[trigger] plan[i]).0 as int) < select_ids.len()
                && select_ids[plan[i].0 as int] == order_cols[i]
                && plan[i].1 == order_dirs[i]
            )
    }

    pub closed spec fn all_reads_in_group(group_keys: Seq<u64>, read_cols: Seq<u64>) -> bool {
        forall |i: int| 0 <= i < read_cols.len() ==> seq_contains_u64(group_keys, read_cols[i])
    }

    pub closed spec fn all_hops_zero(hop_counts: Seq<usize>) -> bool {
        forall |i: int| 0 <= i < hop_counts.len() ==> hop_counts[i] == 0usize
    }

    pub proof fn lemma_effective_closure_monotone_in_mode(
        direct: Seq<u64>,
        ancestor: Seq<u64>,
        iface: Seq<u64>,
        shared: Seq<u64>,
        extension: Seq<u64>,
        carried: Seq<u64>,
        as_saved: Seq<u64>,
        full: Seq<u64>,
        target: u64,
    )
        requires
            forall |m: u64| seq_contains_u64(as_saved, m)
                == in_effective_sources(direct, ancestor, iface, shared, extension, false, carried, m),
            forall |m: u64| seq_contains_u64(full, m)
                == in_effective_sources(direct, ancestor, iface, shared, extension, true, carried, m),
            seq_contains_u64(as_saved, target),
        ensures
            seq_contains_u64(full, target),
    {
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == seq_contains_u64(items@, target),
))]
fn contains_u64(items: &[u64], target: u64) -> bool {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= items.len(),
            forall |i: int| 0 <= i < index ==> items@[i] != target,
        decreases items.len() - index,
    ))]
    while index < items.len() {
        let Some(&entry) = items.get(index) else {
            return false;
        };
        if entry == target {
            return true;
        }
        index = index.saturating_add(1);
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match result {
        Some(pos) => (pos as int) < items@.len() && items@[pos as int] == target,
        None => !seq_contains_u64(items@, target),
    },
))]
fn find_u64(items: &[u64], target: u64) -> Option<usize> {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= items.len(),
            forall |i: int| 0 <= i < index ==> items@[i] != target,
        decreases items.len() - index,
    ))]
    while index < items.len() {
        if let Some(&entry) = items.get(index) {
            if entry == target {
                return Some(index);
            }
        } else {
            return None;
        }
        index = index.saturating_add(1);
    }
    None
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    requires
        unique_u64(old(out)@),
    ensures
        unique_u64(final(out)@),
        forall |m: u64| #[trigger] seq_contains_u64(final(out)@, m)
            == (seq_contains_u64(old(out)@, m) || m == item),
))]
fn push_unique(out: &mut Vec<u64>, item: u64) {
    if !contains_u64(out.as_slice(), item) {
        out.push(item);
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |m: u64| #[trigger] seq_contains_u64(out@, m)
                == (seq_contains_u64(old(out)@, m) || m == item) by {
                if seq_contains_u64(out@, m) {
                    let p = choose |p: int| 0 <= p < out@.len() && out@[p] == m;
                    if p < old(out)@.len() {
                        assert(old(out)@[p] == m);
                    } else {
                        assert(p == old(out)@.len());
                        assert(m == item);
                    }
                } else if seq_contains_u64(old(out)@, m) {
                    let p = choose |p: int| 0 <= p < old(out)@.len() && old(out)@[p] == m;
                    assert(out@[p] == m);
                } else if m == item {
                    assert(out@[old(out)@.len() as int] == m);
                }
            };
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    requires
        unique_u64(old(out)@),
    ensures
        unique_u64(final(out)@),
        forall |m: u64| #[trigger] seq_contains_u64(final(out)@, m)
            == (seq_contains_u64(old(out)@, m) || seq_contains_u64(src@, m)),
))]
fn extend_unique(out: &mut Vec<u64>, src: &[u64]) {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= src.len(),
            unique_u64(out@),
            forall |m: u64| #[trigger] seq_contains_u64(out@, m)
                == (seq_contains_u64(old(out)@, m)
                    || prefix_contains_u64(src@, index as int, m)),
        decreases src.len() - index,
    ))]
    while index < src.len() {
        let Some(&item) = src.get(index) else {
            return;
        };
        push_unique(out, item);
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |m: u64| #[trigger] prefix_contains_u64(src@, (index + 1) as int, m)
                == (prefix_contains_u64(src@, index as int, m) || m == item) by {
                if prefix_contains_u64(src@, (index + 1) as int, m) {
                    let k = choose |k: int| 0 <= k < (index + 1) && k < src@.len() && src@[k] == m;
                    if k < index {
                        assert(src@[k] == m);
                    } else {
                        assert(k == index);
                        assert(m == item);
                    }
                } else if prefix_contains_u64(src@, index as int, m) {
                    let k = choose |k: int| 0 <= k < index && k < src@.len() && src@[k] == m;
                    assert(0 <= k < (index + 1) && k < src@.len() && src@[k] == m);
                } else if m == item {
                    assert(src@[index as int] == m);
                }
            };
        }
        index = index.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall |m: u64| #[trigger] seq_contains_u64(src@, m)
            == prefix_contains_u64(src@, src@.len() as int, m) by {
            if seq_contains_u64(src@, m) {
                let k = choose |k: int| 0 <= k < src@.len() && src@[k] == m;
                assert(0 <= k < src@.len() && src@[k] == m);
            } else if prefix_contains_u64(src@, src@.len() as int, m) {
                let k = choose |k: int| 0 <= k < src@.len() && src@[k] == m;
                assert(0 <= k < src@.len() && src@[k] == m);
            }
        };
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    unique_u64(result@),
    forall |m: u64| seq_contains_u64(result@, m)
        == in_effective_sources(
            direct@,
            ancestor@,
            iface@,
            shared@,
            extension@,
            include_carried,
            carried@,
            m,
        ),
))]
#[must_use]
pub(crate) fn effective_marking_closure(
    direct: &[u64],
    ancestor: &[u64],
    iface: &[u64],
    shared: &[u64],
    extension: &[u64],
    include_carried: bool,
    carried: &[u64],
) -> Vec<u64> {
    let mut out: Vec<u64> = Vec::new();
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall |m: u64| !#[trigger] seq_contains_u64(out@, m) by {};
    }
    extend_unique(&mut out, direct);
    extend_unique(&mut out, ancestor);
    extend_unique(&mut out, iface);
    extend_unique(&mut out, shared);
    extend_unique(&mut out, extension);
    if include_carried {
        extend_unique(&mut out, carried);
    }
    out
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        order_cols.len() == order_dirs.len(),
    ensures
        match result {
            Some(plan) => all_order_keys_resolved(select_ids@, order_cols@, order_dirs@, plan@),
            None => exists |i: int| 0 <= i < order_cols@.len()
                && !seq_contains_u64(select_ids@, order_cols@[i]),
        },
))]
#[must_use]
pub(crate) fn plan_order_keys(
    select_ids: &[u64],
    order_cols: &[u64],
    order_dirs: &[u8],
) -> Option<Vec<(usize, u8)>> {
    let mut out: Vec<(usize, u8)> = Vec::with_capacity(order_cols.len());
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= order_cols.len(),
            order_cols.len() == order_dirs.len(),
            out@.len() == index,
            forall |i: int| 0 <= i < index ==> (
                ((#[trigger] out@[i]).0 as int) < select_ids@.len()
                && select_ids@[out@[i].0 as int] == order_cols@[i]
                && out@[i].1 == order_dirs@[i]
            ),
        decreases order_cols.len() - index,
    ))]
    while index < order_cols.len() {
        let (col, dir) = match (order_cols.get(index), order_dirs.get(index)) {
            (Some(&col), Some(&dir)) => (col, dir),
            _ => return None,
        };
        if let Some(pos) = find_u64(select_ids, col) {
            out.push((pos, dir));
            #[cfg(verus_keep_ghost)]
            proof! {
                let prev_out = out@.drop_last();
                assert forall |i: int| 0 <= i < (index + 1) implies (
                    ((#[trigger] out@[i]).0 as int) < select_ids@.len()
                    && select_ids@[out@[i].0 as int] == order_cols@[i]
                    && out@[i].1 == order_dirs@[i]
                ) by {
                    if i < index {
                        assert(out@[i] == prev_out[i]);
                    } else {
                        assert(i == index);
                        assert(out@[i] == (pos, dir));
                    }
                };
            }
        } else {
            return None;
        }
        index = index.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(all_order_keys_resolved(select_ids@, order_cols@, order_dirs@, out@));
    }
    Some(out)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == all_reads_in_group(group_keys@, read_cols@),
))]
#[must_use]
pub(crate) fn validate_grouped_reads(group_keys: &[u64], read_cols: &[u64]) -> bool {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= read_cols.len(),
            forall |i: int| 0 <= i < index ==> seq_contains_u64(group_keys@, read_cols@[i]),
        decreases read_cols.len() - index,
    ))]
    while index < read_cols.len() {
        let Some(&col) = read_cols.get(index) else {
            return false;
        };
        if !contains_u64(group_keys, col) {
            return false;
        }
        index = index.saturating_add(1);
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == all_hops_zero(hop_counts@),
))]
#[must_use]
pub(crate) fn validate_zero_hops(hop_counts: &[usize]) -> bool {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= hop_counts.len(),
            forall |i: int| 0 <= i < index ==> hop_counts@[i] == 0usize,
        decreases hop_counts.len() - index,
    ))]
    while index < hop_counts.len() {
        let Some(&hops) = hop_counts.get(index) else {
            return false;
        };
        if hops != 0 {
            return false;
        }
        index = index.saturating_add(1);
    }
    true
}
