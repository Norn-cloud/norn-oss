#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy, Debug)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Counted {
    pub(crate) records: u64,
    pub(crate) permitted: bool,
}

#[derive(Clone, Copy, Debug)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct CountedAt {
    pub(crate) commit: u64,
    pub(crate) definitions: Option<u64>,
    pub(crate) storage: u32,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn members<K, G>(records: Map<K, G>, group: G) -> Set<K> {
        records.dom().filter(|id: K| records[id] == group)
    }

    pub(crate) closed spec fn visible<K, G>(records: Map<K, G>, permitted: spec_fn(G) -> bool) -> Set<K> {
        records.dom().filter(|id: K| permitted(records[id]))
    }

    pub(crate) closed spec fn after_write<K, G>(records: Map<K, G>, id: K, next: Option<G>) -> Map<K, G> {
        match next {
            Some(group) => records.insert(id, group),
            None => records.remove(id),
        }
    }

    pub(crate) closed spec fn in_group<K, G>(records: Map<K, G>, id: K, group: G) -> bool {
        records.contains_key(id) && records[id] == group
    }

    pub(crate) closed spec fn moved_count(count: int, was_here: bool, is_here: bool) -> int {
        count - (if was_here { 1int } else { 0int }) + (if is_here { 1int } else { 0int })
    }

    pub(crate) closed spec fn permitted_sum(groups: Seq<Counted>) -> int
        decreases groups.len(),
    {
        if groups.len() == 0 {
            0
        } else {
            permitted_sum(groups.drop_last())
                + (if groups.last().permitted { groups.last().records as int } else { 0int })
        }
    }

    pub(crate) closed spec fn kept_for<K, G>(
        records: Map<K, G>, permitted: spec_fn(G) -> bool, groups: Seq<G>, kept: Seq<Counted>,
    ) -> bool {
        groups.len() == kept.len()
            && forall |i: int| 0 <= i < groups.len() ==> (#[trigger] kept[i]).records as int
                == members(records, groups[i]).len() && kept[i].permitted == permitted(groups[i])
    }

    #[verifier::verify]
    pub(crate) proof fn a_write_moves_one_record<K, G>(records: Map<K, G>, id: K, next: Option<G>, group: G)
        ensures
            members(after_write(records, id, next), group).len() == moved_count(
                members(records, group).len() as int, in_group(records, id, group), next == Some(group)),
    {
        let after = after_write(records, id, next);
        let others = members(records, group).remove(id);
        if next == Some(group) {
            assert(members(after, group) =~= others.insert(id));
        } else {
            assert(members(after, group) =~= others);
        }
        if !in_group(records, id, group) {
            assert(others =~= members(records, group));
        }
    }

    #[verifier::verify]
    proof fn permitted_groups_cover<K, G>(
        records: Map<K, G>, permitted: spec_fn(G) -> bool, groups: Seq<G>, kept: Seq<Counted>,
    )
        requires
            groups.no_duplicates(), kept_for(records, permitted, groups, kept),
        ensures
            permitted_sum(kept) == records.dom().filter(
                |id: K| groups.contains(records[id]) && permitted(records[id])).len(),
        decreases groups.len(),
    {
        let seen = |rest: Seq<G>| records.dom().filter(
            |id: K| rest.contains(records[id]) && permitted(records[id]));
        if groups.len() == 0 {
            assert(seen(groups) =~= Set::<K>::empty());
        } else {
            let rest = groups.drop_last();
            let last = groups.last();
            assert forall |i: int| 0 <= i < rest.len() implies (#[trigger] kept.drop_last()[i]).records as int
                == members(records, rest[i]).len() && kept.drop_last()[i].permitted == permitted(rest[i]) by {
                assert(kept.drop_last()[i] == kept[i]);
            }
            permitted_groups_cover(records, permitted, rest, kept.drop_last());
            assert(kept.last() == kept[groups.len() - 1]);
            assert(groups =~= rest.push(last));
            assert(!rest.contains(last)) by {
                if rest.contains(last) {
                    let at = choose |i: int| 0 <= i < rest.len() && rest[i] == last;
                    assert(groups[at] == groups[groups.len() - 1]);
                }
            }
            assert forall |group: G| groups.contains(group) == (rest.contains(group) || group == last) by {
                if rest.contains(group) {
                    let at = choose |i: int| 0 <= i < rest.len() && rest[i] == group;
                    assert(groups[at] == group);
                }
                if group == last { assert(groups[groups.len() - 1] == group); }
                if groups.contains(group) && group != last {
                    let at = choose |i: int| 0 <= i < groups.len() && groups[i] == group;
                    assert(rest[at] == group);
                }
            }
            if permitted(last) {
                assert(seen(groups) =~= seen(rest).union(members(records, last)));
                assert(seen(rest).disjoint(members(records, last)));
                vstd::set_lib::lemma_set_disjoint_lens(seen(rest), members(records, last));
            } else {
                assert(seen(groups) =~= seen(rest));
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn permitted_sum_is_the_full_count<K, G>(
        records: Map<K, G>, permitted: spec_fn(G) -> bool, groups: Seq<G>, kept: Seq<Counted>,
    )
        requires
            groups.no_duplicates(), kept_for(records, permitted, groups, kept),
            forall |id: K| records.contains_key(id) ==> groups.contains(#[trigger] records[id]),
        ensures permitted_sum(kept) == visible(records, permitted).len(),
    {
        permitted_groups_cover(records, permitted, groups, kept);
        assert(visible(records, permitted) =~= records.dom().filter(
            |id: K| groups.contains(records[id]) && permitted(records[id])));
    }

    #[verifier::verify]
    pub(crate) proof fn a_hidden_write_changes_no_count<K, G>(
        records: Map<K, G>, permitted: spec_fn(G) -> bool, id: K, next: Option<G>,
    )
        requires
            !records.contains_key(id) || !permitted(records[id]),
            next matches Some(group) ==> !permitted(group),
        ensures visible(after_write(records, id, next), permitted) == visible(records, permitted),
    {
        assert(visible(after_write(records, id, next), permitted) =~= visible(records, permitted));
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (kept == now),
))]
pub(crate) fn counted_now(kept: CountedAt, now: CountedAt) -> bool {
    let same_definitions = match (kept.definitions, now.definitions) {
        (Some(kept), Some(now)) => kept == now,
        (None, None) => true,
        _ => false,
    };
    same_definitions && kept.commit == now.commit && kept.storage == now.storage
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r matches Some(next) ==> next == (CountedAt { commit: next.commit, ..kept }) && next.commit == kept.commit + 1,
    (r is None) == (kept.commit == u64::MAX),
))]
#[allow(
    clippy::manual_map,
    reason = "Verus checks this match; `Option::map` would hide the commit behind a closure"
)]
pub(crate) fn counted_after_commit(kept: CountedAt) -> Option<CountedAt> {
    match kept.commit.checked_add(1) {
        Some(commit) => Some(CountedAt {
            commit,
            definitions: kept.definitions,
            storage: kept.storage,
        }),
        None => None,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    (r is Some) == (0 <= moved_count(count as int, was_here, is_here) <= u64::MAX && (!was_here || count > 0)),
    r matches Some(next) ==> next as int == moved_count(count as int, was_here, is_here),
))]
pub(crate) const fn count_after_write(count: u64, was_here: bool, is_here: bool) -> Option<u64> {
    match (was_here, is_here) {
        (true, false) => count.checked_sub(1),
        (false, true) => count.checked_add(1),
        (true, true) if count == 0 => None,
        (true, true) | (false, false) => Some(count),
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r matches Some(next) ==> next as int == total + (if group.permitted { group.records as int } else { 0int }),
))]
const fn with_group(total: u64, group: Counted) -> Option<u64> {
    if group.permitted {
        total.checked_add(group.records)
    } else {
        Some(total)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r matches Some(total) ==> total as int == permitted_sum(groups@),
))]
pub(crate) fn permitted_total(groups: &[Counted]) -> Option<u64> {
    let mut total = 0_u64;
    let mut at = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            at <= groups@.len(),
            total as int == permitted_sum(groups@.take(at as int)),
        decreases groups@.len() - at,
    ))]
    while at < groups.len() {
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(groups@.take(at as int + 1).drop_last() =~= groups@.take(at as int));
            assert(groups@.take(at as int + 1).last() == groups@[at as int]);
        }
        total = with_group(total, *groups.get(at)?)?;
        at = at.checked_add(1)?;
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(groups@.take(groups@.len() as int) =~= groups@);
    }
    Some(total)
}
