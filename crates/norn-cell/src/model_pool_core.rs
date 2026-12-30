#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct PoolSlot {
    pub(crate) model_hash: u64,
    pub(crate) payload_id: u64,
    pub(crate) ref_count: u64,
    pub(crate) last_used_tick: u64,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct PoolState {
    pub(crate) entries: Vec<PoolSlot>,
    pub(crate) max_entries: usize,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum PoolError {
    PayloadHashMismatch,
    RefCountOverflow,
    PoolFullPinned,
    InvalidSlot,
    RefCountUnderflow,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open(crate) spec fn unique_model_hashes(entries: Seq<PoolSlot>) -> bool {
        forall |i: int, j: int|
            0 <= i < entries.len() && 0 <= j < entries.len() && i != j
            ==> (#[trigger] entries[i]).model_hash != (#[trigger] entries[j]).model_hash
    }

    pub open(crate) spec fn has_model_hash(entries: Seq<PoolSlot>, model_hash: u64) -> bool {
        exists |i: int| 0 <= i < entries.len() && (#[trigger] entries[i]).model_hash == model_hash
    }

    pub open(crate) spec fn is_lru_unpinned(entries: Seq<PoolSlot>, idx: int) -> bool {
        0 <= idx < entries.len()
            && entries[idx].ref_count == 0_u64
            && forall |i: int|
                0 <= i < entries.len() && (#[trigger] entries[i]).ref_count == 0_u64
                ==> entries[idx].last_used_tick <= entries[i].last_used_tick
    }

    pub open(crate) spec fn all_pinned(entries: Seq<PoolSlot>) -> bool {
        forall |i: int| 0 <= i < entries.len() ==> (#[trigger] entries[i]).ref_count > 0_u64
    }

    pub open(crate) spec fn acquire_post(
        before: PoolState,
        after: PoolState,
        model_hash: u64,
        payload_id: u64,
        tick: u64,
        r: Result<usize, PoolError>,
    ) -> bool {
        &&& after.wf()
        &&& after.max_entries == before.max_entries
        &&& (r is Err ==> after.entries@ == before.entries@)
        &&& (r matches Ok(idx) ==> (idx as int) < after.entries@.len()
            && after.entries@[idx as int].model_hash == model_hash
            && after.entries@[idx as int].payload_id == payload_id
            && after.entries@[idx as int].ref_count > 0_u64
            && after.entries@[idx as int].last_used_tick == tick)
        &&& (forall |i: int|
            0 <= i < before.entries@.len()
            && (#[trigger] before.entries@[i]).model_hash == model_hash
            && before.entries@[i].payload_id == payload_id
            && before.entries@[i].ref_count < u64::MAX
            ==> (r matches Ok(idx) && idx as int == i)
                && after.entries@.len() == before.entries@.len()
                && after.entries@[i].ref_count == before.entries@[i].ref_count + 1_u64
                && (forall |j: int| 0 <= j < before.entries@.len() && j != i
                    ==> (#[trigger] after.entries@[j]) == before.entries@[j]))
        &&& (forall |i: int|
            0 <= i < before.entries@.len()
            && (#[trigger] before.entries@[i]).model_hash == model_hash
            && before.entries@[i].payload_id != payload_id
            ==> r == Err(PoolError::PayloadHashMismatch))
        &&& (forall |i: int|
            0 <= i < before.entries@.len()
            && (#[trigger] before.entries@[i]).model_hash == model_hash
            && before.entries@[i].payload_id == payload_id
            && before.entries@[i].ref_count == u64::MAX
            ==> r == Err(PoolError::RefCountOverflow))
        &&& (!has_model_hash(before.entries@, model_hash)
            && before.entries@.len() < before.max_entries
            ==> (r matches Ok(idx) && idx as int == before.entries@.len())
                && after.entries@.len() == before.entries@.len() + 1
                && after.entries@[before.entries@.len() as int].ref_count == 1_u64
                && (forall |j: int| 0 <= j < before.entries@.len()
                    ==> (#[trigger] after.entries@[j]) == before.entries@[j]))
        &&& (!has_model_hash(before.entries@, model_hash)
            && before.entries@.len() >= before.max_entries
            && all_pinned(before.entries@)
            ==> r == Err(PoolError::PoolFullPinned))
        &&& (!has_model_hash(before.entries@, model_hash)
            && before.entries@.len() >= before.max_entries
            && !all_pinned(before.entries@)
            ==> (r matches Ok(idx)
                && is_lru_unpinned(before.entries@, idx as int)
                && after.entries@.len() == before.entries@.len()
                && after.entries@[idx as int].ref_count == 1_u64
                && (forall |j: int| 0 <= j < before.entries@.len() && j != idx as int
                    ==> (#[trigger] after.entries@[j]) == before.entries@[j])))
        &&& (forall |i: int|
            0 <= i < before.entries@.len()
            && (#[trigger] before.entries@[i]).ref_count > 0_u64
            ==> i < after.entries@.len()
                && after.entries@[i].model_hash == before.entries@[i].model_hash
                && after.entries@[i].payload_id == before.entries@[i].payload_id
                && after.entries@[i].ref_count >= before.entries@[i].ref_count)
    }

    pub open(crate) spec fn release_post(
        before: PoolState,
        after: PoolState,
        slot_index: usize,
        r: Result<u64, PoolError>,
    ) -> bool {
        &&& after.wf()
        &&& after.max_entries == before.max_entries
        &&& after.entries@.len() == before.entries@.len()
        &&& ((slot_index as int) >= before.entries@.len()
            ==> r == Err(PoolError::InvalidSlot) && after.entries@ == before.entries@)
        &&& ((slot_index as int) < before.entries@.len()
            && before.entries@[slot_index as int].ref_count == 0_u64
            ==> r == Err(PoolError::RefCountUnderflow) && after.entries@ == before.entries@)
        &&& ((slot_index as int) < before.entries@.len()
            && before.entries@[slot_index as int].ref_count > 0_u64
            ==> r == Ok((before.entries@[slot_index as int].ref_count - 1_u64) as u64)
                && after.entries@[slot_index as int].model_hash
                    == before.entries@[slot_index as int].model_hash
                && after.entries@[slot_index as int].payload_id
                    == before.entries@[slot_index as int].payload_id
                && after.entries@[slot_index as int].last_used_tick
                    == before.entries@[slot_index as int].last_used_tick
                && after.entries@[slot_index as int].ref_count as int
                    == before.entries@[slot_index as int].ref_count as int - 1
                && (forall |j: int| 0 <= j < before.entries@.len() && j != slot_index as int
                    ==> (#[trigger] after.entries@[j]) == before.entries@[j]))
    }

    impl PoolState {
        pub open(crate) spec fn wf(self) -> bool {
            self.entries@.len() <= self.max_entries && unique_model_hashes(self.entries@)
        }
    }

    proof fn lemma_same_hash_update_preserves_unique(
        before: Seq<PoolSlot>,
        after: Seq<PoolSlot>,
        idx: int,
    )
        requires
            unique_model_hashes(before),
            0 <= idx < before.len(),
            after.len() == before.len(),
            after[idx].model_hash == before[idx].model_hash,
            forall |j: int| 0 <= j < before.len() && j != idx ==> (#[trigger] after[j]) == before[j],
        ensures
            unique_model_hashes(after),
    {
        assert forall |i: int, j: int|
            0 <= i < after.len() && 0 <= j < after.len() && i != j
            implies (#[trigger] after[i]).model_hash != (#[trigger] after[j]).model_hash
        by {
            assert(after[i].model_hash == before[i].model_hash);
            assert(after[j].model_hash == before[j].model_hash);
        }
    }

    proof fn lemma_absent_hash_push_preserves_unique(
        before: Seq<PoolSlot>,
        fresh: PoolSlot,
    )
        requires
            unique_model_hashes(before),
            !has_model_hash(before, fresh.model_hash),
        ensures
            unique_model_hashes(before.push(fresh)),
    {
        let after = before.push(fresh);
        assert forall |i: int, j: int|
            0 <= i < after.len() && 0 <= j < after.len() && i != j
            implies (#[trigger] after[i]).model_hash != (#[trigger] after[j]).model_hash
        by {
            if i == before.len() {
                assert(after[j] == before[j]);
                assert(before[j].model_hash != fresh.model_hash);
            } else if j == before.len() {
                assert(after[i] == before[i]);
                assert(before[i].model_hash != fresh.model_hash);
            } else {
                assert(after[i] == before[i]);
                assert(after[j] == before[j]);
            }
        }
    }

    proof fn lemma_absent_hash_replace_preserves_unique(
        before: Seq<PoolSlot>,
        after: Seq<PoolSlot>,
        idx: int,
        fresh: PoolSlot,
    )
        requires
            unique_model_hashes(before),
            !has_model_hash(before, fresh.model_hash),
            0 <= idx < before.len(),
            after.len() == before.len(),
            after[idx] == fresh,
            forall |j: int| 0 <= j < before.len() && j != idx ==> (#[trigger] after[j]) == before[j],
        ensures
            unique_model_hashes(after),
    {
        assert forall |i: int, j: int|
            0 <= i < after.len() && 0 <= j < after.len() && i != j
            implies (#[trigger] after[i]).model_hash != (#[trigger] after[j]).model_hash
        by {
            if i == idx {
                assert(after[j] == before[j]);
                assert(before[j].model_hash != fresh.model_hash);
            } else if j == idx {
                assert(after[i] == before[i]);
                assert(before[i].model_hash != fresh.model_hash);
            } else {
                assert(after[i] == before[i]);
                assert(after[j] == before[j]);
            }
        }
    }

    pub(crate) proof fn unique_model_hashes_in_pool(
        pool: PoolState,
        i: int,
        j: int,
    )
        requires
            pool.wf(),
            0 <= i < pool.entries@.len(),
            0 <= j < pool.entries@.len(),
            pool.entries@[i].model_hash == pool.entries@[j].model_hash,
        ensures
            i == j,
    {}

    pub(crate) proof fn acquire_reuses_existing_without_allocation(
        before: PoolState,
        after: PoolState,
        existing: int,
        model_hash: u64,
        payload_id: u64,
        tick: u64,
        r: Result<usize, PoolError>,
    )
        requires
            before.wf(),
            0 <= existing < before.entries@.len(),
            before.entries@[existing].model_hash == model_hash,
            before.entries@[existing].payload_id == payload_id,
            before.entries@[existing].ref_count < u64::MAX,
            acquire_post(before, after, model_hash, payload_id, tick, r),
        ensures
            r matches Ok(idx) && idx as int == existing,
            after.entries@.len() == before.entries@.len(),
            after.entries@[existing].ref_count == before.entries@[existing].ref_count + 1_u64,
            after.wf(),
    {}

    pub(crate) proof fn eviction_never_drops_pinned_slot(
        before: PoolState,
        after: PoolState,
        pinned: int,
        model_hash: u64,
        payload_id: u64,
        tick: u64,
        r: Result<usize, PoolError>,
    )
        requires
            before.wf(),
            0 <= pinned < before.entries@.len(),
            before.entries@[pinned].ref_count > 0_u64,
            acquire_post(before, after, model_hash, payload_id, tick, r),
        ensures
            pinned < after.entries@.len(),
            after.entries@[pinned].model_hash == before.entries@[pinned].model_hash,
            after.entries@[pinned].payload_id == before.entries@[pinned].payload_id,
            after.entries@[pinned].ref_count >= before.entries@[pinned].ref_count,
            after.entries@[pinned].ref_count > 0_u64,
    {}

    pub(crate) proof fn release_preserves_other_slots_and_decrements_target(
        before: PoolState,
        after: PoolState,
        slot_index: usize,
        other: int,
        r: Result<u64, PoolError>,
    )
        requires
            before.wf(),
            (slot_index as int) < before.entries@.len(),
            before.entries@[slot_index as int].ref_count > 0_u64,
            0 <= other < before.entries@.len(),
            other != slot_index as int,
            release_post(before, after, slot_index, r),
        ensures
            r == Ok((before.entries@[slot_index as int].ref_count - 1_u64) as u64),
            after.entries@[slot_index as int].ref_count as int
                == before.entries@[slot_index as int].ref_count as int - 1,
            after.entries@[other] == before.entries@[other],
            after.wf(),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r matches Some(idx) ==> (idx as int) < entries@.len()
        && entries@[idx as int].model_hash == model_hash,
    r is None ==> !has_model_hash(entries@, model_hash),
))]
pub(crate) fn find_slot(entries: &[PoolSlot], model_hash: u64) -> Option<usize> {
    let mut idx: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            idx <= entries@.len(),
            forall |i: int| 0 <= i < idx as int ==> (#[trigger] entries@[i]).model_hash != model_hash,
        decreases entries@.len() - idx,
    ))]
    while idx < entries.len() {
        let slot = entries.get(idx)?;
        if slot.model_hash == model_hash {
            return Some(idx);
        }
        idx = idx.saturating_add(1_usize);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        if has_model_hash(entries@, model_hash) {
            let w = choose |i: int| 0 <= i < entries@.len() && entries@[i].model_hash == model_hash;
            assert(w < idx as int);
            assert(entries@[w].model_hash != model_hash);
        }
    }
    None
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r matches Some(idx) ==> is_lru_unpinned(entries@, idx as int),
    r is None ==> all_pinned(entries@),
))]
pub(crate) fn find_lru_unpinned(entries: &[PoolSlot]) -> Option<usize> {
    let mut idx: usize = 0_usize;
    let mut best_idx: Option<usize> = None;
    let mut best_tick: u64 = 0_u64;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            idx <= entries@.len(),
            best_idx is None ==> forall |i: int| 0 <= i < idx as int
                ==> (#[trigger] entries@[i]).ref_count > 0_u64,
            best_idx matches Some(b) ==> (b as int) < idx as int
                && entries@[b as int].ref_count == 0_u64
                && entries@[b as int].last_used_tick == best_tick
                && forall |i: int| 0 <= i < idx as int && (#[trigger] entries@[i]).ref_count == 0_u64
                    ==> best_tick <= entries@[i].last_used_tick,
        decreases entries@.len() - idx,
    ))]
    while idx < entries.len() {
        let slot = entries.get(idx)?;
        if slot.ref_count == 0_u64 && (best_idx.is_none() || slot.last_used_tick < best_tick) {
            best_idx = Some(idx);
            best_tick = slot.last_used_tick;
        }
        idx = idx.saturating_add(1_usize);
    }
    best_idx
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl PoolState {
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
        r.wf(),
        r.entries@.len() == 0,
        r.max_entries == max_entries,
    ))]
    pub(crate) const fn new(max_entries: usize) -> Self {
        Self {
            entries: Vec::new(),
            max_entries,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        requires old(self).wf(),
        ensures acquire_post(*old(self), *final(self), model_hash, payload_id, tick, r),
    ))]
    pub(crate) fn acquire(
        &mut self,
        model_hash: u64,
        payload_id: u64,
        tick: u64,
    ) -> Result<usize, PoolError> {
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost old_entries = self.entries@;
        }
        if let Some(existing_idx) = find_slot(&self.entries, model_hash) {
            return self.acquire_existing(existing_idx, payload_id, tick);
        }
        let fresh = PoolSlot {
            model_hash,
            payload_id,
            ref_count: 1_u64,
            last_used_tick: tick,
        };
        if self.entries.len() < self.max_entries {
            let idx = self.entries.len();
            self.entries.push(fresh);
            #[cfg(verus_keep_ghost)]
            proof! {
                lemma_absent_hash_push_preserves_unique(old_entries, fresh);
            }
            return Ok(idx);
        }
        let Some(evict_idx) = find_lru_unpinned(&self.entries) else {
            return Err(PoolError::PoolFullPinned);
        };
        if let Some(slot) = self.entries.get_mut(evict_idx) {
            *slot = fresh;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            lemma_absent_hash_replace_preserves_unique(
                old_entries,
                self.entries@,
                evict_idx as int,
                fresh,
            );
        }
        Ok(evict_idx)
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        requires
            old(self).wf(),
            (existing_idx as int) < old(self).entries@.len(),
        ensures acquire_post(
            *old(self),
            *final(self),
            old(self).entries@[existing_idx as int].model_hash,
            payload_id,
            tick,
            r,
        ),
    ))]
    fn acquire_existing(
        &mut self,
        existing_idx: usize,
        payload_id: u64,
        tick: u64,
    ) -> Result<usize, PoolError> {
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost old_entries = self.entries@;
        }
        let Some(existing_ref) = self.entries.get(existing_idx) else {
            return Err(PoolError::InvalidSlot);
        };
        let existing = *existing_ref;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(old_entries[existing_idx as int].model_hash == existing.model_hash);
            assert(has_model_hash(old_entries, existing.model_hash));
        }
        if existing.payload_id != payload_id {
            return Err(PoolError::PayloadHashMismatch);
        }
        let Some(next_rc) = existing.ref_count.checked_add(1_u64) else {
            return Err(PoolError::RefCountOverflow);
        };
        let updated = PoolSlot {
            model_hash: existing.model_hash,
            payload_id: existing.payload_id,
            ref_count: next_rc,
            last_used_tick: tick,
        };
        if let Some(slot) = self.entries.get_mut(existing_idx) {
            *slot = updated;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            lemma_same_hash_update_preserves_unique(old_entries, self.entries@, existing_idx as int);
        }
        Ok(existing_idx)
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        requires old(self).wf(),
        ensures release_post(*old(self), *final(self), slot_index, r),
    ))]
    pub(crate) fn release(&mut self, slot_index: usize) -> Result<u64, PoolError> {
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost old_entries = self.entries@;
        }
        let Some(existing_ref) = self.entries.get(slot_index) else {
            return Err(PoolError::InvalidSlot);
        };
        let existing = *existing_ref;
        let Some(next_rc) = existing.ref_count.checked_sub(1_u64) else {
            return Err(PoolError::RefCountUnderflow);
        };
        let updated = PoolSlot {
            model_hash: existing.model_hash,
            payload_id: existing.payload_id,
            ref_count: next_rc,
            last_used_tick: existing.last_used_tick,
        };
        if let Some(slot) = self.entries.get_mut(slot_index) {
            *slot = updated;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            lemma_same_hash_update_preserves_unique(old_entries, self.entries@, slot_index as int);
        }
        Ok(next_rc)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r))]
pub(crate) fn witness_model_pool_dedups_and_evicts() -> bool {
    let mut pool = PoolState::new(2_usize);
    let Ok(s0) = pool.acquire(101_u64, 1_u64, 10_u64) else {
        return false;
    };
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(pool.entries@.len() == 1 && pool.entries@[0].model_hash == 101_u64);
    }
    let Ok(s0_dup) = pool.acquire(101_u64, 1_u64, 11_u64) else {
        return false;
    };
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(s0_dup == 0_usize && pool.entries@.len() == 1 && pool.entries@[0].ref_count == 2_u64);
    }
    let Err(PoolError::PayloadHashMismatch) = pool.acquire(101_u64, 999_u64, 12_u64) else {
        return false;
    };
    let Ok(s1) = pool.acquire(202_u64, 2_u64, 13_u64) else {
        return false;
    };
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(s1 == 1_usize && pool.entries@.len() == 2);
        assert(pool.entries@[0].ref_count == 2_u64 && pool.entries@[1].ref_count == 1_u64);
        assert(all_pinned(pool.entries@));
    }
    let Err(PoolError::PoolFullPinned) = pool.acquire(303_u64, 3_u64, 14_u64) else {
        return false;
    };
    let Ok(rc1) = pool.release(s1) else {
        return false;
    };
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(rc1 == 0_u64 && pool.entries@[1].ref_count == 0_u64);
        assert(!all_pinned(pool.entries@));
    }
    let Ok(s2) = pool.acquire(303_u64, 3_u64, 15_u64) else {
        return false;
    };
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(s2 == 1_usize && pool.entries@[0].model_hash == 101_u64);
    }
    s0 == 0_usize
        && s0_dup == 0_usize
        && s1 == 1_usize
        && rc1 == 0_u64
        && s2 == 1_usize
        && pool.entries.len() == 2_usize
}
