#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
const HALF: u128 = 0x8000_0000_0000_0000_0000_0000_0000_0000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct Wide {
    high: u64,
    low: u128,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct BucketSum {
    records: u64,
    present: u64,
    lifted: Wide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct Totals {
    pub records: u64,
    pub present: u64,
    pub sum: Option<i128>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct Placed {
    pub bucket: usize,
    pub value: Option<i128>,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn listed_in<K>(records: Map<K, Placed>, buckets: Set<int>) -> Set<K> {
        records.dom().filter(|id: K| buckets.contains(records[id].bucket as int))
    }

    pub open spec fn valued_in<K>(records: Map<K, Placed>, buckets: Set<int>) -> Set<K> {
        records.dom().filter(
            |id: K| buckets.contains(records[id].bucket as int) && records[id].value is Some)
    }

    pub open spec fn value_of<K>(records: Map<K, Placed>, id: K) -> int {
        match records[id].value { Some(value) => value as int, None => 0int }
    }

    pub open spec fn full_sum<K>(records: Map<K, Placed>, ids: Set<K>) -> int
        decreases ids.len(),
    {
        if ids.len() == 0 {
            0
        } else {
            let id = ids.choose();
            full_sum(records, ids.remove(id)) + value_of(records, id)
        }
    }

    pub open spec fn half() -> int { 0x8000_0000_0000_0000_0000_0000_0000_0000 }

    impl Wide {
        pub closed spec fn value(self) -> int {
            self.high * 0x1_0000_0000_0000_0000 * 0x1_0000_0000_0000_0000 + self.low
        }
    }

    impl BucketSum {
        pub closed spec fn counted(self) -> int { self.records as int }
        pub closed spec fn valued(self) -> int { self.present as int }
        pub closed spec fn total(self) -> int { self.lifted.value() - self.present * half() }
    }

    pub open spec fn recounted<K>(records: Map<K, Placed>, buckets: Set<int>, kept: BucketSum) -> bool {
        &&& kept.counted() == listed_in(records, buckets).len()
        &&& kept.valued() == valued_in(records, buckets).len()
        &&& kept.total() == full_sum(records, valued_in(records, buckets))
    }

    pub open spec fn all_recounted<K>(records: Map<K, Placed>, kept: Seq<BucketSum>) -> bool {
        &&& forall |id: K| #[trigger] records.contains_key(id) ==> records[id].bucket < kept.len()
        &&& forall |at: int| 0 <= at < kept.len() ==> recounted(records, set![at], #[trigger] kept[at])
    }

    pub open spec fn members(at: Seq<usize>) -> Set<int>
        decreases at.len(),
    {
        if at.len() == 0 { Set::empty() } else { members(at.drop_last()).insert(at.last() as int) }
    }

    pub open spec fn after_write<K>(records: Map<K, Placed>, id: K, next: Option<Placed>) -> Map<K, Placed> {
        match next {
            Some(placed) => records.insert(id, placed),
            None => records.remove(id),
        }
    }

    pub open spec fn stored_at<K>(records: Map<K, Placed>, id: K) -> Option<Placed> {
        if records.contains_key(id) { Some(records[id]) } else { None }
    }

    pub open spec fn one(on: bool) -> int { if on { 1 } else { 0 } }

    pub open spec fn amount(value: Option<i128>) -> int {
        match value { Some(value) => value as int, None => 0int }
    }

    proof fn one_more_id<K>(records: Map<K, Placed>, ids: Set<K>, id: K)
        requires !ids.contains(id),
        ensures full_sum(records, ids.insert(id)) == full_sum(records, ids) + value_of(records, id),
        decreases ids.len(),
    {
        let all = ids.insert(id);
        let picked = all.choose();
        assert(all.contains(id));
        assert(all.len() == ids.len() + 1);
        assert(all.contains(picked));
        if picked == id {
            assert(all.remove(id) =~= ids);
        } else {
            let rest = ids.remove(picked);
            assert(all.remove(picked) =~= rest.insert(id));
            assert(ids =~= rest.insert(picked));
            one_more_id(records, rest, id);
            one_more_id(records, rest, picked);
        }
    }

    proof fn same_values_same_sum<K>(left: Map<K, Placed>, right: Map<K, Placed>, ids: Set<K>)
        requires forall |id: K| #[trigger] ids.contains(id) ==> value_of(left, id) == value_of(right, id),
        ensures full_sum(left, ids) == full_sum(right, ids),
        decreases ids.len(),
    {
        if ids.len() != 0 {
            let picked = ids.choose();
            assert(ids.contains(picked));
            same_values_same_sum(left, right, ids.remove(picked));
        }
    }

    proof fn a_write_moves_one_record<K>(records: Map<K, Placed>, id: K, next: Option<Placed>, bucket: int)
        ensures ({
            let after = after_write(records, id, next);
            let only = set![bucket];
            let was = stored_at(records, id) matches Some(old) && old.bucket == bucket;
            let is = next matches Some(new) && new.bucket == bucket;
            let old_value = if was { records[id].value } else { None };
            let new_value = if is { next->0.value } else { None };
            &&& listed_in(after, only).len() == listed_in(records, only).len() - one(was) + one(is)
            &&& valued_in(after, only).len() == valued_in(records, only).len()
                    - one(old_value is Some) + one(new_value is Some)
            &&& full_sum(after, valued_in(after, only)) == full_sum(records, valued_in(records, only))
                    - amount(old_value) + amount(new_value)
        }),
    {
        let after = after_write(records, id, next);
        let only = set![bucket];
        let listed = listed_in(records, only).remove(id);
        let valued = valued_in(records, only).remove(id);
        if listed_in(records, only).contains(id) {
            assert(listed_in(records, only) =~= listed.insert(id));
        } else {
            assert(listed_in(records, only) =~= listed);
        }
        if listed_in(after, only).contains(id) {
            assert(listed_in(after, only) =~= listed.insert(id));
        } else {
            assert(listed_in(after, only) =~= listed);
        }
        same_values_same_sum(records, after, valued);
        if valued_in(records, only).contains(id) {
            assert(valued_in(records, only) =~= valued.insert(id));
            one_more_id(records, valued, id);
        } else {
            assert(valued_in(records, only) =~= valued);
        }
        if valued_in(after, only).contains(id) {
            assert(valued_in(after, only) =~= valued.insert(id));
            one_more_id(after, valued, id);
        } else {
            assert(valued_in(after, only) =~= valued);
        }
    }

    proof fn two_parts_one_sum<K>(records: Map<K, Placed>, left: Set<K>, right: Set<K>)
        requires left.disjoint(right),
        ensures full_sum(records, left.union(right)) == full_sum(records, left) + full_sum(records, right),
        decreases right.len(),
    {
        if right.len() == 0 {
            assert(left.union(right) =~= left);
        } else {
            let picked = right.choose();
            assert(right.contains(picked));
            let rest = right.remove(picked);
            two_parts_one_sum(records, left, rest);
            assert(left.union(right) =~= left.union(rest).insert(picked));
            one_more_id(records, left.union(rest), picked);
        }
    }

    proof fn one_more_bucket<K>(records: Map<K, Placed>, seen: Set<int>, bucket: int)
        requires !seen.contains(bucket),
        ensures
            listed_in(records, seen.insert(bucket)).len()
                == listed_in(records, seen).len() + listed_in(records, set![bucket]).len(),
            valued_in(records, seen.insert(bucket)).len()
                == valued_in(records, seen).len() + valued_in(records, set![bucket]).len(),
            full_sum(records, valued_in(records, seen.insert(bucket)))
                == full_sum(records, valued_in(records, seen))
                    + full_sum(records, valued_in(records, set![bucket])),
    {
        let all = seen.insert(bucket);
        let only = set![bucket];
        assert(listed_in(records, all) =~= listed_in(records, seen).union(listed_in(records, only)));
        assert(valued_in(records, all) =~= valued_in(records, seen).union(valued_in(records, only)));
        vstd::set_lib::lemma_set_disjoint_lens(listed_in(records, seen), listed_in(records, only));
        vstd::set_lib::lemma_set_disjoint_lens(valued_in(records, seen), valued_in(records, only));
        two_parts_one_sum(records, valued_in(records, seen), valued_in(records, only));
    }

    pub proof fn a_hidden_write_changes_no_answer<K>(
        records: Map<K, Placed>, shown: Set<int>, id: K, next: Option<Placed>, was: BucketSum, is: BucketSum,
    )
        requires
            recounted(records, shown, was),
            recounted(after_write(records, id, next), shown, is),
            stored_at(records, id) matches Some(old) ==> !shown.contains(old.bucket as int),
            next matches Some(new) ==> !shown.contains(new.bucket as int),
        ensures
            was.counted() == is.counted(),
            was.valued() == is.valued(),
            was.total() == is.total(),
    {
        let after = after_write(records, id, next);
        assert(listed_in(after, shown) =~= listed_in(records, shown));
        assert(valued_in(after, shown) =~= valued_in(records, shown));
        same_values_same_sum(records, after, valued_in(records, shown));
    }

    proof fn at_least_one<K>(records: Map<K, Placed>, id: K, bucket: int)
        requires records.contains_key(id), records[id].bucket == bucket,
        ensures
            listed_in(records, set![bucket]).len() >= 1,
            records[id].value is Some ==> valued_in(records, set![bucket]).len() >= 1,
            valued_in(records, set![bucket]).len() <= listed_in(records, set![bucket]).len(),
            listed_in(records, set![bucket]).len() <= records.dom().len(),
    {
        assert(listed_in(records, set![bucket]).contains(id));
        if records[id].value is Some {
            assert(valued_in(records, set![bucket]).contains(id));
        }
        sizes(records, set![bucket]);
    }

    proof fn sizes<K>(records: Map<K, Placed>, buckets: Set<int>)
        ensures
            valued_in(records, buckets).len() <= listed_in(records, buckets).len(),
            listed_in(records, buckets).len() <= records.dom().len(),
    {
        vstd::set_lib::lemma_len_subset(valued_in(records, buckets), listed_in(records, buckets));
        vstd::set_lib::lemma_len_subset(listed_in(records, buckets), records.dom());
    }

    proof fn sum_stays_in_range<K>(records: Map<K, Placed>, ids: Set<K>)
        ensures
            -(ids.len() * half()) <= full_sum(records, ids),
            full_sum(records, ids) <= ids.len() * (half() - 1),
        decreases ids.len(),
    {
        if ids.len() != 0 {
            let picked = ids.choose();
            assert(ids.contains(picked));
            sum_stays_in_range(records, ids.remove(picked));
            assert(ids.remove(picked).len() == ids.len() - 1);
            assert(ids.len() * half() == ids.remove(picked).len() * half() + half()) by (nonlinear_arith)
                requires ids.remove(picked).len() == ids.len() - 1;
            assert(ids.len() * (half() - 1) == ids.remove(picked).len() * (half() - 1) + (half() - 1)) by (nonlinear_arith)
                requires ids.remove(picked).len() == ids.len() - 1;
        }
    }

    proof fn none_or_one(present: u64)
        ensures
            present == 0 ==> present * half() == 0,
            present == 1 ==> present * half() == half(),
    {
        assert(present == 0 ==> present * half() == 0) by (nonlinear_arith);
        assert(present == 1 ==> present * half() == half()) by (nonlinear_arith);
    }

    proof fn a_real_store_is_covered()
        ensures ({
            let records = Map::<u64, Placed>::empty()
                .insert(1, Placed { bucket: 0, value: Some(5) })
                .insert(2, Placed { bucket: 0, value: None });
            let kept = seq![
                BucketSum { records: 2, present: 1, lifted: Wide { high: 0, low: (half() + 5) as u128 } },
                BucketSum { records: 0, present: 0, lifted: Wide { high: 0, low: 0 } },
            ];
            let wrong = BucketSum { records: 2, present: 1, lifted: Wide { high: 0, low: (half() + 6) as u128 } };
            &&& all_recounted(records, kept)
            &&& !all_recounted(records, kept.update(0, wrong))
            &&& !all_recounted(records, Seq::empty())
        }),
    {
        let none = Map::<u64, Placed>::empty();
        let first = none.insert(1, Placed { bucket: 0, value: Some(5) });
        let both = first.insert(2, Placed { bucket: 0, value: None });
        let kept = seq![
            BucketSum { records: 2, present: 1, lifted: Wide { high: 0, low: (half() + 5) as u128 } },
            BucketSum { records: 0, present: 0, lifted: Wide { high: 0, low: 0 } },
        ];
        none_or_one(0);
        none_or_one(1);
        assert forall |at: int| 0 <= at < 2 implies recounted(both, set![at], #[trigger] kept[at]) by {
            assert(listed_in(none, set![at]) =~= Set::<u64>::empty());
            assert(valued_in(none, set![at]) =~= Set::<u64>::empty());
            a_write_moves_one_record(none, 1, Some(Placed { bucket: 0, value: Some(5) }), at);
            a_write_moves_one_record(first, 2, Some(Placed { bucket: 0, value: None }), at);
        }
        let wrong = BucketSum { records: 2, present: 1, lifted: Wide { high: 0, low: (half() + 6) as u128 } };
        assert(kept.update(0, wrong)[0] == wrong);
        assert(recounted(both, set![0int], kept[0]));
        assert(!recounted(both, set![0int], wrong));
        assert(both.contains_key(1));
    }

    pub open spec fn in_list(place: Option<Placed>, len: nat) -> bool {
        place matches Some(place) ==> place.bucket < len
    }

    pub open spec fn value_at(place: Option<Placed>, at: int) -> Option<i128> {
        match place { Some(place) => if place.bucket == at { place.value } else { None }, None => None }
    }

    pub open spec fn is_at(place: Option<Placed>, at: int) -> bool {
        place matches Some(place) && place.bucket == at
    }

    pub open spec fn moved(was: BucketSum, is: BucketSum, at: int, before: Option<Placed>, after: Option<Placed>) -> bool {
        let (left, joined) = (value_at(before, at), value_at(after, at));
        &&& is.counted() == was.counted() - one(is_at(before, at)) + one(is_at(after, at))
        &&& is.valued() == was.valued() - one(left is Some) + one(joined is Some)
        &&& is.total() == was.total() - amount(left) + amount(joined)
    }

    pub open spec fn can_leave(kept: BucketSum, value: Option<i128>) -> bool {
        &&& kept.counted() >= 1
        &&& kept.valued() >= one(value is Some)
        &&& kept.total() - amount(value) + (kept.valued() - one(value is Some)) * half() >= 0
    }

    pub open spec fn can_enter(counted: int, valued: int, total: int, value: Option<i128>) -> bool {
        &&& counted < u64::MAX
        &&& valued + one(value is Some) <= u64::MAX
        &&& total + amount(value) <= (valued + one(value is Some)) * half()
    }

    pub open spec fn joins(left: BucketSum, right: BucketSum) -> bool {
        &&& left.counted() + right.counted() <= u64::MAX
        &&& left.valued() + right.valued() <= u64::MAX
        &&& left.total() + right.total() <= (left.valued() + right.valued()) * half()
    }

    pub open spec fn fits(kept: Seq<BucketSum>, before: Option<Placed>, after: Option<Placed>) -> bool {
        &&& before matches Some(old) ==> old.bucket < kept.len() && can_leave(kept[old.bucket as int], old.value)
        &&& after matches Some(new) ==> new.bucket < kept.len() && ({
            let kept = kept[new.bucket as int];
            match before {
                Some(old) => if old.bucket == new.bucket {
                    can_enter(kept.counted() - 1, kept.valued() - one(old.value is Some),
                        kept.total() - amount(old.value), new.value)
                } else {
                    can_enter(kept.counted(), kept.valued(), kept.total(), new.value)
                },
                None => can_enter(kept.counted(), kept.valued(), kept.total(), new.value),
            }
        })
    }

    proof fn a_real_write_fits<K>(records: Map<K, Placed>, kept: Seq<BucketSum>, id: K, after: Option<Placed>)
        requires
            all_recounted(records, kept), records.dom().len() < u64::MAX,
            after matches Some(new) ==> new.bucket < kept.len(),
        ensures fits(kept, stored_at(records, id), after),
    {
        let before = stored_at(records, id);
        if let Some(was) = before {
            let at = was.bucket as int;
            assert(recounted(records, set![at], kept[at]));
            at_least_one(records, id, at);
            a_write_moves_one_record(records, id, None, at);
            sum_stays_in_range(records.remove(id), valued_in(records.remove(id), set![at]));
        }
        if let Some(next_place) = after {
            let at = next_place.bucket as int;
            assert(recounted(records, set![at], kept[at]));
            let next = after_write(records, id, after);
            a_write_moves_one_record(records, id, after, at);
            sizes(next, set![at]);
            assert(next.dom().len() <= records.dom().len() + 1);
            sum_stays_in_range(next, valued_in(next, set![at]));
            assert(valued_in(next, set![at]).len() * (half() - 1)
                <= valued_in(next, set![at]).len() * half()) by (nonlinear_arith);
        }
    }
}

impl Wide {
    #[cfg_attr(verus_keep_ghost, verus_spec(all => ensures
        all matches Some(all) ==> all.value() == self.value() + more.value(),
        self.value() + more.value() < 0x1_0000_0000_0000_0000 * 0x1_0000_0000_0000_0000 * 0x1_0000_0000_0000_0000
            ==> all is Some,
    ))]
    const fn plus(self, more: Self) -> Option<Self> {
        let Some(high) = self.high.checked_add(more.high) else {
            return None;
        };
        match self.low.checked_add(more.low) {
            Some(low) => Some(Self { high, low }),
            None => match high.checked_add(1) {
                Some(high) => Some(Self {
                    high,
                    low: self.low.wrapping_add(more.low),
                }),
                None => None,
            },
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(rest => ensures
        rest matches Some(rest) ==> rest.value() == self.value() - less.value(),
        (rest is Some) == (self.value() >= less.value()),
    ))]
    const fn minus(self, less: Self) -> Option<Self> {
        let Some(high) = self.high.checked_sub(less.high) else {
            return None;
        };
        match self.low.checked_sub(less.low) {
            Some(low) => Some(Self { high, low }),
            None => match high.checked_sub(1) {
                Some(high) => Some(Self {
                    high,
                    low: self.low.wrapping_sub(less.low),
                }),
                None => None,
            },
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(all => ensures
    all.value() == value + half(),
))]
const fn lifted_value(value: i128) -> Wide {
    #[allow(
        clippy::as_conversions,
        clippy::cast_sign_loss,
        clippy::arithmetic_side_effects,
        reason = "both branches are in range"
    )]
    let low: u128 = if value >= 0 {
        value as u128 + HALF
    } else {
        (value + i128::MAX + 1) as u128
    };
    Wide { high: 0, low }
}

#[cfg_attr(verus_keep_ghost, verus_spec(all => ensures
    all.value() == count * half(),
))]
const fn halves(count: u64) -> Wide {
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(count * half() == (count / 2) * 0x1_0000_0000_0000_0000 * 0x1_0000_0000_0000_0000
            + (count % 2) * 0x8000_0000_0000_0000_0000_0000_0000_0000) by (nonlinear_arith)
            requires
                count == 2 * (count / 2) + count % 2,
                half() == 0x8000_0000_0000_0000_0000_0000_0000_0000;
    }
    Wide {
        high: count / 2,
        low: if count % 2 == 1 { HALF } else { 0 },
    }
}

impl BucketSum {
    #[cfg_attr(verus_keep_ghost, verus_spec(rest => ensures
        rest matches Some(rest) ==> rest.counted() == self.counted() - 1
            && rest.valued() == self.valued() - one(value is Some)
            && rest.total() == self.total() - amount(value),
        self.counted() >= 1 && self.valued() >= one(value is Some)
            && self.total() - amount(value) + (self.valued() - one(value is Some)) * half() >= 0 ==> rest is Some,
    ))]
    fn without(self, value: Option<i128>) -> Option<Self> {
        let records = self.records.checked_sub(1)?;
        let Some(value) = value else {
            return Some(Self {
                records,
                present: self.present,
                lifted: self.lifted,
            });
        };
        let present = self.present.checked_sub(1)?;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(self.present * half() == (self.present - 1) * half() + half()) by (nonlinear_arith);
        }
        let lifted = self.lifted.minus(lifted_value(value))?;
        Some(Self {
            records,
            present,
            lifted,
        })
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(all => ensures
        all matches Some(all) ==> all.counted() == self.counted() + 1
            && all.valued() == self.valued() + one(value is Some)
            && all.total() == self.total() + amount(value),
        self.counted() < u64::MAX && self.valued() + one(value is Some) <= u64::MAX
            && self.total() + amount(value) <= (self.valued() + one(value is Some)) * half() ==> all is Some,
    ))]
    fn with(self, value: Option<i128>) -> Option<Self> {
        let records = self.records.checked_add(1)?;
        let Some(value) = value else {
            return Some(Self {
                records,
                present: self.present,
                lifted: self.lifted,
            });
        };
        let present = self.present.checked_add(1)?;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert((self.present + 1) * half() == self.present * half() + half()) by (nonlinear_arith);
            assert((self.present + 1) * half() * 2
                < 0x1_0000_0000_0000_0000 * 0x1_0000_0000_0000_0000 * 0x1_0000_0000_0000_0000) by (nonlinear_arith)
                requires
                    self.present + 1 <= u64::MAX,
                    half() == 0x8000_0000_0000_0000_0000_0000_0000_0000;
        }
        let lifted = self.lifted.plus(lifted_value(value))?;
        Some(Self {
            records,
            present,
            lifted,
        })
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(all => ensures
        all matches Some(all) ==> all.counted() == self.counted() + more.counted()
            && all.valued() == self.valued() + more.valued()
            && all.total() == self.total() + more.total(),
        self.counted() + more.counted() <= u64::MAX && self.valued() + more.valued() <= u64::MAX
            && self.total() + more.total() <= (self.valued() + more.valued()) * half() ==> all is Some,
    ))]
    fn joined(self, more: Self) -> Option<Self> {
        let records = self.records.checked_add(more.records)?;
        let present = self.present.checked_add(more.present)?;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert((self.present + more.present) * half() == self.present * half() + more.present * half()) by (nonlinear_arith);
            assert((self.present + more.present) * half() * 2
                < 0x1_0000_0000_0000_0000 * 0x1_0000_0000_0000_0000 * 0x1_0000_0000_0000_0000) by (nonlinear_arith)
                requires
                    self.present + more.present <= u64::MAX,
                    half() == 0x8000_0000_0000_0000_0000_0000_0000_0000;
        }
        let lifted = self.lifted.plus(more.lifted)?;
        Some(Self {
            records,
            present,
            lifted,
        })
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(all => ensures
        all.records == self.counted(),
        all.present == self.valued(),
        all.sum matches Some(sum) ==> sum == self.total(),
        (all.sum is Some) == (i128::MIN <= self.total() <= i128::MAX),
    ))]
    #[must_use]
    pub const fn totals(self) -> Totals {
        let halves = halves(self.present);
        let sum = match self.lifted.minus(halves) {
            Some(Wide { high: 0, low }) if low < HALF => Some(low as i128),
            Some(_) => None,
            None => match halves.minus(self.lifted) {
                Some(Wide { high: 0, low }) if low < HALF => Some(-(low as i128)),
                Some(Wide { high: 0, low }) if low == HALF => Some(i128::MIN),
                _ => None,
            },
        };
        Totals {
            records: self.records,
            present: self.present,
            sum,
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    ensures
        final(kept)@ == (if at < old(kept)@.len() { old(kept)@.update(at as int, next) } else { old(kept)@ }),
))]
fn replace(kept: &mut Vec<BucketSum>, at: usize, next: BucketSum) {
    if let Some(bucket) = kept.get_mut(at) {
        *bucket = next;
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(at => ensures
    at == old(kept)@.len(),
    final(kept)@.len() == old(kept)@.len() + 1,
    forall |other: int| 0 <= other < at ==> final(kept)@[other] == old(kept)@[other],
    final(kept)@[at as int].counted() == 0,
    final(kept)@[at as int].valued() == 0,
    final(kept)@[at as int].total() == 0,
    forall |records: Map<Seq<char>, Placed>| #[trigger] all_recounted(records, old(kept)@)
        ==> all_recounted(records, final(kept)@),
))]
pub fn new_bucket(kept: &mut Vec<BucketSum>) -> usize {
    let at = kept.len();
    #[cfg(verus_keep_ghost)]
    proof_decl! {
        let ghost first = kept@;
    }
    kept.push(BucketSum {
        records: 0,
        present: 0,
        lifted: Wide { high: 0, low: 0 },
    });
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall |records: Map<Seq<char>, Placed>| #[trigger] all_recounted(records, first)
            implies all_recounted(records, kept@) by {
            assert(listed_in(records, set![at as int]) =~= Set::<Seq<char>>::empty());
            assert(valued_in(records, set![at as int]) =~= Set::<Seq<char>>::empty());
            assert forall |other: int| 0 <= other < kept@.len()
                implies recounted(records, set![other], #[trigger] kept@[other]) by {
                if other < at {
                    assert(kept@[other] == first[other]);
                }
            }
        }
    }
    at
}

#[cfg_attr(verus_keep_ghost, verus_spec(written => ensures
    final(kept)@.len() == old(kept)@.len(),
    !written ==> final(kept)@ == old(kept)@,
    written ==> in_list(before, old(kept)@.len()) && in_list(after, old(kept)@.len()),
    written ==> forall |at: int| 0 <= at < old(kept)@.len()
        ==> moved(old(kept)@[at], #[trigger] final(kept)@[at], at, before, after),
    forall |records: Map<Seq<char>, Placed>, id: Seq<char>|
        all_recounted(records, old(kept)@) && stored_at(records, id) == before
        && records.dom().len() < u64::MAX
        && (after matches Some(new) ==> new.bucket < old(kept)@.len())
        ==> written && all_recounted(#[trigger] after_write(records, id, after), final(kept)@),
))]
pub fn write_record(
    kept: &mut Vec<BucketSum>,
    before: Option<Placed>,
    after: Option<Placed>,
) -> bool {
    #[cfg(verus_keep_ghost)]
    proof_decl! {
        let ghost first = kept@;
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall |records: Map<Seq<char>, Placed>, id: Seq<char>|
            all_recounted(records, first) && #[trigger] stored_at(records, id) == before
            && records.dom().len() < u64::MAX
            && (after matches Some(new) ==> new.bucket < first.len())
            implies fits(first, before, after) by {
            a_real_write_fits(records, first, id, after);
        }
    }
    let left = match before {
        None => None,
        Some(old) => match kept.get(old.bucket) {
            None => return false,
            Some(bucket) => match bucket.without(old.value) {
                None => return false,
                Some(rest) => Some((old.bucket, rest)),
            },
        },
    };
    let joined = match after {
        None => None,
        Some(new) => {
            let base = match (left, kept.get(new.bucket)) {
                (Some((at, rest)), Some(_)) if at == new.bucket => rest,
                (_, Some(bucket)) => *bucket,
                (_, None) => return false,
            };
            match base.with(new.value) {
                None => return false,
                Some(all) => Some((new.bucket, all)),
            }
        }
    };
    if let Some((at, rest)) = left {
        replace(kept, at, rest);
    }
    if let Some((at, all)) = joined {
        replace(kept, at, all);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall |records: Map<Seq<char>, Placed>, id: Seq<char>|
            all_recounted(records, first) && stored_at(records, id) == before
            && records.dom().len() < u64::MAX
            && (after matches Some(new) ==> new.bucket < first.len())
            implies all_recounted(#[trigger] after_write(records, id, after), kept@) by {
            assert forall |at: int| 0 <= at < kept@.len()
                implies recounted(after_write(records, id, after), set![at], #[trigger] kept@[at]) by {
                assert(recounted(records, set![at], first[at]));
                a_write_moves_one_record(records, id, after, at);
            }
        }
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(all => ensures
    all is Some ==> forall |i: int, j: int| 0 <= i < j < at@.len() ==> at@[i] < at@[j],
    all is Some ==> forall |i: int| 0 <= i < at@.len() ==> at@[i] < kept@.len(),
    forall |records: Map<Seq<char>, Placed>|
        #[trigger] all_recounted(records, kept@) && records.dom().len() <= u64::MAX
        && (forall |i: int, j: int| 0 <= i < j < at@.len() ==> at@[i] < at@[j])
        && (forall |i: int| 0 <= i < at@.len() ==> at@[i] < kept@.len())
        ==> all is Some && recounted(records, members(at@), all->0),
))]
pub fn joined_buckets(kept: &[BucketSum], at: &[usize]) -> Option<BucketSum> {
    let size = kept.len();
    let mut all = BucketSum {
        records: 0,
        present: 0,
        lifted: Wide { high: 0, low: 0 },
    };
    let mut next = 0_usize;
    let mut seen = 0_usize;
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall |records: Map<Seq<char>, Placed>| #[trigger] all_recounted(records, kept@)
            implies recounted(records, members(at@.take(0)), all) by {
            assert(at@.take(0).len() == 0);
            assert(listed_in(records, members(at@.take(0))) =~= Set::<Seq<char>>::empty());
            assert(valued_in(records, members(at@.take(0))) =~= Set::<Seq<char>>::empty());
            none_or_one(0);
        }
    }
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            seen <= at@.len(),
            size == kept@.len(),
            forall |i: int, j: int| 0 <= i < j < seen ==> at@[i] < at@[j],
            forall |i: int| 0 <= i < seen ==> at@[i] < next,
            next <= size,
            seen > 0 ==> next == at@[seen - 1] + 1,
            seen == 0 ==> next == 0,
            forall |bucket: int| #[trigger] members(at@.take(seen as int)).contains(bucket) ==> 0 <= bucket < next,
            forall |records: Map<Seq<char>, Placed>|
                #[trigger] all_recounted(records, kept@) && records.dom().len() <= u64::MAX
                ==> recounted(records, members(at@.take(seen as int)), all),
        decreases at@.len() - seen,
    ))]
    while seen < at.len() {
        let bucket = *at.get(seen)?;
        if bucket < next || bucket >= size {
            return None;
        }
        let part = *kept.get(bucket)?;
        #[cfg(verus_keep_ghost)]
        proof! {
            let ahead = at@.take(seen as int + 1);
            assert(ahead.drop_last() =~= at@.take(seen as int));
            assert(ahead.last() == bucket);
            assert(members(ahead) == members(at@.take(seen as int)).insert(bucket as int));
            assert forall |records: Map<Seq<char>, Placed>|
                #[trigger] all_recounted(records, kept@) && records.dom().len() <= u64::MAX
                implies joins(all, part) by {
                assert(recounted(records, set![bucket as int], kept@[bucket as int]));
                one_more_bucket(records, members(at@.take(seen as int)), bucket as int);
                sizes(records, members(ahead));
                sum_stays_in_range(records, valued_in(records, members(ahead)));
                assert(valued_in(records, members(ahead)).len() * (half() - 1)
                    <= valued_in(records, members(ahead)).len() * half()) by (nonlinear_arith);
            }
        }
        all = all.joined(part)?;
        next = bucket.checked_add(1)?;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |records: Map<Seq<char>, Placed>|
                #[trigger] all_recounted(records, kept@) && records.dom().len() <= u64::MAX
                implies recounted(records, members(at@.take(seen as int + 1)), all) by {
                assert(recounted(records, set![bucket as int], kept@[bucket as int]));
                one_more_bucket(records, members(at@.take(seen as int)), bucket as int);
            }
        }
        seen = seen.checked_add(1)?;
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(at@.take(at@.len() as int) =~= at@);
    }
    Some(all)
}

#[cfg(verus_keep_ghost)]
verus! {
    proof fn starts_empty(kept: Seq<BucketSum>)
        requires kept.len() == 0,
        ensures all_recounted(Map::<Seq<char>, Placed>::empty(), kept),
    {
    }

    fn a_real_history() {
        let ghost paper = "paper"@;
        let ghost memo = "memo"@;
        let ghost none = Map::<Seq<char>, Placed>::empty();
        let mut kept: Vec<BucketSum> = Vec::new();
        proof {
            reveal_strlit("paper");
            reveal_strlit("memo");
            assert(paper.len() != memo.len());
            starts_empty(kept@);
        }
        let north = new_bucket(&mut kept);
        let south = new_bucket(&mut kept);
        let in_north = Some(Placed { bucket: north, value: Some(i128::MAX) });
        let changed = Some(Placed { bucket: north, value: Some(-7i128) });
        let in_south = Some(Placed { bucket: south, value: None });

        let ghost first = after_write(none, paper, in_north);
        assert(stored_at(none, paper) == None::<Placed>);
        let written = write_record(&mut kept, None, in_north);
        assert(written && all_recounted(first, kept@));

        let ghost second = after_write(first, memo, in_north);
        assert(stored_at(first, memo) == None::<Placed>);
        let written = write_record(&mut kept, None, in_north);
        assert(written && all_recounted(second, kept@));

        let ghost third = after_write(second, paper, changed);
        assert(stored_at(second, paper) == in_north);
        let written = write_record(&mut kept, in_north, changed);
        assert(written && all_recounted(third, kept@));

        let ghost fourth = after_write(third, memo, in_south);
        assert(stored_at(third, memo) == in_north);
        let written = write_record(&mut kept, in_north, in_south);
        assert(written && all_recounted(fourth, kept@));

        let mut shown: Vec<usize> = Vec::new();
        shown.push(north);
        shown.push(south);
        let all = joined_buckets(kept.as_slice(), shown.as_slice());
        proof {
            let only_north = seq![north];
            reveal_with_fuel(members, 3);
            assert(shown@.drop_last() =~= only_north);
            assert(only_north.drop_last() =~= Seq::<usize>::empty());
            assert(members(only_north) =~= set![0int]);
            assert(members(shown@) =~= set![0int].insert(1int));
            one_more_bucket(fourth, set![0int], 1int);
            assert(recounted(fourth, set![0int], kept@[0]));
            assert(recounted(fourth, set![1int], kept@[1]));
        }
        assert(all is Some);
        if let Some(all) = all {
            let totals = all.totals();
            assert(totals.records == 2 && totals.present == 1 && totals.sum == Some(-7i128));
        }

        let ghost fifth = after_write(fourth, paper, None);
        assert(stored_at(fourth, paper) == changed);
        let written = write_record(&mut kept, changed, None);
        assert(written && all_recounted(fifth, kept@));
    }
}
