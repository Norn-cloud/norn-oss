#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Permissions {
    bits: u64,
    overflow: Vec<u64>,
}

#[cfg(verus_keep_ghost)]
verus! {
    closed spec fn listed(ids: Seq<u64>, query: u64) -> bool {
        exists |i: int| 0 <= i < ids.len() && #[trigger] ids[i] == query
    }

    closed spec fn member(bits: u64, high: Seq<u64>, query: u64) -> bool {
        if query < 64 {
            (bits >> query) & 1u64 == 1u64
        } else {
            listed(high, query)
        }
    }

    closed spec fn represents(bits: u64, high: Seq<u64>, ids: Seq<u64>) -> bool {
        forall |q: u64| #[trigger] member(bits, high, q) == listed(ids, q)
    }

    #[verifier::verify]
    proof fn append(ids: Seq<u64>, next: u64, query: u64)
        ensures listed(ids.push(next), query) == (listed(ids, query) || next == query),
    {
        if listed(ids.push(next), query) {
            let i = choose |i: int| 0 <= i < ids.push(next).len()
                && #[trigger] ids.push(next)[i] == query;
            if i < ids.len() {
                assert(ids[i] == query);
                assert(listed(ids, query));
            } else {
                assert(i == ids.len());
            }
        } else if listed(ids, query) {
            let i = choose |i: int| 0 <= i < ids.len() && #[trigger] ids[i] == query;
            assert(ids.push(next)[i] == query);
            assert(listed(ids.push(next), query));
        } else if next == query {
            assert(ids.push(next)[ids.len() as int] == query);
            assert(listed(ids.push(next), query));
        }
    }

    #[verifier::verify]
    proof fn extend(bits: u64, high: Seq<u64>, ids: Seq<u64>, next: u64)
        requires represents(bits, high, ids),
        ensures
            next < 64 ==> represents(bits | (1u64 << next), high, ids.push(next)),
            next >= 64 ==> represents(bits, high.push(next), ids.push(next)),
    {
        let updated = if next < 64 { bits | (1u64 << next) } else { bits };
        let overflow = if next < 64 { high } else { high.push(next) };
        assert forall |q: u64| #[trigger] member(updated, overflow, q)
            == listed(ids.push(next), q) by {
            append(ids, next, q);
            assert(member(bits, high, q) == listed(ids, q));
            if next < 64 && q < 64 {
                assert((next < 64u64 && q < 64u64) ==>
                    (((((bits | (1u64 << next)) >> q) & 1u64) == 1u64)
                    == ((((bits >> q) & 1u64) == 1u64) || next == q))) by (bit_vector);
            } else if next >= 64 && q >= 64 {
                append(high, next, q);
            }
        }
        assert(represents(updated, overflow, ids.push(next)));
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Permissions {
    #[cfg_attr(verus_keep_ghost, verus_spec(
        ensures
            forall |q: u64| #[trigger] member(final(self).bits, final(self).overflow@, q)
                == (member(old(self).bits, old(self).overflow@, q) || q == next),
            forall |ids: Seq<u64>| #[trigger] represents(old(self).bits, old(self).overflow@, ids)
                ==> represents(final(self).bits, final(self).overflow@, ids.push(next)),
    ))]
    fn insert(&mut self, next: u64) {
        #[cfg(verus_keep_ghost)]
        proof! {
            let bits = self.bits;
            let high = self.overflow@;
            assert forall |ids: Seq<u64>| #[trigger] represents(bits, high, ids) implies
                ((next < 64 ==> represents(bits | (1u64 << next), high, ids.push(next)))
                && (next >= 64 ==> represents(bits, high.push(next), ids.push(next)))) by {
                extend(bits, high, ids, next);
            }
            if next < 64 {
                assert forall |q: u64| #[trigger] member(bits | (1u64 << next), high, q)
                    == (member(bits, high, q) || q == next) by {
                    assert((next < 64u64 && q < 64u64) ==>
                        (((((bits | (1u64 << next)) >> q) & 1u64) == 1u64)
                        == ((((bits >> q) & 1u64) == 1u64) || next == q))) by (bit_vector);
                }
            } else {
                assert forall |q: u64| #[trigger] member(bits, high.push(next), q)
                    == (member(bits, high, q) || q == next) by {
                    append(high, next, q);
                }
            }
        }
        if next < 64 {
            self.bits |= 1_u64 << next;
        } else {
            self.overflow.push(next);
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        represents(result.bits, result.overflow@, ids@),
    ))]
    pub(crate) fn from_ids(ids: &[u64]) -> Self {
        let mut result = Self {
            bits: 0,
            overflow: Vec::new(),
        };
        let mut index = 0_usize;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |q: u64| !(#[trigger] member(result.bits, result.overflow@, q)) by {
                assert(q < 64u64 ==> ((0u64 >> q) & 1u64) == 0u64) by (bit_vector);
            }
            assert(represents(result.bits, result.overflow@, ids@.take(0)));
        }
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                index <= ids.len(),
                represents(result.bits, result.overflow@, ids@.take(index as int)),
            decreases ids.len() - index,
        ))]
        while index < ids.len() {
            if let Some(&next) = ids.get(index) {
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert(ids@.take(index as int).push(next) =~= ids@.take(index as int + 1));
                }
                result.insert(next);
            }
            index = index.saturating_add(1);
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            if index == ids.len() {
                assert(ids@.take(index as int) =~= ids@);
            }
        }
        result
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result == member(self.bits, self.overflow@, query),
        forall |ids: Seq<u64>| #[trigger] represents(self.bits, self.overflow@, ids)
            ==> result == listed(ids, query),
    ))]
    pub(crate) fn allows(&self, query: u64) -> bool {
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |ids: Seq<u64>| #[trigger] represents(self.bits, self.overflow@, ids)
                implies member(self.bits, self.overflow@, query) == listed(ids, query) by {
                assert(member(self.bits, self.overflow@, query) == listed(ids, query));
            }
        }
        if query < 64 {
            #[cfg(verus_keep_ghost)]
            proof! {
                let bits = self.bits;
                assert(query < 64u64 ==> (((bits & (1u64 << query)) != 0u64)
                    == (((bits >> query) & 1u64) == 1u64))) by (bit_vector);
            }
            return self.bits & (1_u64 << query) != 0;
        }
        let mut index = 0_usize;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                query >= 64,
                index <= self.overflow.len(),
                forall |ids: Seq<u64>| #[trigger] represents(self.bits, self.overflow@, ids)
                    ==> member(self.bits, self.overflow@, query) == listed(ids, query),
                forall |i: int| 0 <= i < index ==> #[trigger] self.overflow@[i] != query,
            decreases self.overflow.len() - index,
        ))]
        while index < self.overflow.len() {
            #[cfg(verus_keep_ghost)]
            proof! {
                if self.overflow@[index as int] == query {
                    assert(listed(self.overflow@, query));
                }
            }
            if matches!(self.overflow.get(index), Some(&id) if id == query) {
                return true;
            }
            index = index.saturating_add(1);
        }
        false
    }
}
