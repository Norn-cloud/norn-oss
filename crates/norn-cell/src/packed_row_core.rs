#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct PackedEntry {
    pub(crate) prop_id: u32,
    pub(crate) val_tag: u64,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open(crate) spec fn strictly_sorted(entries: Seq<PackedEntry>) -> bool {
        forall |i: int, j: int|
            0 <= i < j < entries.len()
            ==> (#[trigger] entries[i]).prop_id < (#[trigger] entries[j]).prop_id
    }

    pub open(crate) spec fn unique_prop_ids(entries: Seq<PackedEntry>) -> bool {
        forall |i: int, j: int|
            0 <= i < entries.len() && 0 <= j < entries.len() && i != j
            ==> (#[trigger] entries[i]).prop_id != (#[trigger] entries[j]).prop_id
    }

    pub open(crate) spec fn row_as_map(entries: Seq<PackedEntry>) -> Map<u32, u64>
        decreases entries.len(),
    {
        if entries.len() == 0 {
            Map::empty()
        } else {
            let last = entries.last();
            row_as_map(entries.drop_last()).insert(last.prop_id, last.val_tag)
        }
    }

    pub open(crate) spec fn map_get(m: Map<u32, u64>, k: u32) -> Option<u64> {
        if m.contains_key(k) {
            Some(m[k])
        } else {
            None
        }
    }

    proof fn lemma_row_as_map_push(entries: Seq<PackedEntry>, e: PackedEntry)
        ensures
            row_as_map(entries.push(e)) == row_as_map(entries).insert(e.prop_id, e.val_tag),
    {
        assert(entries.push(e).drop_last() =~= entries);
        assert(entries.push(e).last() == e);
    }

    proof fn lemma_take_step(entries: Seq<PackedEntry>, i: int)
        requires
            0 <= i < entries.len(),
        ensures
            entries.take(i + 1).drop_last() =~= entries.take(i),
            entries.take(i + 1).last() == entries[i],
            row_as_map(entries.take(i + 1))
                == row_as_map(entries.take(i)).insert(entries[i].prop_id, entries[i].val_tag),
    {
        assert(entries.take(i + 1).drop_last() =~= entries.take(i));
        assert(entries.take(i + 1).last() == entries[i]);
    }

    proof fn lemma_push_preserves_sorted(s: Seq<PackedEntry>, e: PackedEntry)
        requires
            strictly_sorted(s),
            forall |a: int| 0 <= a < s.len() ==> (#[trigger] s[a]).prop_id < e.prop_id,
        ensures
            strictly_sorted(s.push(e)),
    {
        let next = s.push(e);
        assert forall |i: int, j: int|
            0 <= i < j < next.len()
            implies (#[trigger] next[i]).prop_id < (#[trigger] next[j]).prop_id
        by {
            if j == s.len() {
                assert(next[i] == s[i]);
                assert(next[j] == e);
            } else {
                assert(next[i] == s[i]);
                assert(next[j] == s[j]);
            }
        }
    }

    proof fn lemma_row_as_map_contains(entries: Seq<PackedEntry>, k: u32)
        requires
            strictly_sorted(entries),
        ensures
            row_as_map(entries).contains_key(k)
                <==> (exists |i: int| 0 <= i < entries.len() && (#[trigger] entries[i]).prop_id == k),
            forall |i: int|
                0 <= i < entries.len() && (#[trigger] entries[i]).prop_id == k
                ==> row_as_map(entries).contains_key(k)
                    && row_as_map(entries)[k] == entries[i].val_tag,
        decreases entries.len(),
    {
        if entries.len() == 0 {
            return;
        }
        let rest = entries.drop_last();
        let last = entries.last();
        assert forall |a: int, b: int|
            0 <= a < b < rest.len()
            implies (#[trigger] rest[a]).prop_id < (#[trigger] rest[b]).prop_id
        by {
            assert(rest[a] == entries[a]);
            assert(rest[b] == entries[b]);
        }
        lemma_row_as_map_contains(rest, k);
        assert(entries[entries.len() - 1] == last);
        if k == last.prop_id {
            assert forall |i: int|
                0 <= i < entries.len() && (#[trigger] entries[i]).prop_id == k
                implies i == entries.len() - 1
            by {
                if i < entries.len() - 1 {
                    assert(entries[i].prop_id < entries[entries.len() - 1].prop_id);
                }
            }
        } else {
            if row_as_map(entries).contains_key(k) {
                let w = choose |i: int| 0 <= i < rest.len() && rest[i].prop_id == k;
                assert(entries[w] == rest[w]);
            }
            if exists |i: int| 0 <= i < entries.len() && entries[i].prop_id == k {
                let w = choose |i: int| 0 <= i < entries.len() && entries[i].prop_id == k;
                assert(w < rest.len());
                assert(rest[w] == entries[w]);
            }
            assert forall |i: int|
                0 <= i < entries.len() && (#[trigger] entries[i]).prop_id == k
                implies row_as_map(entries).contains_key(k)
                    && row_as_map(entries)[k] == entries[i].val_tag
            by {
                assert(i < rest.len());
                assert(rest[i] == entries[i]);
            }
        }
    }

    proof fn lemma_strictly_sorted_cardinality(entries: Seq<PackedEntry>)
        requires
            strictly_sorted(entries),
        ensures
            unique_prop_ids(entries),
            row_as_map(entries).dom().finite(),
            row_as_map(entries).dom().len() == entries.len(),
        decreases entries.len(),
    {
        if entries.len() == 0 {
            assert(row_as_map(entries).dom() =~= Set::<u32>::empty());
            return;
        }
        let rest = entries.drop_last();
        let last = entries.last();
        assert forall |a: int, b: int|
            0 <= a < b < rest.len()
            implies (#[trigger] rest[a]).prop_id < (#[trigger] rest[b]).prop_id
        by {
            assert(rest[a] == entries[a]);
            assert(rest[b] == entries[b]);
        }
        lemma_strictly_sorted_cardinality(rest);
        lemma_row_as_map_contains(rest, last.prop_id);
        assert(!row_as_map(rest).contains_key(last.prop_id)) by {
            if row_as_map(rest).contains_key(last.prop_id) {
                let w = choose |i: int| 0 <= i < rest.len() && rest[i].prop_id == last.prop_id;
                assert(entries[w] == rest[w]);
                assert(entries[w].prop_id < entries[entries.len() - 1].prop_id);
            }
        }
        assert(!row_as_map(rest).dom().contains(last.prop_id));
        assert(row_as_map(entries).dom() =~= row_as_map(rest).dom().insert(last.prop_id));
    }

    proof fn lemma_upsert_insert_step(
        entries: Seq<PackedEntry>,
        prev_out: Seq<PackedEntry>,
        after_out: Seq<PackedEntry>,
        idx: int,
        prop_id: u32,
        val_tag: u64,
    )
        requires
            0 <= idx < entries.len(),
            strictly_sorted(entries),
            strictly_sorted(prev_out),
            row_as_map(prev_out) == row_as_map(entries.take(idx)),
            forall |a: int| 0 <= a < prev_out.len() ==> (#[trigger] prev_out[a]).prop_id < prop_id,
            entries[idx].prop_id >= prop_id,
            after_out == if entries[idx].prop_id > prop_id {
                prev_out.push(PackedEntry { prop_id, val_tag }).push(entries[idx])
            } else {
                prev_out.push(PackedEntry { prop_id, val_tag })
            },
        ensures
            strictly_sorted(after_out),
            row_as_map(after_out) == row_as_map(entries.take(idx + 1)).insert(prop_id, val_tag),
            idx + 1 < entries.len() ==> forall |a: int| 0 <= a < after_out.len()
                ==> (#[trigger] after_out[a]).prop_id < entries[idx + 1].prop_id,
            forall |j: int| idx + 1 <= j < entries.len()
                ==> prop_id < (#[trigger] entries[j]).prop_id,
    {
        let fresh = PackedEntry { prop_id, val_tag };
        let mid = prev_out.push(fresh);
        lemma_push_preserves_sorted(prev_out, fresh);
        lemma_row_as_map_push(prev_out, fresh);
        lemma_take_step(entries, idx);
        if entries[idx].prop_id > prop_id {
            assert forall |a: int| 0 <= a < mid.len()
                implies (#[trigger] mid[a]).prop_id < entries[idx].prop_id
            by {
                if a < prev_out.len() {
                    assert(mid[a] == prev_out[a]);
                }
            }
            lemma_push_preserves_sorted(mid, entries[idx]);
            lemma_row_as_map_push(mid, entries[idx]);
        }
        assert(row_as_map(after_out) =~= row_as_map(entries.take(idx + 1)).insert(prop_id, val_tag));
        if idx + 1 < entries.len() {
            assert(entries[idx].prop_id < entries[idx + 1].prop_id);
        }
    }

    pub(crate) proof fn sorted_unique_preserved_by_upsert_and_remove(
        entries: Seq<PackedEntry>,
        after_up: Seq<PackedEntry>,
        after_rm: Seq<PackedEntry>,
        k: u32,
        v: u64,
    )
        requires
            strictly_sorted(entries),
            strictly_sorted(after_up),
            row_as_map(after_up) == row_as_map(entries).insert(k, v),
            strictly_sorted(after_rm),
            row_as_map(after_rm) == row_as_map(entries).remove(k),
        ensures
            unique_prop_ids(after_up),
            unique_prop_ids(after_rm),
            after_up.len() == row_as_map(after_up).dom().len(),
            after_rm.len() == row_as_map(after_rm).dom().len(),
    {
        lemma_strictly_sorted_cardinality(after_up);
        lemma_strictly_sorted_cardinality(after_rm);
    }

    pub(crate) proof fn binary_search_exact_iff_map_contains(
        entries: Seq<PackedEntry>,
        k: u32,
    )
        requires
            strictly_sorted(entries),
        ensures
            map_get(row_as_map(entries), k).is_some() <==> row_as_map(entries).contains_key(k),
            map_get(row_as_map(entries), k).is_some()
                <==> (exists |i: int| 0 <= i < entries.len() && (#[trigger] entries[i]).prop_id == k),
            forall |i: int|
                0 <= i < entries.len() && (#[trigger] entries[i]).prop_id == k
                ==> map_get(row_as_map(entries), k) == Some(entries[i].val_tag),
    {
        lemma_row_as_map_contains(entries, k);
    }

    pub(crate) proof fn upsert_matches_map_insert(
        before: Seq<PackedEntry>,
        after: Seq<PackedEntry>,
        k: u32,
        v: u64,
        other: u32,
    )
        requires
            strictly_sorted(before),
            strictly_sorted(after),
            row_as_map(after) == row_as_map(before).insert(k, v),
        ensures
            map_get(row_as_map(after), k) == Some(v),
            other != k ==> map_get(row_as_map(after), other) == map_get(row_as_map(before), other),
    {}

    pub(crate) proof fn remove_matches_map_remove(
        before: Seq<PackedEntry>,
        after: Seq<PackedEntry>,
        k: u32,
        other: u32,
    )
        requires
            strictly_sorted(before),
            strictly_sorted(after),
            row_as_map(after) == row_as_map(before).remove(k),
        ensures
            map_get(row_as_map(after), k) is None,
            other != k ==> map_get(row_as_map(after), other) == map_get(row_as_map(before), other),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires strictly_sorted(entries@),
    ensures r == map_get(row_as_map(entries@), prop_id),
))]
pub(crate) fn lookup_prop(entries: &[PackedEntry], prop_id: u32) -> Option<u64> {
    let mut lo: usize = 0_usize;
    let mut hi: usize = entries.len();
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            lo <= hi,
            hi <= entries@.len(),
            strictly_sorted(entries@),
            forall |i: int| 0 <= i < lo as int ==> (#[trigger] entries@[i]).prop_id < prop_id,
            forall |i: int| hi as int <= i < entries@.len() ==> prop_id < (#[trigger] entries@[i]).prop_id,
        decreases hi - lo,
    ))]
    while lo < hi {
        let diff = hi.saturating_sub(lo);
        let half = diff.checked_div(2_usize)?;
        let mid = lo.saturating_add(half);
        let entry = entries.get(mid)?;
        if entry.prop_id == prop_id {
            #[cfg(verus_keep_ghost)]
            proof! {
                lemma_row_as_map_contains(entries@, prop_id);
                assert(entries@[mid as int].prop_id == prop_id);
            }
            return Some(entry.val_tag);
        }
        if entry.prop_id < prop_id {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert forall |i: int| 0 <= i <= mid as int
                    implies (#[trigger] entries@[i]).prop_id < prop_id
                by {
                    if i < mid as int {
                        assert(entries@[i].prop_id < entries@[mid as int].prop_id);
                    }
                }
            }
            lo = mid.saturating_add(1_usize);
        } else {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert forall |i: int| (mid as int) <= i < entries@.len()
                    implies prop_id < (#[trigger] entries@[i]).prop_id
                by {
                    if (mid as int) < i {
                        assert(entries@[mid as int].prop_id < entries@[i].prop_id);
                    }
                }
            }
            hi = mid;
        }
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        lemma_row_as_map_contains(entries@, prop_id);
        if row_as_map(entries@).contains_key(prop_id) {
            let w = choose |i: int| 0 <= i < entries@.len() && entries@[i].prop_id == prop_id;
            if w < lo as int {
                assert(entries@[w].prop_id < prop_id);
            } else {
                assert(prop_id < entries@[w].prop_id);
            }
        }
    }
    None
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires strictly_sorted(entries@),
    ensures
        strictly_sorted(r@),
        row_as_map(r@) == row_as_map(entries@).insert(prop_id, val_tag),
))]
pub(crate) fn upsert_prop(entries: &[PackedEntry], prop_id: u32, val_tag: u64) -> Vec<PackedEntry> {
    let mut out: Vec<PackedEntry> = Vec::with_capacity(entries.len().saturating_add(1_usize));
    let mut inserted = false;
    let mut idx: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            idx <= entries@.len(),
            strictly_sorted(entries@),
            strictly_sorted(out@),
            idx < entries@.len() ==> forall |a: int| 0 <= a < out@.len()
                ==> (#[trigger] out@[a]).prop_id < entries@[idx as int].prop_id,
            !inserted ==> row_as_map(out@) == row_as_map(entries@.take(idx as int))
                && (forall |a: int| 0 <= a < out@.len() ==> (#[trigger] out@[a]).prop_id < prop_id),
            inserted ==> row_as_map(out@) == row_as_map(entries@.take(idx as int)).insert(prop_id, val_tag)
                && (forall |j: int| idx as int <= j < entries@.len() ==> prop_id < (#[trigger] entries@[j]).prop_id),
        decreases entries@.len() - idx,
    ))]
    while idx < entries.len() {
        if let Some(entry_ref) = entries.get(idx) {
            let entry = *entry_ref;
            #[cfg(verus_keep_ghost)]
            proof_decl! {
                let ghost prev_out = out@;
            }
            if inserted || entry.prop_id < prop_id {
                out.push(entry);
                #[cfg(verus_keep_ghost)]
                proof! {
                    lemma_push_preserves_sorted(prev_out, entry);
                    lemma_row_as_map_push(prev_out, entry);
                    lemma_take_step(entries@, idx as int);
                    if inserted {
                        assert(prop_id < entry.prop_id);
                        assert(row_as_map(out@) =~= row_as_map(entries@.take(idx as int + 1)).insert(prop_id, val_tag));
                    }
                }
            } else {
                out.push(PackedEntry { prop_id, val_tag });
                if entry.prop_id > prop_id {
                    out.push(entry);
                }
                #[cfg(verus_keep_ghost)]
                proof! {
                    lemma_upsert_insert_step(entries@, prev_out, out@, idx as int, prop_id, val_tag);
                }
                inserted = true;
            }
        }
        idx = idx.saturating_add(1_usize);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(entries@.take(entries@.len() as int) =~= entries@);
    }
    if !inserted {
        let fresh = PackedEntry { prop_id, val_tag };
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost prev_out = out@;
        }
        out.push(fresh);
        #[cfg(verus_keep_ghost)]
        proof! {
            lemma_push_preserves_sorted(prev_out, fresh);
            lemma_row_as_map_push(prev_out, fresh);
        }
    }
    out
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires strictly_sorted(entries@),
    ensures
        strictly_sorted(r@),
        row_as_map(r@) == row_as_map(entries@).remove(prop_id),
))]
pub(crate) fn remove_prop(entries: &[PackedEntry], prop_id: u32) -> Vec<PackedEntry> {
    let mut out: Vec<PackedEntry> = Vec::with_capacity(entries.len());
    let mut idx: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            idx <= entries@.len(),
            strictly_sorted(entries@),
            strictly_sorted(out@),
            idx < entries@.len() ==> forall |a: int| 0 <= a < out@.len()
                ==> (#[trigger] out@[a]).prop_id < entries@[idx as int].prop_id,
            row_as_map(out@) == row_as_map(entries@.take(idx as int)).remove(prop_id),
        decreases entries@.len() - idx,
    ))]
    while idx < entries.len() {
        if let Some(entry_ref) = entries.get(idx) {
            let entry = *entry_ref;
            #[cfg(verus_keep_ghost)]
            proof_decl! {
                let ghost prev_out = out@;
            }
            if entry.prop_id != prop_id {
                out.push(entry);
                #[cfg(verus_keep_ghost)]
                proof! {
                    lemma_push_preserves_sorted(prev_out, entry);
                    lemma_row_as_map_push(prev_out, entry);
                }
            }
            #[cfg(verus_keep_ghost)]
            proof! {
                lemma_take_step(entries@, idx as int);
                assert(row_as_map(out@) =~= row_as_map(entries@.take(idx as int + 1)).remove(prop_id));
            }
        }
        idx = idx.saturating_add(1_usize);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(entries@.take(entries@.len() as int) =~= entries@);
    }
    out
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r))]
pub(crate) fn witness_packed_row_roundtrip() -> bool {
    let empty: Vec<PackedEntry> = Vec::new();
    let r1 = upsert_prop(&empty, 20_u32, 200_u64);
    let r2 = upsert_prop(&r1, 5_u32, 50_u64);
    let r3 = upsert_prop(&r2, 10_u32, 100_u64);
    let r4 = upsert_prop(&r3, 10_u32, 101_u64);
    let Some(v5) = lookup_prop(&r4, 5_u32) else {
        return false;
    };
    let Some(v10) = lookup_prop(&r4, 10_u32) else {
        return false;
    };
    let Some(v20) = lookup_prop(&r4, 20_u32) else {
        return false;
    };
    let miss = lookup_prop(&r4, 7_u32).is_none();
    let r5 = remove_prop(&r4, 10_u32);
    let removed = lookup_prop(&r5, 10_u32).is_none();
    let Some(v5_after) = lookup_prop(&r5, 5_u32) else {
        return false;
    };
    let Some(v20_after) = lookup_prop(&r5, 20_u32) else {
        return false;
    };
    v5 == 50_u64
        && v10 == 101_u64
        && v20 == 200_u64
        && miss
        && removed
        && v5_after == 50_u64
        && v20_after == 200_u64
}
