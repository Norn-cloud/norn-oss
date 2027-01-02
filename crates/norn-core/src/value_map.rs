use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::idx::{Idx, ValueId};

const MIN_DENSE_CAP: usize = 64;
const MAX_DENSE_CAP: usize = 4096;

#[inline]
pub(crate) fn dense_cap_for(hint: usize) -> usize {
    hint.saturating_add(1).clamp(MIN_DENSE_CAP, MAX_DENSE_CAP)
}

#[derive(Debug, Clone)]
pub(crate) struct ValueMap<T> {
    dense: Vec<Option<T>>,
    sparse: BTreeMap<ValueId, T>,
    dense_cap: usize,
}

impl<T> ValueMap<T> {
    pub(crate) fn with_hint(hint: usize) -> Self {
        let dense_cap = dense_cap_for(hint);
        Self {
            dense: Vec::with_capacity(if hint == 0 { 0 } else { dense_cap }),
            sparse: BTreeMap::new(),
            dense_cap,
        }
    }

    pub(crate) const fn empty() -> Self {
        Self {
            dense: Vec::new(),
            sparse: BTreeMap::new(),
            dense_cap: 0,
        }
    }

    #[inline]
    fn dense_index(&self, id: ValueId) -> Option<usize> {
        let raw = usize::try_from(id.raw()).ok()?;
        (raw < self.dense_cap).then_some(raw)
    }

    #[inline]
    pub(crate) fn get(&self, id: ValueId) -> Option<&T> {
        if let Some(idx) = self.dense_index(id) {
            return self.dense.get(idx).and_then(Option::as_ref);
        }
        self.sparse.get(&id)
    }

    #[inline]
    pub(crate) fn insert(&mut self, id: ValueId, value: T) -> Option<T> {
        if let Some(idx) = self.dense_index(id) {
            if idx >= self.dense.len() {
                self.dense.resize_with(idx.saturating_add(1), || None);
            }
            if let Some(slot) = self.dense.get_mut(idx) {
                return slot.replace(value);
            }
        }
        self.sparse.insert(id, value)
    }

    #[inline]
    pub(crate) fn remove(&mut self, id: ValueId) -> Option<T> {
        if let Some(idx) = self.dense_index(id) {
            return self.dense.get_mut(idx).and_then(Option::take);
        }
        self.sparse.remove(&id)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ValueSet {
    words: Vec<u64>,
    sparse: BTreeSet<ValueId>,
    dense_cap: usize,
}

impl ValueSet {
    pub(crate) fn with_hint(hint: usize) -> Self {
        let dense_cap = dense_cap_for(hint);
        let word_count = dense_cap.saturating_add(63) >> 6;
        Self {
            words: if hint == 0 {
                Vec::new()
            } else {
                vec![0; word_count]
            },
            sparse: BTreeSet::new(),
            dense_cap,
        }
    }

    #[inline]
    fn dense_pos(&self, id: ValueId) -> Option<(usize, u64)> {
        let raw = usize::try_from(id.raw()).ok()?;
        if raw >= self.dense_cap {
            return None;
        }
        let word = raw >> 6;
        let bit = u32::try_from(raw & 63).ok()?;
        Some((word, 1_u64.checked_shl(bit)?))
    }

    #[inline]
    pub(crate) fn insert(&mut self, id: ValueId) -> bool {
        if let Some((word, mask)) = self.dense_pos(id) {
            if word >= self.words.len() {
                self.words.resize(word.saturating_add(1), 0);
            }
            if let Some(slot) = self.words.get_mut(word) {
                let fresh = (*slot & mask) == 0;
                *slot |= mask;
                return fresh;
            }
        }
        self.sparse.insert(id)
    }

    #[inline]
    pub(crate) fn contains(&self, id: ValueId) -> bool {
        if let Some((word, mask)) = self.dense_pos(id) {
            return self.words.get(word).is_some_and(|w| (*w & mask) != 0);
        }
        self.sparse.contains(&id)
    }
}
