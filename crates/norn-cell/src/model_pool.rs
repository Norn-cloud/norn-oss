use std::fmt;
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use transparency_sha2::{Digest as _, Sha256};

use crate::model_pool_core::{
    PoolError, PoolState, find_lru_unpinned, find_slot, witness_model_pool_dedups_and_evicts,
};

#[must_use]
pub fn hash_model_bytes(canonical_bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"norn.cell.compiled-model/1\0");
    hasher.update(canonical_bytes);
    hasher.finalize().into()
}

#[must_use]
pub fn verify_pool_core_witness() -> bool {
    witness_model_pool_dedups_and_evicts()
}

fn hash_u64_key(digest: &[u8; 32]) -> u64 {
    let Some((prefix, _rest)) = digest.split_first_chunk::<8>() else {
        return 0_u64;
    };
    u64::from_le_bytes(*prefix)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ModelPoolError {
    #[error("compiled model 64-bit hash key collided with distinct 256-bit digest")]
    HashPrefixCollision,
    #[error("compiled model reference count overflowed u64::MAX")]
    RefCountOverflow,
    #[error("shared model pool is at capacity and all loaded models are actively pinned")]
    PoolFullPinned,
    #[error("shared model pool payload identifier space exhausted")]
    PayloadIdExhausted,
    #[error("shared model pool logical tick counter exhausted")]
    TickExhausted,
    #[error("shared model pool slot table diverged from verified core state")]
    InternalSlotMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ModelAcquireError<E> {
    #[error(transparent)]
    Pool(#[from] ModelPoolError),
    #[error("compiled model builder failed: {0}")]
    Build(E),
}

const fn map_pool_error(error: PoolError) -> ModelPoolError {
    match error {
        PoolError::PayloadHashMismatch => ModelPoolError::HashPrefixCollision,
        PoolError::RefCountOverflow => ModelPoolError::RefCountOverflow,
        PoolError::PoolFullPinned => ModelPoolError::PoolFullPinned,
        PoolError::InvalidSlot | PoolError::RefCountUnderflow => {
            ModelPoolError::InternalSlotMismatch
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelPoolStats {
    pub capacity: usize,
    pub loaded_models: usize,
    pub pinned_models: usize,
    pub active_leases: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub releases: u64,
}

struct SlotEntry<T> {
    digest: [u8; 32],
    payload_id: u64,
    value: Arc<T>,
}

struct PoolInner<T> {
    core: PoolState,
    slots: Vec<SlotEntry<T>>,
    next_tick: u64,
    next_payload_id: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
    releases: u64,
}

impl<T> PoolInner<T> {
    const fn new(max_entries: usize) -> Self {
        Self {
            core: PoolState::new(max_entries),
            slots: Vec::new(),
            next_tick: 1_u64,
            next_payload_id: 1_u64,
            hits: 0_u64,
            misses: 0_u64,
            evictions: 0_u64,
            releases: 0_u64,
        }
    }

    fn take_tick(&mut self) -> Result<u64, ModelPoolError> {
        let tick = self.next_tick;
        self.next_tick = tick
            .checked_add(1_u64)
            .ok_or(ModelPoolError::TickExhausted)?;
        Ok(tick)
    }

    fn take_payload_id(&mut self) -> Result<u64, ModelPoolError> {
        let id = self.next_payload_id;
        self.next_payload_id = id
            .checked_add(1_u64)
            .ok_or(ModelPoolError::PayloadIdExhausted)?;
        Ok(id)
    }
}

#[doc = r"```compile_fail,E0451
use norn_cell::model_pool::ModelLease;
fn missing<T>() -> T { unreachable!() }
fn forge() -> ModelLease<u32> {
    ModelLease {
        pool: missing(),
        slot_index: 0,
        model_hash: [0; 32],
        value: missing(),
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_cell::model_pool::ModelLease;
fn tamper(mut lease: ModelLease<u32>) {
    lease.slot_index = 99;
}
```"]
#[doc = r"```compile_fail,E0277
use norn_cell::model_pool::ModelLease;
fn require_clone<T: Clone>() {}
fn bypass() {
    require_clone::<ModelLease<u32>>();
}
```"]
#[must_use]
pub struct ModelLease<T> {
    pool: Arc<Mutex<PoolInner<T>>>,
    slot_index: usize,
    model_hash: [u8; 32],
    value: Arc<T>,
}

impl<T> ModelLease<T> {
    #[must_use]
    pub const fn model_hash(&self) -> &[u8; 32] {
        &self.model_hash
    }

    #[must_use]
    pub const fn slot_index(&self) -> usize {
        self.slot_index
    }

    #[must_use]
    pub fn shared_strong_count(&self) -> usize {
        Arc::strong_count(&self.value)
    }
}

impl<T> Deref for ModelLease<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.value
    }
}

impl<T> Drop for ModelLease<T> {
    fn drop(&mut self) {
        let mut inner = lock_inner(&self.pool);
        if PoolState::release(&mut inner.core, self.slot_index).is_ok() {
            inner.releases = inner.releases.saturating_add(1_u64);
        }
    }
}

impl<T> fmt::Debug for ModelLease<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelLease")
            .field("slot_index", &self.slot_index)
            .field("strong_count", &Arc::strong_count(&self.value))
            .finish_non_exhaustive()
    }
}

#[doc = r"```compile_fail,E0451
use norn_cell::model_pool::SharedModelPool;
fn missing<T>() -> T { unreachable!() }
fn forge() -> SharedModelPool<u32> {
    SharedModelPool { inner: missing() }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_cell::model_pool::SharedModelPool;
fn tamper(pool: SharedModelPool<u32>) {
    let _ = pool.inner;
}
```"]
pub struct SharedModelPool<T> {
    inner: Arc<Mutex<PoolInner<T>>>,
}

impl<T> Clone for SharedModelPool<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<T> fmt::Debug for SharedModelPool<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let stats = self.stats();
        f.debug_struct("SharedModelPool")
            .field("capacity", &stats.capacity)
            .field("loaded_models", &stats.loaded_models)
            .field("pinned_models", &stats.pinned_models)
            .field("active_leases", &stats.active_leases)
            .finish_non_exhaustive()
    }
}

fn lock_inner<T>(mutex: &Mutex<PoolInner<T>>) -> MutexGuard<'_, PoolInner<T>> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<T> SharedModelPool<T> {
    #[must_use]
    pub fn new(max_entries: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(PoolInner::new(max_entries))),
        }
    }

    pub fn acquire<F, E>(
        &self,
        canonical_bytes: &[u8],
        build: F,
    ) -> Result<ModelLease<T>, ModelAcquireError<E>>
    where
        F: FnOnce(&[u8]) -> Result<T, E>,
    {
        let model_hash = hash_model_bytes(canonical_bytes);
        let key64 = hash_u64_key(&model_hash);
        {
            let mut inner = lock_inner(&self.inner);
            if let Some(existing_idx) = find_slot(&inner.core.entries, key64) {
                return self
                    .acquire_hit(&mut inner, existing_idx, key64, model_hash)
                    .map_err(ModelAcquireError::Pool);
            }
            let has_room = inner.core.entries.len() < inner.core.max_entries
                || find_lru_unpinned(&inner.core.entries).is_some();
            if !has_room {
                return Err(ModelAcquireError::Pool(ModelPoolError::PoolFullPinned));
            }
        }
        let built = Arc::new(build(canonical_bytes).map_err(ModelAcquireError::Build)?);
        let mut deferred_drop: Option<Arc<T>> = None;
        let lease_result = {
            let mut inner = lock_inner(&self.inner);
            if let Some(existing_idx) = find_slot(&inner.core.entries, key64) {
                deferred_drop = Some(built);
                self.acquire_hit(&mut inner, existing_idx, key64, model_hash)
            } else {
                self.insert_built(&mut inner, key64, model_hash, built, &mut deferred_drop)
            }
        };
        drop(deferred_drop);
        lease_result.map_err(ModelAcquireError::Pool)
    }

    fn insert_built(
        &self,
        inner: &mut PoolInner<T>,
        key64: u64,
        model_hash: [u8; 32],
        built: Arc<T>,
        deferred_drop: &mut Option<Arc<T>>,
    ) -> Result<ModelLease<T>, ModelPoolError> {
        let tick = match inner.take_tick() {
            Ok(tick) => tick,
            Err(err) => {
                *deferred_drop = Some(built);
                return Err(err);
            }
        };
        let payload_id = match inner.take_payload_id() {
            Ok(id) => id,
            Err(err) => {
                *deferred_drop = Some(built);
                return Err(err);
            }
        };
        let prior_len = inner.core.entries.len();
        let slot_index = match PoolState::acquire(&mut inner.core, key64, payload_id, tick) {
            Ok(idx) => idx,
            Err(err) => {
                *deferred_drop = Some(built);
                return Err(map_pool_error(err));
            }
        };
        let entry = SlotEntry {
            digest: model_hash,
            payload_id,
            value: Arc::clone(&built),
        };
        if slot_index == prior_len {
            inner.slots.push(entry);
        } else {
            let Some(slot) = inner.slots.get_mut(slot_index) else {
                *deferred_drop = Some(built);
                return Err(ModelPoolError::InternalSlotMismatch);
            };
            let evicted = std::mem::replace(slot, entry);
            *deferred_drop = Some(evicted.value);
            inner.evictions = inner.evictions.saturating_add(1_u64);
        }
        inner.misses = inner.misses.saturating_add(1_u64);
        Ok(ModelLease {
            pool: Arc::clone(&self.inner),
            slot_index,
            model_hash,
            value: built,
        })
    }

    fn acquire_hit(
        &self,
        inner: &mut PoolInner<T>,
        existing_idx: usize,
        key64: u64,
        model_hash: [u8; 32],
    ) -> Result<ModelLease<T>, ModelPoolError> {
        let (stored_digest, stored_payload_id, value) = {
            let entry = inner
                .slots
                .get(existing_idx)
                .ok_or(ModelPoolError::InternalSlotMismatch)?;
            (entry.digest, entry.payload_id, Arc::clone(&entry.value))
        };
        let requested_payload_id = if stored_digest == model_hash {
            stored_payload_id
        } else {
            stored_payload_id.wrapping_add(1_u64)
        };
        let tick = inner.take_tick()?;
        let slot_index = PoolState::acquire(&mut inner.core, key64, requested_payload_id, tick)
            .map_err(map_pool_error)?;
        inner.hits = inner.hits.saturating_add(1_u64);
        Ok(ModelLease {
            pool: Arc::clone(&self.inner),
            slot_index,
            model_hash,
            value,
        })
    }

    #[must_use]
    pub fn stats(&self) -> ModelPoolStats {
        let inner = lock_inner(&self.inner);
        let mut pinned_models: usize = 0_usize;
        let mut active_leases: u64 = 0_u64;
        for slot in &inner.core.entries {
            if slot.ref_count > 0_u64 {
                pinned_models = pinned_models.saturating_add(1_usize);
                active_leases = active_leases.saturating_add(slot.ref_count);
            }
        }
        ModelPoolStats {
            capacity: inner.core.max_entries,
            loaded_models: inner.core.entries.len(),
            pinned_models,
            active_leases,
            hits: inner.hits,
            misses: inner.misses,
            evictions: inner.evictions,
            releases: inner.releases,
        }
    }

    #[must_use]
    pub fn capacity(&self) -> usize {
        lock_inner(&self.inner).core.max_entries
    }

    #[must_use]
    pub fn len(&self) -> usize {
        lock_inner(&self.inner).core.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0_usize
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    struct CompiledPackFixture {
        pack_index: usize,
        rules: Vec<String>,
    }

    struct DropHookModel {
        pool: Option<SharedModelPool<Self>>,
        drops: Arc<AtomicUsize>,
        observed_capacity: Arc<AtomicUsize>,
    }

    impl Drop for DropHookModel {
        fn drop(&mut self) {
            if let Some(pool) = &self.pool {
                let stats = pool.stats();
                self.observed_capacity
                    .store(stats.capacity, Ordering::SeqCst);
            }
            self.drops.fetch_add(1_usize, Ordering::SeqCst);
        }
    }

    #[test]
    fn thousand_tenants_across_five_packs_share_five_arcs() {
        let pool: SharedModelPool<CompiledPackFixture> = SharedModelPool::new(16_usize);
        let builds = AtomicUsize::new(0_usize);
        let pack_bytes: Vec<Vec<u8>> = (0_usize..5_usize)
            .map(|pack_idx| format!("pack-canonical-ir-v2-{pack_idx}").into_bytes())
            .collect();

        let mut leases = Vec::with_capacity(1_000_usize);
        for tenant_idx in 0_usize..1_000_usize {
            let pack_idx = tenant_idx.checked_rem(5_usize).unwrap_or(0_usize);
            let bytes = &pack_bytes[pack_idx];
            let expected_hash = hash_model_bytes(bytes);
            let lease = pool
                .acquire(bytes, |raw| -> Result<CompiledPackFixture, Infallible> {
                    assert_eq!(raw, bytes.as_slice());
                    builds.fetch_add(1_usize, Ordering::SeqCst);
                    Ok(CompiledPackFixture {
                        pack_index: pack_idx,
                        rules: vec![format!("rule-{pack_idx}-a"), format!("rule-{pack_idx}-b")],
                    })
                })
                .expect("acquire within capacity succeeds");
            assert_eq!(lease.pack_index, pack_idx);
            assert_eq!(lease.model_hash(), &expected_hash);
            leases.push(lease);
        }

        assert_eq!(builds.load(Ordering::SeqCst), 5_usize);
        assert_eq!(pool.len(), 5_usize);
        let stats = pool.stats();
        assert_eq!(stats.loaded_models, 5_usize);
        assert_eq!(stats.pinned_models, 5_usize);
        assert_eq!(stats.active_leases, 1_000_u64);
        assert_eq!(stats.misses, 5_u64);
        assert_eq!(stats.hits, 995_u64);
        assert_eq!(stats.evictions, 0_u64);

        for lease in &leases {
            assert_eq!(lease.shared_strong_count(), 201_usize);
        }

        drop(leases);
        let after_drop = pool.stats();
        assert_eq!(after_drop.loaded_models, 5_usize);
        assert_eq!(after_drop.pinned_models, 0_usize);
        assert_eq!(after_drop.active_leases, 0_u64);
        assert_eq!(after_drop.releases, 1_000_u64);
    }

    #[test]
    fn lru_evicts_unpinned_while_keeping_pinned_leases_alive() {
        let pool: SharedModelPool<String> = SharedModelPool::new(3_usize);
        let build_text = |raw: &[u8]| -> Result<String, Infallible> {
            Ok(String::from_utf8_lossy(raw).into_owned())
        };

        let lease_a = pool.acquire(b"model-a", build_text).expect("admit a");
        let lease_b = pool.acquire(b"model-b", build_text).expect("admit b");
        let lease_c = pool.acquire(b"model-c", build_text).expect("admit c");
        assert_eq!(lease_a.slot_index(), 0_usize);
        assert_eq!(lease_b.slot_index(), 1_usize);
        assert_eq!(lease_c.slot_index(), 2_usize);

        drop(lease_a);
        drop(lease_b);

        let lease_d = pool
            .acquire(b"model-d", build_text)
            .expect("evict lru unpinned a");
        assert_eq!(lease_d.slot_index(), 0_usize);
        assert_eq!(&*lease_c, "model-c");
        assert_eq!(&*lease_d, "model-d");

        let lease_e = pool
            .acquire(b"model-e", build_text)
            .expect("evict remaining unpinned b");
        assert_eq!(lease_e.slot_index(), 1_usize);
        assert_eq!(&*lease_c, "model-c");
        assert_eq!(&*lease_d, "model-d");
        assert_eq!(&*lease_e, "model-e");

        let stats = pool.stats();
        assert_eq!(stats.loaded_models, 3_usize);
        assert_eq!(stats.pinned_models, 3_usize);
        assert_eq!(stats.evictions, 2_u64);
    }

    #[test]
    fn pool_full_pinned_fails_closed_without_building() {
        let pool: SharedModelPool<u64> = SharedModelPool::new(2_usize);

        let lease_a = pool
            .acquire(b"pinned-a", |_raw| -> Result<u64, Infallible> { Ok(1_u64) })
            .expect("admit a");
        let _lease_b = pool
            .acquire(b"pinned-b", |_raw| -> Result<u64, Infallible> { Ok(2_u64) })
            .expect("admit b");

        let builder_called = AtomicUsize::new(0_usize);
        let err = pool
            .acquire(b"overflow-c", |_raw| -> Result<u64, Infallible> {
                builder_called.fetch_add(1_usize, Ordering::SeqCst);
                Ok(3_u64)
            })
            .expect_err("saturated pinned pool must fail closed");
        assert_eq!(err, ModelAcquireError::Pool(ModelPoolError::PoolFullPinned));
        assert_eq!(builder_called.load(Ordering::SeqCst), 0_usize);

        drop(lease_a);
        let lease_c = pool
            .acquire(b"overflow-c", |_raw| -> Result<u64, Infallible> {
                Ok(3_u64)
            })
            .expect("released slot becomes evictable");
        assert_eq!(*lease_c, 3_u64);
        assert_eq!(lease_c.slot_index(), 0_usize);
    }

    #[test]
    fn builder_and_evicted_drop_reentrancy_do_not_deadlock() {
        let pool: SharedModelPool<DropHookModel> = SharedModelPool::new(1_usize);
        let drops = Arc::new(AtomicUsize::new(0_usize));
        let observed_capacity = Arc::new(AtomicUsize::new(0_usize));

        let lease_a = pool
            .acquire(
                b"reentrant-a",
                |_raw| -> Result<DropHookModel, Infallible> {
                    let stats = pool.stats();
                    assert_eq!(stats.capacity, 1_usize);
                    assert_eq!(stats.loaded_models, 0_usize);
                    Ok(DropHookModel {
                        pool: Some(pool.clone()),
                        drops: Arc::clone(&drops),
                        observed_capacity: Arc::clone(&observed_capacity),
                    })
                },
            )
            .expect("re-entrant builder must not deadlock");
        drop(lease_a);
        assert_eq!(drops.load(Ordering::SeqCst), 0_usize);

        let lease_b = pool
            .acquire(
                b"reentrant-b",
                |_raw| -> Result<DropHookModel, Infallible> {
                    let stats = pool.stats();
                    assert_eq!(stats.loaded_models, 1_usize);
                    assert_eq!(stats.pinned_models, 0_usize);
                    Ok(DropHookModel {
                        pool: None,
                        drops: Arc::clone(&drops),
                        observed_capacity: Arc::clone(&observed_capacity),
                    })
                },
            )
            .expect("eviction dropping DropHookModel must not deadlock");
        assert_eq!(drops.load(Ordering::SeqCst), 1_usize);
        assert_eq!(observed_capacity.load(Ordering::SeqCst), 1_usize);
        drop(lease_b);
        drop(pool);
        assert_eq!(drops.load(Ordering::SeqCst), 2_usize);
    }

    #[test]
    fn fallible_builder_error_propagates_without_polluting_pool() {
        let pool: SharedModelPool<u64> = SharedModelPool::new(2_usize);
        let err = pool
            .acquire(b"bad-pack", |_raw| -> Result<u64, &'static str> {
                Err("invalid-ir-checksum")
            })
            .expect_err("builder error must propagate");
        assert_eq!(err, ModelAcquireError::Build("invalid-ir-checksum"));
        assert!(pool.is_empty());
        let stats = pool.stats();
        assert_eq!(stats.loaded_models, 0_usize);
        assert_eq!(stats.misses, 0_u64);
        assert_eq!(stats.hits, 0_u64);

        let lease = pool
            .acquire(b"bad-pack", |_raw| -> Result<u64, &'static str> {
                Ok(42_u64)
            })
            .expect("subsequent valid build succeeds");
        assert_eq!(*lease, 42_u64);
    }

    #[test]
    fn core_witness_executes_cleanly() {
        assert!(verify_pool_core_witness());
    }
}
